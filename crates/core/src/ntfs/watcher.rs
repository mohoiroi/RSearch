use std::ffi::c_void;
use std::mem;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_JOURNAL_DELETE_IN_PROGRESS, ERROR_JOURNAL_ENTRY_DELETED,
    ERROR_JOURNAL_NOT_ACTIVE,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_READ_USN_JOURNAL, READ_USN_JOURNAL_DATA_V0, USN_REASON_FILE_CREATE,
    USN_REASON_FILE_DELETE, USN_REASON_RENAME_NEW_NAME, USN_RECORD_V2,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

use crate::index::store::{IndexEngine, VolumeIndex};
use crate::ntfs::mft::{normalize_frn, scan_mft};
use crate::ntfs::volume::{NtfsError, NtfsVolume};

/// 32 KiB heap buffer aligned to 8 bytes (`align_of::<u64>() == 8`).
const WATCH_BUFFER_U64_LEN: usize = (32 * 1024) / mem::size_of::<u64>();
const USN_V2_FILENAME_MIN_OFFSET: usize = 60;
const ACTIVE_POLL_INTERVAL: Duration = Duration::from_millis(500);
const DEEP_IDLE_POLL_INTERVAL: Duration = Duration::from_millis(1_500);
const BATCH_YIELD_INTERVAL: Duration = Duration::from_millis(25);
const ERROR_RETRY_INTERVAL: Duration = Duration::from_secs(1);

// Track ONLY structural namespace events (create / delete / rename-move).
// Excluding `USN_REASON_CLOSE` eliminates ~95% of background NTFS noise (log writes, browser cache,
// SQLite WAL, Defender scans) where filename & parent FRN never change.
const WATCH_REASON_MASK: u32 =
    USN_REASON_FILE_CREATE | USN_REASON_FILE_DELETE | USN_REASON_RENAME_NEW_NAME;

/// Single live NTFS USN Journal change event (used for streaming deltas over Named Pipe IPC).
#[derive(Debug, Clone)]
pub enum UsnDelta {
    AddOrUpdate {
        frn: u64,
        parent_frn: u64,
        name: String,
        is_dir: bool,
    },
    Remove {
        frn: u64,
    },
    Rename {
        frn: u64,
        parent_frn: u64,
        name: String,
        is_dir: bool,
    },
}

/// Performs one non-blocking `FSCTL_READ_USN_JOURNAL` poll on `volume`, updating `next_usn`
/// and returning parsed [`UsnDelta`] events (or the Win32 error code on failure).
pub fn read_usn_deltas(
    volume: &NtfsVolume,
    journal_id: u64,
    next_usn: &mut i64,
    aligned_buf: &mut [u64],
) -> Result<Vec<UsnDelta>, u32> {
    let read_data = READ_USN_JOURNAL_DATA_V0 {
        StartUsn: *next_usn,
        ReasonMask: WATCH_REASON_MASK,
        ReturnOnlyOnClose: 0,
        Timeout: 0,
        BytesToWaitFor: 0,
        UsnJournalID: journal_id,
    };

    let buf_byte_len = aligned_buf.len() * mem::size_of::<u64>();
    let mut bytes_returned: u32 = 0;

    // SAFETY: `volume.handle()` is valid; `read_data` and `aligned_buf` match their passed byte sizes.
    let ok = unsafe {
        DeviceIoControl(
            volume.handle(),
            FSCTL_READ_USN_JOURNAL,
            ptr::addr_of!(read_data).cast::<c_void>(),
            mem::size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
            aligned_buf.as_mut_ptr().cast::<c_void>(),
            buf_byte_len as u32,
            &mut bytes_returned,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        // SAFETY: `GetLastError` reads thread-local Win32 error state.
        return Err(unsafe { GetLastError() });
    }

    let returned = bytes_returned as usize;
    if returned <= mem::size_of::<i64>() {
        return Ok(Vec::new());
    }
    let valid_len = returned.min(buf_byte_len);
    *next_usn = aligned_buf[0] as i64;

    // SAFETY: `aligned_buf` is initialized for `buf_byte_len` bytes and `valid_len <= buf_byte_len`.
    let data = unsafe {
        let base = aligned_buf.as_ptr().cast::<u8>();
        std::slice::from_raw_parts(
            base.add(mem::size_of::<i64>()),
            valid_len - mem::size_of::<i64>(),
        )
    };

    let mut deltas = Vec::new();
    let min_record_size = mem::size_of::<USN_RECORD_V2>();
    let mut offset = 0usize;
    let mut utf16_scratch = Vec::with_capacity(128);

    while data.len().saturating_sub(offset) >= min_record_size {
        // SAFETY: Loop guard ensures `offset + size_of::<USN_RECORD_V2>() <= data.len()`.
        let record =
            unsafe { ptr::read_unaligned(data.as_ptr().add(offset).cast::<USN_RECORD_V2>()) };
        let record_len = record.RecordLength as usize;
        if record_len < min_record_size {
            break;
        }
        let Some(record_end) = offset.checked_add(record_len) else {
            break;
        };
        if record_end > data.len() {
            break;
        }

        if record.MajorVersion == 2 {
            let frn = normalize_frn(record.FileReferenceNumber);
            let parent_frn = normalize_frn(record.ParentFileReferenceNumber);
            let reason = record.Reason;
            let is_dir = (record.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;

            if (reason & USN_REASON_FILE_DELETE) != 0 {
                deltas.push(UsnDelta::Remove { frn });
            } else {
                let name_offset = record.FileNameOffset as usize;
                let name_byte_len = record.FileNameLength as usize;
                let valid_name = name_byte_len % 2 == 0
                    && name_offset >= USN_V2_FILENAME_MIN_OFFSET
                    && name_offset
                        .checked_add(name_byte_len)
                        .is_some_and(|end| end <= record_len);
                if valid_name {
                    let name_bytes = &data[offset + name_offset..offset + name_offset + name_byte_len];
                    utf16_scratch.clear();
                    utf16_scratch.extend(
                        name_bytes
                            .chunks_exact(2)
                            .map(|pair| u16::from_le_bytes([pair[0], pair[1]])),
                    );
                    let name: String = char::decode_utf16(utf16_scratch.iter().copied())
                        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
                        .collect();
                    if (reason & USN_REASON_RENAME_NEW_NAME) != 0 {
                        deltas.push(UsnDelta::Rename {
                            frn,
                            parent_frn,
                            name,
                            is_dir,
                        });
                    } else if (reason & USN_REASON_FILE_CREATE) != 0 {
                        deltas.push(UsnDelta::AddOrUpdate {
                            frn,
                            parent_frn,
                            name,
                            is_dir,
                        });
                    }
                }
            }
        }
        offset = record_end;
    }

    Ok(deltas)
}

/// Handle to a running background USN Journal watcher thread.
pub struct WatcherHandle {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl WatcherHandle {
    /// Signals the background watcher thread to stop and waits for it to exit.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WatcherHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Spawns a background thread that tails `FSCTL_READ_USN_JOURNAL` for `drive` starting at `start_usn`
/// and applies live create/delete/rename/close updates into `engine`.
///
/// If `ERROR_JOURNAL_ENTRY_DELETED` occurs, the watcher automatically rescans the volume MFT.
pub fn spawn_volume_watcher(
    drive: char,
    journal_id: u64,
    start_usn: i64,
    engine: Arc<IndexEngine>,
) -> Result<WatcherHandle, NtfsError> {
    let volume = NtfsVolume::open(drive)?;
    let drive_upper = volume.drive_letter();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);

    let handle = thread::Builder::new()
        .name(format!("usn-watcher-{drive_upper}"))
        .spawn(move || {
            watch_loop(volume, journal_id, start_usn, engine, stop_clone);
        })
        .map_err(|_| NtfsError::Win32 {
            operation: "thread::spawn",
            code: 0,
        })?;

    Ok(WatcherHandle {
        stop,
        handle: Some(handle),
    })
}

fn watch_loop(
    volume: NtfsVolume,
    mut journal_id: u64,
    mut next_usn: i64,
    engine: Arc<IndexEngine>,
    stop: Arc<AtomicBool>,
) {
    let drive = volume.drive_letter();
    let mut aligned_buf = vec![0u64; WATCH_BUFFER_U64_LEN];
    let buf_byte_len = aligned_buf.len() * mem::size_of::<u64>();
    let mut utf16_scratch = Vec::with_capacity(256);
    let mut name_scratch = String::with_capacity(256);
    let mut idle_ticks: u32 = 0;

    while !stop.load(Ordering::Relaxed) {
        let read_data = READ_USN_JOURNAL_DATA_V0 {
            StartUsn: next_usn,
            ReasonMask: WATCH_REASON_MASK,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 0,
            UsnJournalID: journal_id,
        };

        let mut bytes_returned: u32 = 0;

        // SAFETY: `volume.handle()` is a valid open volume handle; `read_data` is a valid input
        // struct of size `size_of::<READ_USN_JOURNAL_DATA_V0>()`; `aligned_buf` is an 8-byte
        // aligned writable buffer of `buf_byte_len` bytes; `bytes_returned` is valid for writes.
        let ok = unsafe {
            DeviceIoControl(
                volume.handle(),
                FSCTL_READ_USN_JOURNAL,
                ptr::addr_of!(read_data).cast::<c_void>(),
                mem::size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
                aligned_buf.as_mut_ptr().cast::<c_void>(),
                buf_byte_len as u32,
                &mut bytes_returned,
                ptr::null_mut(),
            )
        };

        if ok == 0 {
            // SAFETY: `GetLastError` reads thread-local Win32 error state and has no memory preconditions.
            let code = unsafe { GetLastError() };
            if code == ERROR_JOURNAL_ENTRY_DELETED {
                if let Ok(scan) = scan_mft(&volume) {
                    journal_id = scan.journal.usn_journal_id;
                    next_usn = scan.journal.next_usn;
                    let rebuilt = VolumeIndex::from_scan_result(drive, scan);
                    engine.replace_volume(rebuilt);
                } else {
                    thread::sleep(ERROR_RETRY_INTERVAL);
                }
                continue;
            }
            if code == ERROR_JOURNAL_NOT_ACTIVE || code == ERROR_JOURNAL_DELETE_IN_PROGRESS {
                thread::sleep(ERROR_RETRY_INTERVAL);
                continue;
            }
            thread::sleep(ERROR_RETRY_INTERVAL);
            continue;
        }

        let returned = bytes_returned as usize;
        if returned <= mem::size_of::<i64>() {
            idle_ticks = idle_ticks.saturating_add(1);
            thread::sleep(if idle_ticks >= 8 { DEEP_IDLE_POLL_INTERVAL } else { ACTIVE_POLL_INTERVAL });
            continue;
        }
        let valid_len = returned.min(buf_byte_len);

        // First 8 bytes of the output buffer hold the next `USN` (`i64`).
        let new_next_usn = aligned_buf[0] as i64;
        if new_next_usn == next_usn {
            idle_ticks = idle_ticks.saturating_add(1);
            thread::sleep(if idle_ticks >= 8 { DEEP_IDLE_POLL_INTERVAL } else { ACTIVE_POLL_INTERVAL });
            continue;
        }
        idle_ticks = 0;

        // SAFETY: `aligned_buf` is initialized for `buf_byte_len` bytes and `valid_len <= buf_byte_len`,
        // so creating a byte slice over `[8..valid_len]` stays strictly within the allocation.
        let records_slice = unsafe {
            let base = aligned_buf.as_ptr().cast::<u8>();
            std::slice::from_raw_parts(
                base.add(mem::size_of::<i64>()),
                valid_len - mem::size_of::<i64>(),
            )
        };

        apply_usn_changes(
            drive,
            records_slice,
            &engine,
            &mut utf16_scratch,
            &mut name_scratch,
        );

        next_usn = new_next_usn;
        engine.update_next_usn(drive, next_usn);
        thread::sleep(BATCH_YIELD_INTERVAL);
    }
}

fn apply_usn_changes(
    drive: char,
    data: &[u8],
    engine: &IndexEngine,
    utf16_scratch: &mut Vec<u16>,
    name_scratch: &mut String,
) {
    let min_record_size = mem::size_of::<USN_RECORD_V2>();
    let mut offset = 0usize;

    while data.len().saturating_sub(offset) >= min_record_size {
        // SAFETY: The loop guard ensures `offset + size_of::<USN_RECORD_V2>() <= data.len()`,
        // and `read_unaligned` does not require pointer alignment.
        let record = unsafe {
            ptr::read_unaligned(data.as_ptr().add(offset).cast::<USN_RECORD_V2>())
        };

        let record_len = record.RecordLength as usize;
        if record_len < min_record_size {
            break;
        }
        let Some(record_end) = offset.checked_add(record_len) else {
            break;
        };
        if record_end > data.len() {
            break;
        }

        if record.MajorVersion == 2 {
            let frn = normalize_frn(record.FileReferenceNumber);
            let parent_frn = normalize_frn(record.ParentFileReferenceNumber);
            let reason = record.Reason;
            let is_dir = (record.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;

            if (reason & USN_REASON_FILE_DELETE) != 0 {
                engine.remove_by_frn(drive, frn);
            } else {
                let name_offset = record.FileNameOffset as usize;
                let name_byte_len = record.FileNameLength as usize;
                let valid_name_bounds = name_byte_len % 2 == 0
                    && name_offset >= USN_V2_FILENAME_MIN_OFFSET
                    && name_offset
                        .checked_add(name_byte_len)
                        .is_some_and(|end| end <= record_len);

                if valid_name_bounds {
                    let name_start = offset + name_offset;
                    let name_bytes = &data[name_start..name_start + name_byte_len];

                    utf16_scratch.clear();
                    utf16_scratch.extend(
                        name_bytes
                            .chunks_exact(2)
                            .map(|pair| u16::from_le_bytes([pair[0], pair[1]])),
                    );

                    name_scratch.clear();
                    for decoded in char::decode_utf16(utf16_scratch.iter().copied()) {
                        name_scratch.push(decoded.unwrap_or(char::REPLACEMENT_CHARACTER));
                    }

                    if (reason & USN_REASON_RENAME_NEW_NAME) != 0 {
                        match engine.rename_by_frn(
                            drive,
                            frn,
                            parent_frn,
                            name_scratch,
                            Some(is_dir),
                        ) {
                            Ok(true) => {}
                            Ok(false) => {
                                let _ = engine.add_or_update(
                                    drive,
                                    frn,
                                    parent_frn,
                                    name_scratch,
                                    is_dir,
                                );
                            }
                            Err(_) => {}
                        }
                    } else if (reason & USN_REASON_FILE_CREATE) != 0 {
                        let _ = engine.add_or_update(
                            drive,
                            frn,
                            parent_frn,
                            name_scratch,
                            is_dir,
                        );
                    }
                }
            }
        }

        offset = record_end;
    }
}
