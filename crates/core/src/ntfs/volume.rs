use std::fmt;
use std::ptr;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetLogicalDrives, GetVolumeInformationW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};

/// Errors that can occur when opening or reading an NTFS volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NtfsError {
    /// The provided drive letter is not an ASCII letter (`A`-`Z`).
    InvalidDriveLetter(char),
    /// Opening the volume failed with `ERROR_ACCESS_DENIED` (requires Administrator privileges).
    AccessDenied { drive: char },
    /// The USN Journal is not active or is currently being deleted on the volume.
    JournalNotActive { drive: char, code: u32 },
    /// A Win32 API call failed with the given error code.
    Win32 { operation: &'static str, code: u32 },
    /// The string arena exceeded `u32::MAX` bytes.
    ArenaOverflow,
}

impl fmt::Display for NtfsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDriveLetter(c) => {
                write!(f, "invalid drive letter '{c}': expected ASCII A-Z")
            }
            Self::AccessDenied { drive } => write!(
                f,
                "access denied when opening volume '{drive}:' (ERROR_ACCESS_DENIED); run as Administrator"
            ),
            Self::JournalNotActive { drive, code } => write!(
                f,
                "USN Journal is not active on volume '{drive}:' (Win32 error {code})"
            ),
            Self::Win32 { operation, code } => {
                write!(f, "Win32 API `{operation}` failed with error code {code}")
            }
            Self::ArenaOverflow => write!(f, "string arena exceeded u32::MAX bytes"),
        }
    }
}

impl std::error::Error for NtfsError {}

/// RAII wrapper around a Win32 NTFS volume handle (`\\.\X:`).
pub struct NtfsVolume {
    handle: HANDLE,
    drive_letter: char,
}

// SAFETY: A Win32 volume `HANDLE` is a process-wide kernel object handle owned exclusively
// by `NtfsVolume` and is safe to move across threads.
unsafe impl Send for NtfsVolume {}

impl NtfsVolume {
    /// Opens a read-only handle to the NTFS volume for `drive_letter` (e.g. `'C'`).
    ///
    /// Returns [`NtfsError::AccessDenied`] if the process lacks Administrator privileges.
    pub fn open(drive_letter: char) -> Result<Self, NtfsError> {
        Self::open_with_flags(drive_letter, 0)
    }

    /// Opens an overlapped (async event-driven) read-only handle to the NTFS volume for `drive_letter`.
    pub fn open_overlapped(drive_letter: char) -> Result<Self, NtfsError> {
        Self::open_with_flags(drive_letter, FILE_FLAG_OVERLAPPED)
    }

    fn open_with_flags(drive_letter: char, flags_and_attrs: u32) -> Result<Self, NtfsError> {
        if !drive_letter.is_ascii_alphabetic() {
            return Err(NtfsError::InvalidDriveLetter(drive_letter));
        }
        let drive = drive_letter.to_ascii_uppercase();

        // Device path `\\.\X:` encoded as null-terminated UTF-16.
        let path_utf16: [u16; 7] = [
            b'\\' as u16,
            b'\\' as u16,
            b'.' as u16,
            b'\\' as u16,
            drive as u16,
            b':' as u16,
            0,
        ];

        // SAFETY: `path_utf16` is a valid null-terminated UTF-16 buffer for the duration of the call,
        // and null pointers are permitted by Win32 for optional security attributes and template handle.
        let handle = unsafe {
            CreateFileW(
                path_utf16.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                flags_and_attrs,
                ptr::null_mut(),
            )
        };

        if handle == INVALID_HANDLE_VALUE {
            // SAFETY: `GetLastError` reads thread-local Win32 error state and has no memory preconditions.
            let code = unsafe { GetLastError() };
            if code == ERROR_ACCESS_DENIED {
                return Err(NtfsError::AccessDenied { drive });
            }
            return Err(NtfsError::Win32 {
                operation: "CreateFileW",
                code,
            });
        }

        Ok(Self {
            handle,
            drive_letter: drive,
        })
    }

    /// Returns the raw Win32 volume handle.
    #[inline]
    pub fn handle(&self) -> HANDLE {
        self.handle
    }

    /// Returns the uppercase drive letter (e.g. `'C'`).
    #[inline]
    pub fn drive_letter(&self) -> char {
        self.drive_letter
    }
}

impl Drop for NtfsVolume {
    fn drop(&mut self) {
        if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            // SAFETY: `self.handle` is a valid Win32 handle owned exclusively by this `NtfsVolume`
            // and is closed exactly once on drop.
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Lists all currently mounted NTFS drive letters (e.g. `['C', 'D']`).
pub fn list_ntfs_drives() -> Result<Vec<char>, NtfsError> {
    // SAFETY: `GetLogicalDrives` takes no arguments and returns a bitmask of logical drives.
    let mask = unsafe { GetLogicalDrives() };
    if mask == 0 {
        // SAFETY: `GetLastError` reads thread-local Win32 error state and has no memory preconditions.
        let code = unsafe { GetLastError() };
        return Err(NtfsError::Win32 {
            operation: "GetLogicalDrives",
            code,
        });
    }

    const NTFS_UTF16: [u16; 4] = [b'N' as u16, b'T' as u16, b'F' as u16, b'S' as u16];
    let mut ntfs_drives = Vec::new();

    for bit in 0..26u32 {
        if (mask & (1u32 << bit)) == 0 {
            continue;
        }
        let drive = (b'A' + bit as u8) as char;
        let root_path: [u16; 4] = [drive as u16, b':' as u16, b'\\' as u16, 0];
        let mut fs_name_buf = [0u16; 32];

        // SAFETY: `root_path` is a valid null-terminated UTF-16 string; `fs_name_buf` is a writable
        // buffer of length `fs_name_buf.len()`; optional output pointers are passed as null.
        let ok = unsafe {
            GetVolumeInformationW(
                root_path.as_ptr(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                fs_name_buf.as_mut_ptr(),
                fs_name_buf.len() as u32,
            )
        };

        if ok == 0 {
            // Skip inaccessible, unready, or removable drives without media.
            continue;
        }

        let len = fs_name_buf
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(fs_name_buf.len());
        if fs_name_buf[..len] == NTFS_UTF16 {
            ntfs_drives.push(drive);
        }
    }

    Ok(ntfs_drives)
}
