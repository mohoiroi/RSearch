use std::fs;
use std::path::{Path, PathBuf};

use parking_lot::RwLock;
use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;

use crate::index::search::{fold_diacritics, SearchHit};

/// Hard cap on indexed entries from optional non-NTFS folders (prevents unbounded RAM growth).
pub const MAX_EXTRA_ENTRIES: usize = 100_000;

#[derive(Debug, Clone)]
struct ExtraEntry {
    name: String,
    folded_lower: String,
    path: String,
    is_dir: bool,
}

/// Optional opt-in index for non-NTFS locations (exFAT / FAT32 USB drives, SMB network shares).
///
/// Strictly refuses NTFS local drives (which MUST always be indexed via MFT + USN Journal).
#[derive(Debug, Default)]
pub struct ExtraFolderIndex {
    roots: RwLock<Vec<PathBuf>>,
    entries: RwLock<Vec<ExtraEntry>>,
}

impl ExtraFolderIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if `path` resides on a local NTFS volume (and must NOT be crawled via `read_dir`).
    pub fn is_local_ntfs_path(path: &Path) -> bool {
        let s = path.to_string_lossy();
        let bytes = s.as_bytes();
        if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
            return false;
        }
        let drive = (bytes[0] as char).to_ascii_uppercase();
        let root_path: [u16; 4] = [drive as u16, b':' as u16, b'\\' as u16, 0];
        let mut fs_name_buf = [0u16; 32];
        // SAFETY: `root_path` is null-terminated UTF-16 and `fs_name_buf` is a valid writable buffer.
        let ok = unsafe {
            GetVolumeInformationW(
                root_path.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_name_buf.as_mut_ptr(),
                fs_name_buf.len() as u32,
            )
        };
        if ok == 0 {
            return false;
        }
        const NTFS_UTF16: [u16; 4] = [b'N' as u16, b'T' as u16, b'F' as u16, b'S' as u16];
        let len = fs_name_buf
            .iter()
            .position(|&u| u == 0)
            .unwrap_or(fs_name_buf.len());
        fs_name_buf[..len] == NTFS_UTF16
    }

    /// Replaces the list of non-NTFS roots and re-indexes them (bounded by [`MAX_EXTRA_ENTRIES`]).
    /// Any local NTFS path is automatically skipped to enforce MFT-only NTFS scanning.
    pub fn set_roots_and_scan(&self, roots: Vec<PathBuf>) -> usize {
        let non_ntfs: Vec<PathBuf> = roots
            .into_iter()
            .filter(|p| !Self::is_local_ntfs_path(p) && p.exists())
            .collect();

        let mut collected: Vec<ExtraEntry> = Vec::new();
        for root in &non_ntfs {
            scan_non_ntfs_dir(root, &mut collected, 0);
            if collected.len() >= MAX_EXTRA_ENTRIES {
                break;
            }
        }
        collected.shrink_to_fit();
        let count = collected.len();
        *self.roots.write() = non_ntfs;
        *self.entries.write() = collected;
        count
    }

    pub fn len(&self) -> usize {
        self.entries.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.read().is_empty()
    }

    /// Searches indexed non-NTFS entries by diacritic-folded case-insensitive substring tokens.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let q = query.trim();
        if q.is_empty() || limit == 0 {
            return Vec::new();
        }
        let terms: Vec<String> = q
            .split_whitespace()
            .filter(|t| !t.contains(':') && !t.starts_with('!'))
            .map(|t| fold_diacritics(&t.to_lowercase()))
            .collect();
        if terms.is_empty() {
            return Vec::new();
        }

        let guard = self.entries.read();
        let mut out = Vec::new();
        for e in guard.iter() {
            if terms.iter().all(|t| e.folded_lower.contains(t.as_str())) {
                let drive = e
                    .path
                    .as_bytes()
                    .first()
                    .copied()
                    .filter(|b| b.is_ascii_alphabetic())
                    .map(|b| (b as char).to_ascii_uppercase())
                    .unwrap_or('\\');
                out.push(SearchHit {
                    drive,
                    frn: 0,
                    is_dir: e.is_dir,
                    name: e.name.clone(),
                    path: e.path.clone(),
                });
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }
}

fn scan_non_ntfs_dir(dir: &Path, out: &mut Vec<ExtraEntry>, depth: u8) {
    if depth > 16 || out.len() >= MAX_EXTRA_ENTRIES {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for item in rd.flatten() {
        if out.len() >= MAX_EXTRA_ENTRIES {
            break;
        }
        let path = item.path();
        let is_dir = item.file_type().is_ok_and(|ft| ft.is_dir());
        let name = item.file_name().to_string_lossy().into_owned();
        if name.is_empty() {
            continue;
        }
        let folded_lower = fold_diacritics(&name.to_lowercase());
        out.push(ExtraEntry {
            name,
            folded_lower,
            path: path.to_string_lossy().into_owned(),
            is_dir,
        });
        if is_dir {
            scan_non_ntfs_dir(&path, out, depth + 1);
        }
    }
}
