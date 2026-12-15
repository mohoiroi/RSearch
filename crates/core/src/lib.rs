pub mod index;
pub mod ntfs;

pub use index::extra::{ExtraFolderIndex, MAX_EXTRA_ENTRIES};
pub use index::search::{
    file_matches_content, fold_diacritics, is_strict_refinement, parse_content_filters,
    parse_metadata_filters, CategoryExtensions, DateFilter, FilterCategory, IndexMatch,
    KindFilter, RawSearchResponse, SearchHit, SearchOptions, SearchQuery, SearchResponse,
    SimpleDate, SizeFilter, SortMode, DEFAULT_AUDIO_EXTS, DEFAULT_COMPRESSED_EXTS,
    DEFAULT_DOCUMENT_EXTS, DEFAULT_EXECUTABLE_EXTS, DEFAULT_PICTURE_EXTS, DEFAULT_SEARCH_LIMIT,
    DEFAULT_VIDEO_EXTS,
};
pub use index::store::{
    FileEntry, IndexEngine, StringArena, VolumeIndex, VolumeStats, MAX_PATH_DEPTH,
};
pub use ntfs::mft::{
    ensure_usn_journal, normalize_frn, parse_usn_buffer, scan_mft, EntryFlags, MftNode,
    MftScanResult, UsnJournalInfo, FRN_MASK, NTFS_ROOT_FRN,
};
pub use ntfs::volume::{list_ntfs_drives, NtfsError, NtfsVolume};
pub use ntfs::watcher::{
    read_usn_deltas, spawn_volume_watcher, wait_usn_deltas_overlapped, UsnDelta, WatcherHandle,
    WinEvent,
};

/// Caps the global Rayon search thread pool (e.g. 4 threads) so interactive keystrokes stay ~5 ms
/// without waking 12–16 CPU cores and causing Task Manager CPU spikes.
pub fn configure_search_threads(max_threads: usize) {
    let n = std::thread::available_parallelism()
        .map(|p| p.get().clamp(1, max_threads.max(1)))
        .unwrap_or(2);
    let _ = rayon::ThreadPoolBuilder::new().num_threads(n).build_global();
}
