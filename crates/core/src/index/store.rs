use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::{RwLock, RwLockReadGuard};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::index::search::CategoryExtensions;
use crate::ntfs::mft::{normalize_frn, EntryFlags, MftNode, MftScanResult, NTFS_ROOT_FRN};
use crate::ntfs::volume::NtfsError;
use crate::ntfs::watcher::UsnDelta;

/// Maximum parent-chain hops when resolving a path (prevents infinite loops on corrupted MFT data).
pub const MAX_PATH_DEPTH: usize = 256;

/// Contiguous UTF-8 byte arena storing all filenames for a volume.
#[derive(Debug, Default)]
pub struct StringArena {
    bytes: Vec<u8>,
}

impl StringArena {
    pub fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    pub fn from_vec(mut bytes: Vec<u8>) -> Self {
        bytes.shrink_to_fit();
        Self { bytes }
    }

    /// Appends a UTF-8 string to the arena and returns `(offset, len)`.
    pub fn push(&mut self, value: &str) -> Result<(u32, u16), NtfsError> {
        let start = self.bytes.len();
        let offset = u32::try_from(start).map_err(|_| NtfsError::ArenaOverflow)?;
        let len = u16::try_from(value.len()).map_err(|_| NtfsError::ArenaOverflow)?;
        self.bytes.extend_from_slice(value.as_bytes());
        Ok((offset, len))
    }

    /// Retrieves the UTF-8 slice at `(offset, len)` without redundant UTF-8 re-validation.
    #[inline]
    pub fn get(&self, offset: u32, len: u16) -> &str {
        let start = offset as usize;
        let end = start.saturating_add(len as usize);
        if let Some(slice) = self.bytes.get(start..end) {
            // SAFETY: `StringArena` only appends valid UTF-8 `&str` slices via `push`
            // or bytes validated once in `read_snapshot` with checked char boundaries.
            unsafe { std::str::from_utf8_unchecked(slice) }
        } else {
            ""
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn shrink_to_fit(&mut self) {
        self.bytes.shrink_to_fit();
    }

    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Fixed-size index entry stored in a flat `Vec<FileEntry>` (24 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileEntry {
    pub frn: u64,
    pub parent_frn: u64,
    pub name_offset: u32,
    pub name_len: u16,
    pub flags: u16,
}

impl FileEntry {
    #[inline]
    pub const fn is_dir(&self) -> bool {
        (self.flags & EntryFlags::DIRECTORY) != 0
    }

    #[inline]
    pub const fn is_deleted(&self) -> bool {
        (self.flags & EntryFlags::DELETED) != 0
    }

    #[inline]
    pub const fn is_ascii(&self) -> bool {
        (self.flags & EntryFlags::NON_ASCII) == 0
    }
}

impl From<MftNode> for FileEntry {
    #[inline]
    fn from(node: MftNode) -> Self {
        Self {
            frn: normalize_frn(node.frn),
            parent_frn: normalize_frn(node.parent_frn),
            name_offset: node.name_offset,
            name_len: node.name_len,
            flags: node.flags,
        }
    }
}

/// Compact in-memory index for a single NTFS volume.
///
/// RAM + CPU optimization:
/// - `dir_frn_to_idx` indexes **only directories** (~8-10% of MFT entries) for O(1) parent-chain resolution.
/// - `entries[..sorted_prefix_len]` is sorted by 48-bit FRN (from `FSCTL_ENUM_USN_DATA`), enabling
///   O(log N) (~200 ns) FRN lookups with **0 extra RAM** for ~900k scanned files.
/// - `recent_frn_to_idx` indexes only newly created tail entries (`idx >= sorted_prefix_len`) in O(1).
#[derive(Debug)]
pub struct VolumeIndex {
    pub drive: char,
    pub arena: StringArena,
    pub entries: Vec<FileEntry>,
    pub dir_frn_to_idx: FxHashMap<u64, u32>,
    recent_frn_to_idx: FxHashMap<u64, u32>,
    sorted_prefix_len: usize,
    live_count: usize,
    pub journal_id: u64,
    pub next_usn: i64,
}

impl VolumeIndex {
    pub fn new(drive: char) -> Self {
        Self {
            drive: drive.to_ascii_uppercase(),
            arena: StringArena::new(),
            entries: Vec::new(),
            dir_frn_to_idx: FxHashMap::default(),
            recent_frn_to_idx: FxHashMap::default(),
            sorted_prefix_len: 0,
            live_count: 0,
            journal_id: 0,
            next_usn: 0,
        }
    }

    /// Builds a tightly compacted, FRN-sorted [`VolumeIndex`] directly from an [`MftScanResult`].
    pub fn from_scan_result(drive: char, scan: MftScanResult) -> Self {
        let drive = drive.to_ascii_uppercase();
        let mut entries: Vec<FileEntry> = scan
            .nodes
            .into_iter()
            .take(u32::MAX as usize)
            .map(FileEntry::from)
            .collect();

        // `FSCTL_ENUM_USN_DATA` normally yields ascending FRNs; sort only if out-of-order.
        if !entries.windows(2).all(|w| w[0].frn <= w[1].frn) {
            entries.sort_unstable_by_key(|e| e.frn);
        }

        let dir_count = entries.iter().filter(|e| e.is_dir()).count();
        let mut dir_frn_to_idx =
            FxHashMap::with_capacity_and_hasher(dir_count, Default::default());
        for (idx, entry) in entries.iter().enumerate() {
            if entry.is_dir() {
                dir_frn_to_idx.insert(entry.frn, idx as u32);
            }
        }

        entries.shrink_to_fit();
        let count = entries.len();

        Self {
            drive,
            arena: StringArena::from_vec(scan.name_arena),
            entries,
            dir_frn_to_idx,
            recent_frn_to_idx: FxHashMap::default(),
            sorted_prefix_len: count,
            live_count: count,
            journal_id: scan.journal.usn_journal_id,
            next_usn: scan.journal.next_usn,
        }
    }

    #[inline]
    pub fn name_of(&self, entry: &FileEntry) -> &str {
        self.arena.get(entry.name_offset, entry.name_len)
    }

    #[inline]
    pub fn live_len(&self) -> usize {
        self.live_count
    }

    /// Finds the slot index of an entry by normalized 48-bit FRN in O(1) / O(log N).
    /// May return a deleted tombstone slot inside `..sorted_prefix_len` so `add_or_update` can revive it.
    fn find_slot_by_frn(&self, frn: u64) -> Option<u32> {
        if let Some(&idx) = self.dir_frn_to_idx.get(&frn) {
            return Some(idx);
        }
        if let Some(&idx) = self.recent_frn_to_idx.get(&frn) {
            return Some(idx);
        }
        if self.sorted_prefix_len > 0 {
            if let Ok(pos) = self.entries[..self.sorted_prefix_len]
                .binary_search_by_key(&frn, |e| e.frn)
            {
                return u32::try_from(pos).ok();
            }
        }
        None
    }

    /// Finds the index of a **live** (non-deleted) entry by normalized 48-bit FRN in O(1) / O(log N).
    fn find_idx_by_frn(&self, frn: u64) -> Option<u32> {
        let idx = self.find_slot_by_frn(frn)?;
        if self.entries.get(idx as usize).is_some_and(|e| !e.is_deleted()) {
            Some(idx)
        } else {
            None
        }
    }

    /// Lazily resolves the full Windows path for `entry_idx` by walking `parent_frn` up to root `5`.
    ///
    /// Caps traversal at [`MAX_PATH_DEPTH`] (256) levels to guard against corrupted parent cycles.
    pub fn resolve_path(&self, entry_idx: u32) -> Option<String> {
        let start = self.entries.get(entry_idx as usize)?;
        if start.is_deleted() {
            return None;
        }
        if start.frn == NTFS_ROOT_FRN {
            return Some(format!("{}:\\", self.drive));
        }

        let mut parts: Vec<&str> = Vec::with_capacity(16);
        let mut current = *start;
        let mut reached_root = false;

        for _ in 0..MAX_PATH_DEPTH {
            if current.is_deleted() {
                return None;
            }
            parts.push(self.name_of(&current));

            let parent_frn = normalize_frn(current.parent_frn);
            if parent_frn == NTFS_ROOT_FRN {
                reached_root = true;
                break;
            }
            if parent_frn == current.frn {
                return None;
            }

            let &parent_idx = self.dir_frn_to_idx.get(&parent_frn)?;
            current = *self.entries.get(parent_idx as usize)?;
        }

        if !reached_root {
            return None;
        }

        let total_len: usize = 3
            + parts.iter().map(|p| p.len()).sum::<usize>()
            + parts.len().saturating_sub(1);
        let mut path = String::with_capacity(total_len);
        path.push(self.drive);
        path.push_str(":\\");

        for (i, part) in parts.iter().rev().enumerate() {
            if i > 0 {
                path.push('\\');
            }
            path.push_str(part);
        }

        Some(path)
    }

    /// Inserts a new entry or updates an existing entry with the same 48-bit normalized FRN in O(1)/O(log N).
    /// Reuses existing `arena` bytes when the filename is unchanged.
    pub fn add_or_update(
        &mut self,
        frn: u64,
        parent_frn: u64,
        name: &str,
        is_dir: bool,
    ) -> Result<u32, NtfsError> {
        let frn = normalize_frn(frn);
        let parent_frn = normalize_frn(parent_frn);
        let mut flags = if is_dir {
            EntryFlags::DIRECTORY
        } else {
            EntryFlags::NONE
        };
        if !name.is_ascii() {
            flags |= EntryFlags::NON_ASCII;
        }

        if let Some(idx) = self.find_slot_by_frn(frn) {
            if let Some(&existing) = self.entries.get(idx as usize) {
                let was_deleted = existing.is_deleted();
                let same_name = !was_deleted && self.name_of(&existing) == name;
                if same_name && existing.parent_frn == parent_frn && existing.flags == flags {
                    return Ok(idx);
                }
                let (name_offset, name_len) = if same_name {
                    (existing.name_offset, existing.name_len)
                } else {
                    self.arena.push(name)?
                };
                let was_dir = !was_deleted && existing.is_dir();
                self.entries[idx as usize] = FileEntry {
                    frn,
                    parent_frn,
                    name_offset,
                    name_len,
                    flags,
                };
                if was_deleted {
                    self.live_count += 1;
                }
                if is_dir && !was_dir {
                    self.dir_frn_to_idx.insert(frn, idx);
                } else if !is_dir && was_dir {
                    self.dir_frn_to_idx.remove(&frn);
                }
                return Ok(idx);
            }
        }

        let (name_offset, name_len) = self.arena.push(name)?;
        let idx = u32::try_from(self.entries.len()).map_err(|_| NtfsError::ArenaOverflow)?;
        self.entries.push(FileEntry {
            frn,
            parent_frn,
            name_offset,
            name_len,
            flags,
        });
        self.recent_frn_to_idx.insert(frn, idx);
        if is_dir {
            self.dir_frn_to_idx.insert(frn, idx);
        }
        self.live_count += 1;
        Ok(idx)
    }

    /// Removes the entry with the given FRN in O(1)/O(log N).
    /// Tombstones entries in `..sorted_prefix_len` to preserve binary-search order; `swap_remove`s tail entries.
    pub fn remove_by_frn(&mut self, frn: u64) -> bool {
        let frn = normalize_frn(frn);
        let Some(idx) = self.find_idx_by_frn(frn) else {
            return false;
        };
        let idx_usize = idx as usize;
        if idx_usize >= self.entries.len() {
            return false;
        }

        if idx_usize < self.sorted_prefix_len {
            let entry = &mut self.entries[idx_usize];
            if entry.is_dir() {
                self.dir_frn_to_idx.remove(&frn);
            }
            entry.flags = EntryFlags::DELETED;
            entry.name_len = 0;
            self.live_count = self.live_count.saturating_sub(1);
            return true;
        }

        let removed = self.entries.swap_remove(idx_usize);
        self.recent_frn_to_idx.remove(&frn);
        if removed.is_dir() {
            self.dir_frn_to_idx.remove(&frn);
        }
        if let Some(moved) = self.entries.get(idx_usize) {
            self.recent_frn_to_idx.insert(moved.frn, idx);
            if moved.is_dir() {
                self.dir_frn_to_idx.insert(moved.frn, idx);
            }
        }
        self.live_count = self.live_count.saturating_sub(1);
        true
    }

    /// Updates the parent FRN and filename of an existing entry by FRN.
    pub fn rename_by_frn(
        &mut self,
        frn: u64,
        new_parent_frn: u64,
        new_name: &str,
        is_dir: Option<bool>,
    ) -> Result<bool, NtfsError> {
        let frn = normalize_frn(frn);
        let new_parent_frn = normalize_frn(new_parent_frn);
        let Some(idx) = self.find_idx_by_frn(frn) else {
            return Ok(false);
        };
        let Some(&existing) = self.entries.get(idx as usize) else {
            return Ok(false);
        };
        let (name_offset, name_len) = if self.name_of(&existing) == new_name {
            (existing.name_offset, existing.name_len)
        } else {
            self.arena.push(new_name)?
        };
        if let Some(entry) = self.entries.get_mut(idx as usize) {
            let was_dir = entry.is_dir();
            entry.parent_frn = new_parent_frn;
            entry.name_offset = name_offset;
            entry.name_len = name_len;
            let dir_flag = match is_dir {
                Some(true) => EntryFlags::DIRECTORY,
                Some(false) => EntryFlags::NONE,
                None => entry.flags & EntryFlags::DIRECTORY,
            };
            let ascii_flag = if new_name.is_ascii() {
                EntryFlags::NONE
            } else {
                EntryFlags::NON_ASCII
            };
            entry.flags = dir_flag | ascii_flag;
            if let Some(dir) = is_dir {
                if dir && !was_dir {
                    self.dir_frn_to_idx.insert(frn, idx);
                } else if !dir && was_dir {
                    self.dir_frn_to_idx.remove(&frn);
                }
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Returns `true` when deleted tombstones or unreferenced arena bytes exceed ~15% overhead.
    pub fn needs_compaction(&self) -> bool {
        let total_slots = self.entries.len();
        if total_slots >= 4_096 {
            let dead_slots = total_slots.saturating_sub(self.live_count);
            if dead_slots * 100 >= total_slots * 15 {
                return true;
            }
        }
        let arena_len = self.arena.len();
        if arena_len >= 512 * 1024 {
            let live_bytes: usize = self
                .entries
                .iter()
                .filter(|e| !e.is_deleted())
                .map(|e| e.name_len as usize)
                .sum();
            let wasted = arena_len.saturating_sub(live_bytes);
            if wasted * 100 >= arena_len * 15 {
                return true;
            }
        }
        false
    }

    /// Rebuilds `entries` and `arena` in-place to reclaim tombstones and dead renamed strings,
    /// restoring full FRN-sorted binary-search layout with zero `recent_frn_to_idx` overhead.
    pub fn compact(&mut self) {
        let mut new_entries = Vec::with_capacity(self.live_count);
        let live_bytes: usize = self
            .entries
            .iter()
            .filter(|e| !e.is_deleted())
            .map(|e| e.name_len as usize)
            .sum();
        let mut new_arena_bytes = Vec::with_capacity(live_bytes);

        for entry in &self.entries {
            if entry.is_deleted() {
                continue;
            }
            let name = self.arena.get(entry.name_offset, entry.name_len);
            let Ok(new_offset) = u32::try_from(new_arena_bytes.len()) else {
                continue;
            };
            new_arena_bytes.extend_from_slice(name.as_bytes());
            new_entries.push(FileEntry {
                frn: entry.frn,
                parent_frn: entry.parent_frn,
                name_offset: new_offset,
                name_len: entry.name_len,
                flags: entry.flags,
            });
        }

        if !new_entries.windows(2).all(|w| w[0].frn <= w[1].frn) {
            new_entries.sort_unstable_by_key(|e| e.frn);
        }

        let dir_count = new_entries.iter().filter(|e| e.is_dir()).count();
        let mut dir_frn_to_idx =
            FxHashMap::with_capacity_and_hasher(dir_count, Default::default());
        for (idx, entry) in new_entries.iter().enumerate() {
            if entry.is_dir() {
                dir_frn_to_idx.insert(entry.frn, idx as u32);
            }
        }

        new_entries.shrink_to_fit();
        let count = new_entries.len();
        self.arena = StringArena::from_vec(new_arena_bytes);
        self.entries = new_entries;
        self.dir_frn_to_idx = dir_frn_to_idx;
        self.recent_frn_to_idx.clear();
        self.recent_frn_to_idx.shrink_to_fit();
        self.sorted_prefix_len = count;
        self.live_count = count;
    }

    /// Applies a single [`UsnDelta`] directly to this volume without acquiring locks.
    pub fn apply_usn_delta(&mut self, delta: &UsnDelta) -> bool {
        match delta {
            UsnDelta::AddOrUpdate {
                frn,
                parent_frn,
                name,
                is_dir,
            } => self.add_or_update(*frn, *parent_frn, name, *is_dir).is_ok(),
            UsnDelta::Remove { frn } => self.remove_by_frn(*frn),
            UsnDelta::Rename {
                frn,
                parent_frn,
                name,
                is_dir,
            } => match self.rename_by_frn(*frn, *parent_frn, name, Some(*is_dir)) {
                Ok(true) => true,
                Ok(false) => self.add_or_update(*frn, *parent_frn, name, *is_dir).is_ok(),
                Err(_) => false,
            },
        }
    }

    /// Computes the set of directory FRNs excluded by `patterns` (including all descendant directories)
    /// in O(D) over directories only, so file scans skip entire excluded subtrees in O(1).
    pub fn build_excluded_dir_set(&self, patterns: &[String]) -> FxHashSet<u64> {
        let mut excluded = FxHashSet::default();
        if patterns.is_empty() || self.dir_frn_to_idx.is_empty() {
            return excluded;
        }
        let has_path_pat = patterns.iter().any(|p| p.contains('\\') || p.contains(':'));
        let mut state: FxHashMap<u64, u8> =
            FxHashMap::with_capacity_and_hasher(self.dir_frn_to_idx.len(), Default::default());

        let mut stack: Vec<u64> = Vec::with_capacity(32);
        for (&dir_frn, &dir_idx) in &self.dir_frn_to_idx {
            if state.contains_key(&dir_frn) {
                continue;
            }
            stack.clear();
            let mut cur_frn = dir_frn;
            let mut cur_idx = dir_idx;
            let mut inherited_excl = false;

            for _ in 0..MAX_PATH_DEPTH {
                if let Some(&st) = state.get(&cur_frn) {
                    inherited_excl = st == 2;
                    break;
                }
                let Some(entry) = self.entries.get(cur_idx as usize) else {
                    break;
                };
                if entry.is_deleted() {
                    break;
                }
                let name = self.name_of(entry);
                let direct_match = name_matches_any_exclude(name, patterns)
                    || (has_path_pat
                        && self.resolve_path(cur_idx).is_some_and(|p| {
                            let lp = p.to_ascii_lowercase();
                            patterns.iter().any(|pat| {
                                (pat.contains('\\') || pat.contains(':')) && lp.contains(pat.as_str())
                            })
                        }));
                stack.push(cur_frn);
                if direct_match {
                    inherited_excl = true;
                    break;
                }
                let parent = normalize_frn(entry.parent_frn);
                if parent == NTFS_ROOT_FRN || parent == cur_frn {
                    break;
                }
                let Some(&p_idx) = self.dir_frn_to_idx.get(&parent) else {
                    break;
                };
                cur_frn = parent;
                cur_idx = p_idx;
            }

            let mark = if inherited_excl { 2u8 } else { 1u8 };
            for f in &stack {
                state.insert(*f, mark);
                if inherited_excl {
                    excluded.insert(*f);
                }
            }
        }
        excluded
    }
}

/// Checks if a single entry name matches any non-path exclude pattern (case-insensitive substring).
#[inline]
pub fn name_matches_any_exclude(name: &str, patterns: &[String]) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    patterns.iter().any(|pat| {
        if pat.contains('\\') || pat.contains(':') {
            false
        } else {
            lower.contains(pat.as_str())
        }
    })
}

/// Summary statistics for a single indexed volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeStats {
    pub drive: char,
    pub entry_count: usize,
    pub arena_bytes: usize,
    pub journal_id: u64,
    pub next_usn: i64,
}

/// Thread-safe multi-volume index backed by `parking_lot::RwLock`.
#[derive(Debug, Default)]
pub struct IndexEngine {
    volumes: RwLock<FxHashMap<char, VolumeIndex>>,
    category_exts: RwLock<CategoryExtensions>,
    exclude_patterns: RwLock<Vec<String>>,
    mutation_epoch: AtomicU64,
}

impl IndexEngine {
    pub fn new() -> Self {
        Self {
            volumes: RwLock::new(FxHashMap::default()),
            category_exts: RwLock::new(CategoryExtensions::default()),
            exclude_patterns: RwLock::new(Vec::new()),
            mutation_epoch: AtomicU64::new(0),
        }
    }

    /// Sets case-insensitive exclude patterns (folder names or path fragments like `node_modules`, `.git`, `c:\windows\winsxs`).
    pub fn set_exclude_patterns(&self, patterns: Vec<String>) {
        let mut cleaned: Vec<String> = patterns
            .into_iter()
            .map(|p| p.trim().replace('/', "\\").to_ascii_lowercase())
            .filter(|p| !p.is_empty())
            .collect();
        cleaned.sort_unstable();
        cleaned.dedup();
        *self.exclude_patterns.write() = cleaned;
        self.bump_epoch();
    }

    pub(crate) fn read_exclude_patterns(&self) -> RwLockReadGuard<'_, Vec<String>> {
        self.exclude_patterns.read()
    }

    /// Monotonically increasing counter bumped on every index or category-extension change.
    /// Used by incremental search caches to guarantee 100% freshness.
    #[inline]
    pub fn mutation_epoch(&self) -> u64 {
        self.mutation_epoch.load(Ordering::Acquire)
    }

    #[inline]
    fn bump_epoch(&self) {
        self.mutation_epoch.fetch_add(1, Ordering::Release);
    }

    /// Replaces the configurable extension sets used by category filters and macros (`pic:`, `zip:`, etc.).
    pub fn set_category_extensions(&self, mut exts: CategoryExtensions) {
        for list in [
            &mut exts.audio,
            &mut exts.compressed,
            &mut exts.document,
            &mut exts.executable,
            &mut exts.picture,
            &mut exts.video,
        ] {
            for s in list.iter_mut() {
                s.make_ascii_lowercase();
            }
            list.sort_unstable();
            list.dedup();
        }
        *self.category_exts.write() = exts;
        self.bump_epoch();
    }

    pub(crate) fn read_category_exts(&self) -> RwLockReadGuard<'_, CategoryExtensions> {
        self.category_exts.read()
    }

    /// Inserts or replaces the full index for a volume.
    pub fn replace_volume(&self, volume: VolumeIndex) {
        let drive = volume.drive.to_ascii_uppercase();
        self.volumes.write().insert(drive, volume);
        self.bump_epoch();
    }

    /// Removes indexed volumes not present in `active_drives` (e.g. unplugged USB drives).
    pub fn retain_volumes(&self, active_drives: &[char]) {
        self.volumes
            .write()
            .retain(|d, _| active_drives.iter().any(|a| a.eq_ignore_ascii_case(d)));
        self.bump_epoch();
    }

    /// Lazily resolves the full path for `entry_idx` on `volume`.
    pub fn resolve_path(&self, volume: char, entry_idx: u32) -> Option<String> {
        let drive = volume.to_ascii_uppercase();
        let guard = self.volumes.read();
        let vol = guard.get(&drive)?;
        vol.resolve_path(entry_idx)
    }

    /// Returns `(name, is_dir, full_path)` for `(volume, entry_idx)` in a single read lock.
    /// Designed for Win32 `LVS_OWNERDATA` virtual listviews rendering only visible rows.
    pub fn resolve_display_row(&self, volume: char, entry_idx: u32) -> Option<(String, bool, String)> {
        let drive = volume.to_ascii_uppercase();
        let guard = self.volumes.read();
        let vol = guard.get(&drive)?;
        let entry = *vol.entries.get(entry_idx as usize)?;
        if entry.is_deleted() {
            return None;
        }
        let name = vol.name_of(&entry).to_owned();
        let full_path = vol.resolve_path(entry_idx)?;
        Some((name, entry.is_dir(), full_path))
    }

    /// Adds or updates a single entry on `volume` (creating the volume entry if absent).
    pub fn add_or_update(
        &self,
        volume: char,
        frn: u64,
        parent_frn: u64,
        name: &str,
        is_dir: bool,
    ) -> Result<u32, NtfsError> {
        let drive = volume.to_ascii_uppercase();
        let mut guard = self.volumes.write();
        let vol = guard.entry(drive).or_insert_with(|| VolumeIndex::new(drive));
        let res = vol.add_or_update(frn, parent_frn, name, is_dir);
        if res.is_ok() {
            self.bump_epoch();
        }
        res
    }

    /// Removes an entry by FRN on `volume`.
    pub fn remove_by_frn(&self, volume: char, frn: u64) -> bool {
        let drive = volume.to_ascii_uppercase();
        let mut guard = self.volumes.write();
        let removed = guard
            .get_mut(&drive)
            .is_some_and(|vol| vol.remove_by_frn(frn));
        if removed {
            self.bump_epoch();
        }
        removed
    }

    /// Renames or moves an entry by FRN on `volume`.
    pub fn rename_by_frn(
        &self,
        volume: char,
        frn: u64,
        new_parent_frn: u64,
        new_name: &str,
        is_dir: Option<bool>,
    ) -> Result<bool, NtfsError> {
        let drive = volume.to_ascii_uppercase();
        let mut guard = self.volumes.write();
        let res = match guard.get_mut(&drive) {
            Some(vol) => vol.rename_by_frn(frn, new_parent_frn, new_name, is_dir),
            None => Ok(false),
        };
        if matches!(res, Ok(true)) {
            self.bump_epoch();
        }
        res
    }

    /// Updates the tracked `next_usn` cursor for `volume`.
    pub fn update_next_usn(&self, volume: char, next_usn: i64) {
        let drive = volume.to_ascii_uppercase();
        if let Some(vol) = self.volumes.write().get_mut(&drive) {
            vol.next_usn = next_usn;
        }
    }

    /// Applies a batch of [`UsnDelta`] events on `volume` under a SINGLE write lock and bumps
    /// `mutation_epoch` at most once, avoiding lock contention during bulk filesystem churn.
    pub fn apply_usn_batch(
        &self,
        volume: char,
        deltas: &[UsnDelta],
        new_next_usn: Option<i64>,
    ) -> usize {
        if deltas.is_empty() && new_next_usn.is_none() {
            return 0;
        }
        let drive = volume.to_ascii_uppercase();
        let mut guard = self.volumes.write();
        let vol = guard.entry(drive).or_insert_with(|| VolumeIndex::new(drive));
        let mut applied = 0usize;
        for delta in deltas {
            if vol.apply_usn_delta(delta) {
                applied += 1;
            }
        }
        if let Some(usn) = new_next_usn {
            vol.next_usn = usn;
        }
        drop(guard);
        if applied > 0 {
            self.bump_epoch();
        }
        applied
    }

    /// Compacts any volume whose tombstone or dead-arena overhead exceeds ~15%.
    /// Returns the number of volumes compacted.
    pub fn compact_if_needed(&self) -> usize {
        let mut guard = self.volumes.write();
        let mut compacted = 0usize;
        for vol in guard.values_mut() {
            if vol.needs_compaction() {
                vol.compact();
                compacted += 1;
            }
        }
        drop(guard);
        if compacted > 0 {
            self.bump_epoch();
        }
        compacted
    }

    /// Returns total indexed live entries across all mounted volumes.
    pub fn total_entries(&self) -> usize {
        self.volumes.read().values().map(|v| v.live_count).sum()
    }

    /// Returns per-volume statistics sorted by drive letter.
    pub fn volume_stats(&self) -> Vec<VolumeStats> {
        let guard = self.volumes.read();
        let mut stats: Vec<VolumeStats> = guard
            .values()
            .map(|v| VolumeStats {
                drive: v.drive,
                entry_count: v.live_count,
                arena_bytes: v.arena.len(),
                journal_id: v.journal_id,
                next_usn: v.next_usn,
            })
            .collect();
        stats.sort_by_key(|s| s.drive);
        stats
    }

    pub(crate) fn read_volumes(&self) -> RwLockReadGuard<'_, FxHashMap<char, VolumeIndex>> {
        self.volumes.read()
    }

    /// Writes all indexed volumes in compact binary snapshot format to any `Write` stream
    /// (shared by on-disk cache and the `RSearchService` Named Pipe IPC).
    pub fn write_snapshot<W: Write>(&self, w: &mut W) -> io::Result<()> {
        let guard = self.volumes.read();
        let mut vols: Vec<&VolumeIndex> = guard.values().collect();
        vols.sort_by_key(|v| v.drive);

        w.write_all(b"RSRC")?;
        w.write_all(&1u32.to_le_bytes())?;
        w.write_all(&(vols.len() as u32).to_le_bytes())?;

        for vol in vols {
            w.write_all(&[vol.drive as u8])?;
            w.write_all(&vol.journal_id.to_le_bytes())?;
            w.write_all(&vol.next_usn.to_le_bytes())?;
            let arena_bytes = vol.arena.as_bytes();
            w.write_all(&(arena_bytes.len() as u32).to_le_bytes())?;
            w.write_all(arena_bytes)?;
            w.write_all(&(vol.live_count as u32).to_le_bytes())?;
            for e in &vol.entries {
                if e.is_deleted() {
                    continue;
                }
                let mut rec = [0u8; 24];
                rec[0..8].copy_from_slice(&e.frn.to_le_bytes());
                rec[8..16].copy_from_slice(&e.parent_frn.to_le_bytes());
                rec[16..20].copy_from_slice(&e.name_offset.to_le_bytes());
                rec[20..22].copy_from_slice(&e.name_len.to_le_bytes());
                rec[22..24].copy_from_slice(&e.flags.to_le_bytes());
                w.write_all(&rec)?;
            }
        }
        w.flush()?;
        Ok(())
    }

    /// Reads indexed volumes from a binary snapshot stream written by [`Self::write_snapshot`].
    pub fn read_snapshot<R: Read>(&self, r: &mut R) -> io::Result<Vec<char>> {
        let mut header = [0u8; 12];
        r.read_exact(&mut header)?;
        if &header[0..4] != b"RSRC" {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad magic"));
        }
        let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
        if version != 1 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad version"));
        }
        let vol_count = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
        if vol_count > 32 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "too many volumes"));
        }

        let mut loaded = FxHashMap::default();
        let mut drives = Vec::with_capacity(vol_count);

        for _ in 0..vol_count {
            let mut vhdr = [0u8; 21];
            r.read_exact(&mut vhdr)?;
            let drive = (vhdr[0] as char).to_ascii_uppercase();
            let journal_id = u64::from_le_bytes(vhdr[1..9].try_into().unwrap());
            let next_usn = i64::from_le_bytes(vhdr[9..17].try_into().unwrap());
            let arena_len = u32::from_le_bytes(vhdr[17..21].try_into().unwrap()) as usize;

            let mut arena_bytes = vec![0u8; arena_len];
            r.read_exact(&mut arena_bytes)?;
            let arena_str = std::str::from_utf8(&arena_bytes).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8 in arena")
            })?;

            let mut count_buf = [0u8; 4];
            r.read_exact(&mut count_buf)?;
            let entry_count = u32::from_le_bytes(count_buf) as usize;

            let mut entries = Vec::with_capacity(entry_count);
            let mut rec = [0u8; 24];
            for _ in 0..entry_count {
                r.read_exact(&mut rec)?;
                let name_offset = u32::from_le_bytes(rec[16..20].try_into().unwrap());
                let name_len = u16::from_le_bytes(rec[20..22].try_into().unwrap());
                let start = name_offset as usize;
                let end = start.saturating_add(name_len as usize);
                if end > arena_str.len()
                    || !arena_str.is_char_boundary(start)
                    || !arena_str.is_char_boundary(end)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "entry name slice out of UTF-8 bounds",
                    ));
                }
                let mut flags =
                    u16::from_le_bytes(rec[22..24].try_into().unwrap()) & EntryFlags::DIRECTORY;
                if !arena_str[start..end].is_ascii() {
                    flags |= EntryFlags::NON_ASCII;
                }
                let entry = FileEntry {
                    frn: normalize_frn(u64::from_le_bytes(rec[0..8].try_into().unwrap())),
                    parent_frn: normalize_frn(u64::from_le_bytes(rec[8..16].try_into().unwrap())),
                    name_offset,
                    name_len,
                    flags,
                };
                entries.push(entry);
            }
            if !entries.windows(2).all(|w| w[0].frn <= w[1].frn) {
                entries.sort_unstable_by_key(|e| e.frn);
            }
            let dir_count = entries.iter().filter(|e| e.is_dir()).count();
            let mut dir_frn_to_idx =
                FxHashMap::with_capacity_and_hasher(dir_count, Default::default());
            for (idx, entry) in entries.iter().enumerate() {
                if entry.is_dir() {
                    dir_frn_to_idx.insert(entry.frn, idx as u32);
                }
            }
            entries.shrink_to_fit();
            let count = entries.len();

            drives.push(drive);
            loaded.insert(
                drive,
                VolumeIndex {
                    drive,
                    arena: StringArena::from_vec(arena_bytes),
                    entries,
                    dir_frn_to_idx,
                    recent_frn_to_idx: FxHashMap::default(),
                    sorted_prefix_len: count,
                    live_count: count,
                    journal_id,
                    next_usn,
                },
            );
        }

        *self.volumes.write() = loaded;
        self.bump_epoch();
        drives.sort_unstable();
        Ok(drives)
    }

    /// Saves all indexed volumes into a compact binary cache file (atomic write via `.tmp` rename).
    pub fn save_cache(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_path = path.with_extension("bin.tmp");
        {
            let file = File::create(&tmp_path)?;
            let mut w = BufWriter::with_capacity(256 * 1024, file);
            self.write_snapshot(&mut w)?;
        }
        let _ = fs::remove_file(path);
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    /// Loads indexed volumes from a binary cache file created by [`Self::save_cache`].
    pub fn load_cache(&self, path: &Path) -> io::Result<Vec<char>> {
        let file = File::open(path)?;
        let mut r = BufReader::with_capacity(256 * 1024, file);
        self.read_snapshot(&mut r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_path_nested_and_root() {
        let engine = IndexEngine::new();
        let users_idx = engine
            .add_or_update('C', 0x0001_0000_0000_0010, NTFS_ROOT_FRN, "Users", true)
            .unwrap();
        let docs_idx = engine
            .add_or_update(
                'C',
                0x0002_0000_0000_0020,
                0x0001_0000_0000_0010,
                "Tài liệu",
                true,
            )
            .unwrap();
        let file_idx = engine
            .add_or_update(
                'C',
                0x0003_0000_0000_0030,
                0x0002_0000_0000_0020,
                "Báo cáo.pdf",
                false,
            )
            .unwrap();

        assert_eq!(
            engine.resolve_path('C', users_idx).as_deref(),
            Some("C:\\Users")
        );
        assert_eq!(
            engine.resolve_path('c', docs_idx).as_deref(),
            Some("C:\\Users\\Tài liệu")
        );
        assert_eq!(
            engine.resolve_path('C', file_idx).as_deref(),
            Some("C:\\Users\\Tài liệu\\Báo cáo.pdf")
        );
    }

    #[test]
    fn test_resolve_path_guards_against_cycles() {
        let engine = IndexEngine::new();
        let a_idx = engine.add_or_update('D', 100, 200, "loop_a", true).unwrap();
        let _b_idx = engine.add_or_update('D', 200, 100, "loop_b", true).unwrap();

        assert_eq!(engine.resolve_path('D', a_idx), None);
    }

    #[test]
    fn test_frn_48bit_masking_and_crud_operations() {
        let engine = IndexEngine::new();
        let idx1 = engine
            .add_or_update('C', 0x0001_0000_0000_0042, NTFS_ROOT_FRN, "old.txt", false)
            .unwrap();
        let idx2 = engine
            .add_or_update('C', 0x0009_0000_0000_0042, NTFS_ROOT_FRN, "updated.txt", false)
            .unwrap();
        assert_eq!(idx1, idx2);
        assert_eq!(engine.total_entries(), 1);
        assert_eq!(
            engine.resolve_path('C', idx1).as_deref(),
            Some("C:\\updated.txt")
        );

        let renamed = engine
            .rename_by_frn('C', 0x00FF_0000_0000_0042, NTFS_ROOT_FRN, "renamed.txt", None)
            .unwrap();
        assert!(renamed);
        assert_eq!(
            engine.resolve_path('C', idx1).as_deref(),
            Some("C:\\renamed.txt")
        );

        assert!(engine.remove_by_frn('C', 0x00AA_0000_0000_0042));
        assert_eq!(engine.total_entries(), 0);
        assert_eq!(engine.resolve_path('C', idx1), None);
    }

    #[test]
    fn test_disk_cache_roundtrip() {
        let engine = IndexEngine::new();
        let dir_idx = engine.add_or_update('C', 10, NTFS_ROOT_FRN, "Docs", true).unwrap();
        let file_idx = engine.add_or_update('C', 20, 10, "Báo cáo.pdf", false).unwrap();
        assert_eq!(dir_idx, 0);

        let cache_path = std::env::temp_dir().join("rsearch_test_cache_v1.bin");
        engine.save_cache(&cache_path).unwrap();

        let restored = IndexEngine::new();
        let drives = restored.load_cache(&cache_path).unwrap();
        let _ = std::fs::remove_file(&cache_path);

        assert_eq!(drives, vec!['C']);
        assert_eq!(restored.total_entries(), 2);
        assert_eq!(
            restored.resolve_path('C', file_idx).as_deref(),
            Some("C:\\Docs\\Báo cáo.pdf")
        );
    }

    #[test]
    fn test_add_or_update_reuses_arena_bytes_on_same_name() {
        let engine = IndexEngine::new();
        engine.add_or_update('C', 42, NTFS_ROOT_FRN, "chrome.log", false).unwrap();
        let initial_bytes = engine.volume_stats()[0].arena_bytes;
        for _ in 0..50 {
            engine.add_or_update('C', 42, NTFS_ROOT_FRN, "chrome.log", false).unwrap();
        }
        assert_eq!(engine.volume_stats()[0].arena_bytes, initial_bytes);
    }

    #[test]
    fn test_sorted_prefix_binary_search_tombstone_and_revive() {
        use crate::ntfs::mft::UsnJournalInfo;

        let mut arena = StringArena::new();
        let (o1, l1) = arena.push("alpha.txt").unwrap();
        let (o2, l2) = arena.push("beta.txt").unwrap();
        let (o3, l3) = arena.push("gamma.txt").unwrap();
        let scan = MftScanResult {
            journal: UsnJournalInfo {
                usn_journal_id: 1,
                next_usn: 10,
            },
            nodes: vec![
                MftNode { frn: 300, parent_frn: NTFS_ROOT_FRN, name_offset: o3, name_len: l3, flags: 0 },
                MftNode { frn: 100, parent_frn: NTFS_ROOT_FRN, name_offset: o1, name_len: l1, flags: 0 },
                MftNode { frn: 200, parent_frn: NTFS_ROOT_FRN, name_offset: o2, name_len: l2, flags: 0 },
            ],
            name_arena: arena.as_bytes().to_vec(),
        };
        let engine = IndexEngine::new();
        engine.replace_volume(VolumeIndex::from_scan_result('D', scan));
        assert_eq!(engine.total_entries(), 3);

        // Delete middle sorted entry -> tombstone keeps sorted binary-search order intact
        assert!(engine.remove_by_frn('D', 200));
        assert_eq!(engine.total_entries(), 2);
        assert!(engine.search("beta", 10).results.is_empty());
        assert_eq!(engine.search("gamma", 10).results.len(), 1);

        // Revive same FRN in-place without duplicating entries
        let idx = engine.add_or_update('D', 200, NTFS_ROOT_FRN, "beta_new.txt", false).unwrap();
        assert_eq!(engine.total_entries(), 3);
        assert_eq!(engine.resolve_path('D', idx).as_deref(), Some("D:\\beta_new.txt"));
    }
}
