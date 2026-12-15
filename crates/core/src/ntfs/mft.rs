use std::ffi::c_void;
use std::mem;
use std::ptr;

use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_HANDLE_EOF, ERROR_JOURNAL_DELETE_IN_PROGRESS, ERROR_JOURNAL_NOT_ACTIVE,
    ERROR_NO_MORE_FILES,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows_sys::Win32::System::Ioctl::{
    CREATE_USN_JOURNAL_DATA, FSCTL_CREATE_USN_JOURNAL, FSCTL_ENUM_USN_DATA,
    FSCTL_QUERY_USN_JOURNAL, MFT_ENUM_DATA_V0, USN_JOURNAL_DATA_V0, USN_RECORD_V2, USN_RECORD_V3,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

use crate::ntfs::volume::{NtfsError, NtfsVolume};

/// 48-bit mask used to normalize NTFS File Reference Numbers (strips the 16-bit sequence number).
pub const FRN_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

/// Normalized File Reference Number of the root directory on every NTFS volume.
pub const NTFS_ROOT_FRN: u64 = 5;

/// Fixed-size buffer length in `u64` units: 8192 * 8 = 65,536 bytes (64 KiB), 8-byte aligned.
const ENUM_BUFFER_U64_LEN: usize = (64 * 1024) / mem::size_of::<u64>();

/// Byte offset of `FileName` inside `USN_RECORD_V2` and `USN_RECORD_V3`.
const USN_V2_FILENAME_MIN_OFFSET: usize = 60;
const USN_V3_FILENAME_MIN_OFFSET: usize = 76;

/// Normalizes a raw 64-bit NTFS File Reference Number by keeping only the lower 48 bits.
#[inline]
pub const fn normalize_frn(frn: u64) -> u64 {
    frn & FRN_MASK
}

/// Bitflag constants for [`MftNode::flags`].
pub struct EntryFlags;

impl EntryFlags {
    pub const NONE: u16 = 0;
    pub const DIRECTORY: u16 = 1 << 0;
    pub const DELETED: u16 = 1 << 1;
    pub const NON_ASCII: u16 = 1 << 2;
}

/// Compact MFT entry storing fixed-size metadata while names live in a shared UTF-8 string arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MftNode {
    pub frn: u64,
    pub parent_frn: u64,
    pub name_offset: u32,
    pub name_len: u16,
    pub flags: u16,
}

impl MftNode {
    /// Returns `true` if this entry represents a directory.
    #[inline]
    pub const fn is_dir(&self) -> bool {
        (self.flags & EntryFlags::DIRECTORY) != 0
    }
}

/// Metadata returned by `FSCTL_QUERY_USN_JOURNAL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsnJournalInfo {
    pub usn_journal_id: u64,
    pub next_usn: i64,
}

/// Result of a full MFT enumeration via `FSCTL_ENUM_USN_DATA`.
#[derive(Debug)]
pub struct MftScanResult {
    pub journal: UsnJournalInfo,
    pub nodes: Vec<MftNode>,
    pub name_arena: Vec<u8>,
}

impl MftScanResult {
    /// Returns the UTF-8 filename of `node` from the string arena.
    pub fn name_of(&self, node: &MftNode) -> &str {
        let start = node.name_offset as usize;
        let end = start.saturating_add(node.name_len as usize);
        self.name_arena
            .get(start..end)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .unwrap_or("")
    }

    /// Returns the number of directory entries in the scan result.
    pub fn dir_count(&self) -> usize {
        self.nodes.iter().filter(|n| n.is_dir()).count()
    }

    /// Returns the number of file entries in the scan result.
    pub fn file_count(&self) -> usize {
        self.nodes.len() - self.dir_count()
    }
}

/// Queries the active USN Journal on `volume` via `FSCTL_QUERY_USN_JOURNAL`.
pub fn query_usn_journal(volume: &NtfsVolume) -> Result<UsnJournalInfo, NtfsError> {
    // SAFETY: `USN_JOURNAL_DATA_V0` is a plain-old-data C struct of integers; all-zeroes is valid.
    let mut journal_data: USN_JOURNAL_DATA_V0 = unsafe { mem::zeroed() };
    let mut bytes_returned: u32 = 0;

    // SAFETY: `volume.handle()` is a valid open volume handle; `journal_data` is a valid writable
    // buffer of size `size_of::<USN_JOURNAL_DATA_V0>()`; `bytes_returned` is valid for writes;
    // null input buffer and null OVERLAPPED are valid for synchronous `FSCTL_QUERY_USN_JOURNAL`.
    let ok = unsafe {
        DeviceIoControl(
            volume.handle(),
            FSCTL_QUERY_USN_JOURNAL,
            ptr::null(),
            0,
            ptr::addr_of_mut!(journal_data).cast::<c_void>(),
            mem::size_of::<USN_JOURNAL_DATA_V0>() as u32,
            &mut bytes_returned,
            ptr::null_mut(),
        )
    };

    if ok == 0 {
        // SAFETY: `GetLastError` reads thread-local Win32 error state and has no memory preconditions.
        let code = unsafe { GetLastError() };
        if code == ERROR_JOURNAL_NOT_ACTIVE || code == ERROR_JOURNAL_DELETE_IN_PROGRESS {
            return Err(NtfsError::JournalNotActive {
                drive: volume.drive_letter(),
                code,
            });
        }
        return Err(NtfsError::Win32 {
            operation: "DeviceIoControl(FSCTL_QUERY_USN_JOURNAL)",
            code,
        });
    }

    Ok(UsnJournalInfo {
        usn_journal_id: journal_data.UsnJournalID,
        next_usn: journal_data.NextUsn,
    })
}

/// Ensures an active USN Journal exists on `volume`, creating a default 32 MiB journal if inactive.
pub fn ensure_usn_journal(volume: &NtfsVolume) -> Result<UsnJournalInfo, NtfsError> {
    match query_usn_journal(volume) {
        Ok(info) => Ok(info),
        Err(NtfsError::JournalNotActive { .. }) => {
            let create_data = CREATE_USN_JOURNAL_DATA {
                MaximumSize: 32 * 1024 * 1024,
                AllocationDelta: 4 * 1024 * 1024,
            };
            let mut bytes_returned: u32 = 0;
            // SAFETY: `volume.handle()` is a valid open volume handle; `create_data` is a valid
            // `CREATE_USN_JOURNAL_DATA` input struct; null output buffer is valid for `FSCTL_CREATE_USN_JOURNAL`.
            let ok = unsafe {
                DeviceIoControl(
                    volume.handle(),
                    FSCTL_CREATE_USN_JOURNAL,
                    ptr::addr_of!(create_data).cast::<c_void>(),
                    mem::size_of::<CREATE_USN_JOURNAL_DATA>() as u32,
                    ptr::null_mut(),
                    0,
                    &mut bytes_returned,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                // SAFETY: `GetLastError` reads thread-local Win32 error state.
                let code = unsafe { GetLastError() };
                return Err(NtfsError::Win32 {
                    operation: "DeviceIoControl(FSCTL_CREATE_USN_JOURNAL)",
                    code,
                });
            }
            query_usn_journal(volume)
        }
        Err(e) => Err(e),
    }
}

/// Scans the entire MFT of `volume` using `FSCTL_QUERY_USN_JOURNAL` and `FSCTL_ENUM_USN_DATA`.
pub fn scan_mft(volume: &NtfsVolume) -> Result<MftScanResult, NtfsError> {
    let journal = ensure_usn_journal(volume)?;

    let mut enum_data = MFT_ENUM_DATA_V0 {
        StartFileReferenceNumber: 0,
        LowUsn: 0,
        HighUsn: journal.next_usn,
    };

    // 64 KiB heap buffer aligned to 8 bytes (`align_of::<u64>() == 8`).
    let mut aligned_buf = vec![0u64; ENUM_BUFFER_U64_LEN];
    let buf_byte_len = aligned_buf.len() * mem::size_of::<u64>();

    let mut nodes = Vec::with_capacity(65_536);
    let mut name_arena = Vec::with_capacity(2 * 1024 * 1024);
    let mut utf16_scratch = Vec::with_capacity(256);

    loop {
        let mut bytes_returned: u32 = 0;

        // SAFETY: `volume.handle()` is a valid open volume handle; `enum_data` is a valid input
        // struct of size `size_of::<MFT_ENUM_DATA_V0>()`; `aligned_buf` is an 8-byte aligned
        // writable buffer of `buf_byte_len` bytes; `bytes_returned` is valid for writes.
        let ok = unsafe {
            DeviceIoControl(
                volume.handle(),
                FSCTL_ENUM_USN_DATA,
                ptr::addr_of!(enum_data).cast::<c_void>(),
                mem::size_of::<MFT_ENUM_DATA_V0>() as u32,
                aligned_buf.as_mut_ptr().cast::<c_void>(),
                buf_byte_len as u32,
                &mut bytes_returned,
                ptr::null_mut(),
            )
        };

        if ok == 0 {
            // SAFETY: `GetLastError` reads thread-local Win32 error state and has no memory preconditions.
            let code = unsafe { GetLastError() };
            if code == ERROR_HANDLE_EOF || code == ERROR_NO_MORE_FILES {
                break;
            }
            return Err(NtfsError::Win32 {
                operation: "DeviceIoControl(FSCTL_ENUM_USN_DATA)",
                code,
            });
        }

        let returned = bytes_returned as usize;
        if returned <= mem::size_of::<u64>() {
            break;
        }
        let valid_len = returned.min(buf_byte_len);

        // First 8 bytes of the output buffer hold the next `StartFileReferenceNumber`.
        let next_start_frn = aligned_buf[0];

        // SAFETY: `aligned_buf` is initialized for `buf_byte_len` bytes and `valid_len <= buf_byte_len`,
        // so creating a byte slice over `[8..valid_len]` stays strictly within the allocation.
        let records_slice = unsafe {
            let base = aligned_buf.as_ptr().cast::<u8>();
            std::slice::from_raw_parts(base.add(mem::size_of::<u64>()), valid_len - mem::size_of::<u64>())
        };

        parse_usn_buffer_with_scratch(
            records_slice,
            &mut nodes,
            &mut name_arena,
            &mut utf16_scratch,
        )?;

        enum_data.StartFileReferenceNumber = next_start_frn;
    }

    Ok(MftScanResult {
        journal,
        nodes,
        name_arena,
    })
}

/// Parses a contiguous buffer of `USN_RECORD_V2` structures (excluding the leading 8-byte next-FRN)
/// and appends decoded entries into `nodes` and `name_arena`.
pub fn parse_usn_buffer(
    data: &[u8],
    nodes: &mut Vec<MftNode>,
    name_arena: &mut Vec<u8>,
) -> Result<usize, NtfsError> {
    let mut utf16_scratch = Vec::with_capacity(256);
    parse_usn_buffer_with_scratch(data, nodes, name_arena, &mut utf16_scratch)
}

fn parse_usn_buffer_with_scratch(
    data: &[u8],
    nodes: &mut Vec<MftNode>,
    name_arena: &mut Vec<u8>,
    utf16_scratch: &mut Vec<u16>,
) -> Result<usize, NtfsError> {
    let min_record_size = mem::size_of::<USN_RECORD_V2>();
    let mut offset = 0usize;
    let mut parsed = 0usize;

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

        let parsed_fields: Option<(u64, u64, u32, usize, usize)> = if record.MajorVersion == 2 {
            let name_offset = record.FileNameOffset as usize;
            let name_byte_len = record.FileNameLength as usize;
            let valid = name_byte_len % 2 == 0
                && name_offset >= USN_V2_FILENAME_MIN_OFFSET
                && name_offset
                    .checked_add(name_byte_len)
                    .is_some_and(|end| end <= record_len);
            valid.then_some((
                normalize_frn(record.FileReferenceNumber),
                normalize_frn(record.ParentFileReferenceNumber),
                record.FileAttributes,
                name_offset,
                name_byte_len,
            ))
        } else if record.MajorVersion == 3 && record_len >= mem::size_of::<USN_RECORD_V3>() {
            // SAFETY: `record_end <= data.len()` and `record_len >= size_of::<USN_RECORD_V3>()`.
            let rec3 =
                unsafe { ptr::read_unaligned(data.as_ptr().add(offset).cast::<USN_RECORD_V3>()) };
            let name_offset = rec3.FileNameOffset as usize;
            let name_byte_len = rec3.FileNameLength as usize;
            let valid = name_byte_len % 2 == 0
                && name_offset >= USN_V3_FILENAME_MIN_OFFSET
                && name_offset
                    .checked_add(name_byte_len)
                    .is_some_and(|end| end <= record_len);
            if valid {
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
                Some((frn, parent_frn, rec3.FileAttributes, name_offset, name_byte_len))
            } else {
                None
            }
        } else {
            None
        };

        if let Some((frn, parent_frn, file_attrs, name_offset, name_byte_len)) = parsed_fields {
            let name_start = offset + name_offset;
            let name_bytes = &data[name_start..name_start + name_byte_len];

            utf16_scratch.clear();
            utf16_scratch.extend(
                name_bytes
                    .chunks_exact(2)
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]])),
            );

            let arena_start = name_arena.len();
            let mut utf8_buf = [0u8; 4];
            let mut non_ascii = false;
            for decoded in char::decode_utf16(utf16_scratch.iter().copied()) {
                let ch = decoded.unwrap_or(char::REPLACEMENT_CHARACTER);
                if !ch.is_ascii() {
                    non_ascii = true;
                }
                name_arena.extend_from_slice(ch.encode_utf8(&mut utf8_buf).as_bytes());
            }
            let utf8_len = name_arena.len() - arena_start;

            let name_offset_u32 =
                u32::try_from(arena_start).map_err(|_| NtfsError::ArenaOverflow)?;
            if let Ok(name_len_u16) = u16::try_from(utf8_len) {
                let mut flags = if (file_attrs & FILE_ATTRIBUTE_DIRECTORY) != 0 {
                    EntryFlags::DIRECTORY
                } else {
                    EntryFlags::NONE
                };
                if non_ascii {
                    flags |= EntryFlags::NON_ASCII;
                }

                nodes.push(MftNode {
                    frn,
                    parent_frn,
                    name_offset: name_offset_u32,
                    name_len: name_len_u16,
                    flags,
                });
                parsed += 1;
            } else {
                name_arena.truncate(arena_start);
            }
        }

        offset = record_end;
    }

    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_usn_v2_record(
        frn: u64,
        parent_frn: u64,
        attrs: u32,
        name: &str,
    ) -> Vec<u8> {
        let utf16: Vec<u16> = name.encode_utf16().collect();
        let name_byte_len = utf16.len() * 2;
        let name_offset = USN_V2_FILENAME_MIN_OFFSET;
        let unaligned_len = name_offset + name_byte_len;
        let record_len = ((unaligned_len + 7) & !7).max(mem::size_of::<USN_RECORD_V2>());

        let mut buf = vec![0u8; record_len];
        buf[0..4].copy_from_slice(&(record_len as u32).to_le_bytes());
        buf[4..6].copy_from_slice(&2u16.to_le_bytes()); // MajorVersion = 2
        buf[6..8].copy_from_slice(&0u16.to_le_bytes()); // MinorVersion = 0
        buf[8..16].copy_from_slice(&frn.to_le_bytes());
        buf[16..24].copy_from_slice(&parent_frn.to_le_bytes());
        buf[52..56].copy_from_slice(&attrs.to_le_bytes());
        buf[56..58].copy_from_slice(&(name_byte_len as u16).to_le_bytes());
        buf[58..60].copy_from_slice(&(name_offset as u16).to_le_bytes());

        for (i, unit) in utf16.iter().enumerate() {
            let pos = name_offset + i * 2;
            buf[pos..pos + 2].copy_from_slice(&unit.to_le_bytes());
        }
        buf
    }

    #[test]
    fn test_normalize_frn_masks_upper_16_bits() {
        assert_eq!(normalize_frn(0x0005_0000_0000_0005), NTFS_ROOT_FRN);
        assert_eq!(normalize_frn(0xFFFF_1234_5678_9ABC), 0x0000_1234_5678_9ABC);
    }

    #[test]
    fn test_parse_usn_buffer_vietnamese_names_and_flags() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&build_usn_v2_record(
            0x0001_0000_0000_002A,
            0x0005_0000_0000_0005,
            FILE_ATTRIBUTE_DIRECTORY,
            "Thư mục Tiếng Việt — Đỗ Quyên",
        ));
        raw.extend_from_slice(&build_usn_v2_record(
            0x0002_0000_0000_002B,
            0x0001_0000_0000_002A,
            0x20, // FILE_ATTRIBUTE_ARCHIVE
            "Báo cáo tài chính 2026.xlsx",
        ));

        let mut nodes = Vec::new();
        let mut arena = Vec::new();
        let count = parse_usn_buffer(&raw, &mut nodes, &mut arena).expect("parse should succeed");

        assert_eq!(count, 2);
        assert_eq!(nodes.len(), 2);

        let result = MftScanResult {
            journal: UsnJournalInfo {
                usn_journal_id: 1,
                next_usn: 100,
            },
            nodes,
            name_arena: arena,
        };

        assert_eq!(result.nodes[0].frn, 0x2A);
        assert_eq!(result.nodes[0].parent_frn, NTFS_ROOT_FRN);
        assert!(result.nodes[0].is_dir());
        assert_eq!(
            result.name_of(&result.nodes[0]),
            "Thư mục Tiếng Việt — Đỗ Quyên"
        );

        assert_eq!(result.nodes[1].frn, 0x2B);
        assert_eq!(result.nodes[1].parent_frn, 0x2A);
        assert!(!result.nodes[1].is_dir());
        assert_eq!(
            result.name_of(&result.nodes[1]),
            "Báo cáo tài chính 2026.xlsx"
        );
    }

    #[test]
    fn test_parse_usn_buffer_rejects_malformed_bounds() {
        // 1. RecordLength = 0 must terminate cleanly without looping.
        let zero_rec = vec![0u8; 64];
        let mut nodes = Vec::new();
        let mut arena = Vec::new();
        assert_eq!(parse_usn_buffer(&zero_rec, &mut nodes, &mut arena).unwrap(), 0);
        assert!(nodes.is_empty());

        // 2. FileNameOffset + FileNameLength > RecordLength must be skipped safely.
        let mut bad_name_rec = build_usn_v2_record(10, 5, 0, "ok.txt");
        bad_name_rec[56..58].copy_from_slice(&500u16.to_le_bytes()); // FileNameLength = 500 > record_len
        let good_rec = build_usn_v2_record(11, 5, 0, "valid.txt");
        let mut combined = Vec::new();
        combined.extend_from_slice(&bad_name_rec);
        combined.extend_from_slice(&good_rec);

        let count = parse_usn_buffer(&combined, &mut nodes, &mut arena).unwrap();
        assert_eq!(count, 1);
        assert_eq!(nodes[0].frn, 11);
        assert_eq!(std::str::from_utf8(&arena).unwrap(), "valid.txt");

        // 3. RecordLength larger than remaining buffer stops cleanly.
        let mut truncated = build_usn_v2_record(12, 5, 0, "truncated_long_filename.txt");
        truncated.truncate(64);
        nodes.clear();
        arena.clear();
        assert_eq!(parse_usn_buffer(&truncated, &mut nodes, &mut arena).unwrap(), 0);
    }
}
