use std::ffi::c_void;
use std::mem;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, ERROR_JOURNAL_DELETE_IN_PROGRESS,
    ERROR_JOURNAL_ENTRY_DELETED, ERROR_JOURNAL_NOT_ACTIVE, ERROR_OPERATION_ABORTED, HANDLE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_READ_USN_JOURNAL, READ_USN_JOURNAL_DATA_V0, USN_REASON_FILE_CREATE,
    USN_REASON_FILE_DELETE, USN_REASON_RENAME_NEW_NAME, USN_RECORD_V2, USN_RECORD_V3,
};
use windows_sys::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE,
};

use crate::index::store::{IndexEngine, VolumeIndex};
use crate::ntfs::mft::{normalize_frn, scan_mft};
use crate::ntfs::volume::{NtfsError, NtfsVolume};

/// 32 KiB heap buffer aligned to 8 bytes (`align_of::<u64>() == 8`).
const WATCH_BUFFER_U64_LEN: usize = (32 * 1024) / mem::size_of::<u64>();
const USN_V2_FILENAME_MIN_OFFSET: usize = 60;
const USN_V3_FILENAME_MIN_OFFSET: usize = 76;
const BATCH_COALESCE_INTERVAL: Duration = Duration::from_millis(25);
const ERROR_RETRY_INTERVAL: Duration = Duration::from_secs(1);

// Track ONLY structural namespace events (create / delete / rename-move).
// Excluding `USN_REASON_CLOSE` eliminates ~95% of background NTFS noise (log writes, browser cache,
// SQLite WAL, Defender scans) where filename & parent FRN never change.
const WATCH_REASON_MASK: u32 =
    USN_REASON_FILE_CREATE | USN_REASON_FILE_DELETE | USN_REASON_RENAME_NEW_NAME;

/// RAII wrapper for a manual-reset Win32 `HANDLE` event usable across threads.
pub struct WinEvent {
    handle: HANDLE,
}

// SAFETY: A Win32 event `HANDLE` is a kernel synchronization object safe to signal/wait from any thread.
unsafe impl Send for WinEvent {}
// SAFETY: Signaling (`SetEvent`) and waiting (`WaitForMultipleObjects`) on an event handle are thread-safe.
unsafe impl Sync for WinEvent {}

impl WinEvent {
    /// Creates a manual-reset, initially non-signaled Win32 event object.
    pub fn new_manual_reset() -> Option<Self> {
        // SAFETY: Passing null security attributes and null name creates an unnamed manual-reset event.
        let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if handle.is_null() {
            None
        } else {
            Some(Self { handle })
        }
    }

    #[inline]
    pub fn raw(&self) -> HANDLE {
        self.handle
    }

    #[inline]
    pub fn signal(&self) {
        // SAFETY: `self.handle` is a valid event handle owned by `WinEvent`.
        unsafe {
            SetEvent(self.handle);
        }
    }

    #[inline]
    pub fn reset(&self) {
        // SAFETY: `self.handle` is a valid event handle owned by `WinEvent`.
        unsafe {
            ResetEvent(self.handle);
        }
    }
}

impl Drop for WinEvent {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` is owned exclusively by `WinEvent` and closed once on drop.
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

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

/// Parses contiguous `USN_RECORD_V2` and `USN_RECORD_V3` structures into `out`.
fn parse_usn_deltas_slice(data: &[u8], utf16_scratch: &mut Vec<u16>, out: &mut Vec<UsnDelta>) {
    let min_record_size = mem::size_of::<USN_RECORD_V2>();
    let mut offset = 0usize;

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

        let parsed: Option<(u64, u64, u32, u32, usize, usize)> = if record.MajorVersion == 2 {
            let name_offset = record.FileNameOffset as usize;
            let name_byte_len = record.FileNameLength as usize;
            let valid_name = name_byte_len % 2 == 0
                && name_offset >= USN_V2_FILENAME_MIN_OFFSET
                && name_offset
                    .checked_add(name_byte_len)
                    .is_some_and(|end| end <= record_len);
            let frn = normalize_frn(record.FileReferenceNumber);
            let parent_frn = normalize_frn(record.ParentFileReferenceNumber);
            Some((
                frn,
                parent_frn,
                record.Reason,
                record.FileAttributes,
                if valid_name { name_offset } else { 0 },
                if valid_name { name_byte_len } else { 0 },
            ))
        } else if record.MajorVersion == 3 && record_len >= mem::size_of::<USN_RECORD_V3>() {
            // SAFETY: `record_end <= data.len()` and `record_len >= size_of::<USN_RECORD_V3>()`.
            let rec3 =
                unsafe { ptr::read_unaligned(data.as_ptr().add(offset).cast::<USN_RECORD_V3>()) };
            let name_offset = rec3.FileNameOffset as usize;
            let name_byte_len = rec3.FileNameLength as usize;
            let valid_name = name_byte_len % 2 == 0
                && name_offset >= USN_V3_FILENAME_MIN_OFFSET
                && name_offset
                    .checked_add(name_byte_len)
                    .is_some_and(|end| end <= record_len);
            let frn = normalize_frn(u64::from_le_bytes(
                rec3.FileReferenceNumber.Identifier[0..8]
                    .try_into()
                    .unwrap_or([0; 8]),
            ));
            let parent_frn = normalize_frn(u64::from_le_bytes(
                rec3.ParentFileReferenceNumber.Identifier[0..8]
                    .try_into()
                    .unwrap_or([0; 8]),
            ));
            Some((
                frn,
                parent_frn,
                rec3.Reason,
                rec3.FileAttributes,
                if valid_name { name_offset } else { 0 },
                if valid_name { name_byte_len } else { 0 },
            ))
        } else {
            None
        };

        if let Some((frn, parent_frn, reason, attrs, name_offset, name_byte_len)) = parsed {
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            if (reason & USN_REASON_FILE_DELETE) != 0 {
                out.push(UsnDelta::Remove { frn });
            } else if name_offset > 0 && name_byte_len > 0 {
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
                    out.push(UsnDelta::Rename {
                        frn,
                        parent_frn,
                        name,
                        is_dir,
                    });
                } else if (reason & USN_REASON_FILE_CREATE) != 0 {
                    out.push(UsnDelta::AddOrUpdate {
                        frn,
                        parent_frn,
                        name,
                        is_dir,
                    });
                }
            }
        }

        offset = record_end;
    }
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
    let mut utf16_scratch = Vec::with_capacity(128);
    parse_usn_deltas_slice(data, &mut utf16_scratch, &mut deltas);
    Ok(deltas)
}

/// Performs an event-driven `OVERLAPPED` `FSCTL_READ_USN_JOURNAL` wait (`BytesToWaitFor = 1`)
/// on a volume opened with [`NtfsVolume::open_overlapped`].
///
/// Sleeps inside the kernel with **0 CPU wakeups** until either:
/// - at least one matching NTFS USN record arrives,
/// - `stop_event` is signaled (cancels I/O immediately and returns `Ok(Vec::new())`), or
/// - `timeout_ms` elapses (cancels I/O and returns `Ok(Vec::new())`).
pub fn wait_usn_deltas_overlapped(
    volume: &NtfsVolume,
    journal_id: u64,
    next_usn: &mut i64,
    aligned_buf: &mut [u64],
    io_event: &WinEvent,
    stop_event: &WinEvent,
    timeout_ms: u32,
    utf16_scratch: &mut Vec<u16>,
    out_deltas: &mut Vec<UsnDelta>,
) -> Result<bool, u32> {
    out_deltas.clear();
    io_event.reset();

    let read_data = READ_USN_JOURNAL_DATA_V0 {
        StartUsn: *next_usn,
        ReasonMask: WATCH_REASON_MASK,
        ReturnOnlyOnClose: 0,
        Timeout: 0,
        BytesToWaitFor: 1,
        UsnJournalID: journal_id,
    };

    // SAFETY: `OVERLAPPED` is a plain-old-data Win32 struct; zero-init + valid `hEvent`.
    let mut overlapped: OVERLAPPED = unsafe { mem::zeroed() };
    overlapped.hEvent = io_event.raw();

    let buf_byte_len = aligned_buf.len() * mem::size_of::<u64>();
    let mut bytes_returned: u32 = 0;

    // SAFETY: `volume.handle()` is opened with `FILE_FLAG_OVERLAPPED`; `read_data`, `aligned_buf`,
    // and `overlapped` remain pinned on the stack until `GetOverlappedResult` completes below.
    let ok = unsafe {
        DeviceIoControl(
            volume.handle(),
            FSCTL_READ_USN_JOURNAL,
            ptr::addr_of!(read_data).cast::<c_void>(),
            mem::size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
            aligned_buf.as_mut_ptr().cast::<c_void>(),
            buf_byte_len as u32,
            &mut bytes_returned,
            &mut overlapped,
        )
    };

    if ok == 0 {
        // SAFETY: Reading Win32 error state.
        let err = unsafe { GetLastError() };
        if err != ERROR_IO_PENDING {
            return Err(err);
        }

        let handles = [io_event.raw(), stop_event.raw()];
        // SAFETY: Both event handles are valid for the duration of `WaitForMultipleObjects`.
        let wait_res = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) };
        if wait_res == WAIT_OBJECT_0 {
            // SAFETY: Overlapped I/O signaled completion; retrieve byte count.
            let got = unsafe {
                GetOverlappedResult(volume.handle(), &overlapped, &mut bytes_returned, 0)
            };
            if got == 0 {
                // SAFETY: Reading Win32 error state.
                let code = unsafe { GetLastError() };
                if code == ERROR_OPERATION_ABORTED {
                    return Ok(false);
                }
                return Err(code);
            }
        } else {
            // Stop signaled or timeout: cancel pending I/O and drain completion so stack buffers stay safe.
            // SAFETY: `overlapped` is still live on the stack; waiting with `bWait = 1` guarantees kernel release.
            unsafe {
                CancelIoEx(volume.handle(), &overlapped);
                let mut ignored: u32 = 0;
                let _ = GetOverlappedResult(volume.handle(), &overlapped, &mut ignored, 1);
            }
            if wait_res == WAIT_TIMEOUT {
                return Ok(false);
            }
            return Ok(false);
        }
    }

    let returned = bytes_returned as usize;
    if returned <= mem::size_of::<i64>() {
        return Ok(false);
    }
    let valid_len = returned.min(buf_byte_len);
    let new_next_usn = aligned_buf[0] as i64;
    if new_next_usn == *next_usn {
        return Ok(false);
    }
    *next_usn = new_next_usn;

    // SAFETY: `aligned_buf` is initialized for `buf_byte_len` bytes and `valid_len <= buf_byte_len`.
    let data = unsafe {
        let base = aligned_buf.as_ptr().cast::<u8>();
        std::slice::from_raw_parts(
            base.add(mem::size_of::<i64>()),
            valid_len - mem::size_of::<i64>(),
        )
    };
    parse_usn_deltas_slice(data, utf16_scratch, out_deltas);
    Ok(true)
}

/// Handle to a running background USN Journal watcher thread.
pub struct WatcherHandle {
    stop: Arc<AtomicBool>,
    stop_event: Arc<WinEvent>,
    handle: Option<JoinHandle<()>>,
}

impl WatcherHandle {
    /// Signals the background watcher thread to stop immediately and waits for it to exit.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.stop_event.signal();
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

/// Spawns a background thread that tails `FSCTL_READ_USN_JOURNAL` using event-driven `OVERLAPPED` I/O
/// (`BytesToWaitFor = 1`, 0% idle CPU) and applies batched create/delete/rename updates into `engine`.
///
/// If `ERROR_JOURNAL_ENTRY_DELETED` occurs, the watcher automatically rescans the volume MFT.
pub fn spawn_volume_watcher(
    drive: char,
    journal_id: u64,
    start_usn: i64,
    engine: Arc<IndexEngine>,
) -> Result<WatcherHandle, NtfsError> {
    let volume = NtfsVolume::open_overlapped(drive)?;
    let drive_upper = volume.drive_letter();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_event = Arc::new(WinEvent::new_manual_reset().ok_or(NtfsError::Win32 {
        operation: "CreateEventW",
        code: 0,
    })?);
    let stop_clone = Arc::clone(&stop);
    let stop_ev_clone = Arc::clone(&stop_event);

    let handle = thread::Builder::new()
        .name(format!("usn-watcher-{drive_upper}"))
        .spawn(move || {
            watch_loop(volume, journal_id, start_usn, engine, stop_clone, stop_ev_clone);
        })
        .map_err(|_| NtfsError::Win32 {
            operation: "thread::spawn",
            code: 0,
        })?;

    Ok(WatcherHandle {
        stop,
        stop_event,
        handle: Some(handle),
    })
}

fn watch_loop(
    volume: NtfsVolume,
    mut journal_id: u64,
    mut next_usn: i64,
    engine: Arc<IndexEngine>,
    stop: Arc<AtomicBool>,
    stop_event: Arc<WinEvent>,
) {
    let drive = volume.drive_letter();
    let Some(io_event) = WinEvent::new_manual_reset() else {
        return;
    };
    let mut aligned_buf = vec![0u64; WATCH_BUFFER_U64_LEN];
    let mut utf16_scratch = Vec::with_capacity(256);
    let mut deltas = Vec::with_capacity(64);

    while !stop.load(Ordering::Relaxed) {
        match wait_usn_deltas_overlapped(
            &volume,
            journal_id,
            &mut next_usn,
            &mut aligned_buf,
            &io_event,
            &stop_event,
            INFINITE,
            &mut utf16_scratch,
            &mut deltas,
        ) {
            Ok(true) => {
                engine.apply_usn_batch(drive, &deltas, Some(next_usn));
                // Brief coalesce pause during heavy burst writes (e.g. `npm install` / `git checkout`).
                if !stop.load(Ordering::Relaxed) {
                    thread::sleep(BATCH_COALESCE_INTERVAL);
                }
            }
            Ok(false) => {}
            Err(code) if code == ERROR_JOURNAL_ENTRY_DELETED => {
                if let Ok(sync_vol) = NtfsVolume::open(drive) {
                    if let Ok(scan) = scan_mft(&sync_vol) {
                        journal_id = scan.journal.usn_journal_id;
                        next_usn = scan.journal.next_usn;
                        let rebuilt = VolumeIndex::from_scan_result(drive, scan);
                        engine.replace_volume(rebuilt);
                        continue;
                    }
                }
                thread::sleep(ERROR_RETRY_INTERVAL);
            }
            Err(code)
                if code == ERROR_JOURNAL_NOT_ACTIVE || code == ERROR_JOURNAL_DELETE_IN_PROGRESS =>
            {
                thread::sleep(ERROR_RETRY_INTERVAL);
            }
            Err(_) => {
                thread::sleep(ERROR_RETRY_INTERVAL);
            }
        }
    }
}
