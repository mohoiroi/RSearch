use std::mem;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use fastfind_core::{
    file_matches_content, fold_diacritics, is_strict_refinement, parse_content_filters,
    parse_metadata_filters, IndexEngine, IndexMatch, SearchOptions,
};
use parking_lot::{Condvar, Mutex};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::shell;

pub const MAX_VIRTUAL_RESULTS: usize = 2_500;
pub const MAX_LAZY_META_FILTER: usize = 12_000;

pub struct AsyncSearchResult {
    pub gen_id: u64,
    pub matches: Vec<IndexMatch>,
    pub total_matches: usize,
    pub elapsed_ms: f64,
}

pub struct SearchRequest {
    pub gen_id: u64,
    pub query: String,
    pub options: SearchOptions,
}

struct SearchWorkerState {
    next_req: Option<SearchRequest>,
    clear_cache: bool,
    stop: bool,
}

/// Persistent background search thread parked on a `Condvar` (0% idle CPU, ~10 µs wakeup).
/// Eliminates per-keystroke OS thread creation and caches exact results for < 0.05 ms prefix narrowing.
pub struct SearchWorker {
    shared: Arc<(Mutex<SearchWorkerState>, Condvar)>,
    handle: Option<thread::JoinHandle<()>>,
}

impl SearchWorker {
    pub fn spawn(
        engine: Arc<IndexEngine>,
        search_gen: Arc<AtomicU64>,
        pending_search: Arc<Mutex<Option<AsyncSearchResult>>>,
        hwnd_raw: usize,
        wm_search_done: u32,
    ) -> Self {
        let shared = Arc::new((
            Mutex::new(SearchWorkerState {
                next_req: None,
                clear_cache: false,
                stop: false,
            }),
            Condvar::new(),
        ));
        let shared_bg = Arc::clone(&shared);

        let handle = thread::Builder::new()
            .name("rsearch-search-worker".to_owned())
            .spawn(move || {
                // SAFETY: Lowering only this background search worker thread's priority so
                // foreground apps/video/games stay smooth while keeping 100% speed when idle.
                unsafe {
                    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                struct NarrowCache {
                    query: String,
                    options: SearchOptions,
                    epoch: u64,
                    total_matches: usize,
                    matches: Vec<IndexMatch>,
                }
                // 4-slot recent cache: instant 0.00 ms hits on Backspace/typo fix + 0.03 ms prefix narrowing.
                let mut cache: Vec<NarrowCache> = Vec::with_capacity(4);

                loop {
                    let req = {
                        let (lock, cv) = &*shared_bg;
                        let mut st = lock.lock();
                        loop {
                            if st.clear_cache {
                                st.clear_cache = false;
                                cache.clear();
                                cache.shrink_to_fit();
                            }
                            if st.stop {
                                return;
                            }
                            if let Some(r) = st.next_req.take() {
                                break r;
                            }
                            cv.wait(&mut st);
                        }
                    };

                    if search_gen.load(Ordering::SeqCst) != req.gen_id {
                        continue;
                    }

                    let start = Instant::now();
                    let content_filters = parse_content_filters(&req.query);
                    let has_content = !content_filters.is_empty();
                    let search_cap = if has_content {
                        20_000
                    } else {
                        MAX_VIRTUAL_RESULTS
                    };

                    let cur_epoch = engine.mutation_epoch();
                    let cached_resp = if !has_content {
                        // 1. Exact hit (e.g. Backspace after typo -> 0.00 ms)
                        if let Some(hit) = cache.iter().rev().find(|c| {
                            c.epoch == cur_epoch
                                && c.options == req.options
                                && c.query == req.query
                        }) {
                            Some(fastfind_core::RawSearchResponse {
                                total_matches: hit.total_matches,
                                matches: hit.matches.clone(),
                            })
                        } else {
                            // 2. Narrowest exact prefix match -> ~0.03 ms refinement
                            cache
                                .iter()
                                .filter(|c| {
                                    c.epoch == cur_epoch
                                        && c.options == req.options
                                        && c.total_matches == c.matches.len()
                                        && is_strict_refinement(&c.query, &req.query)
                                })
                                .min_by_key(|c| c.matches.len())
                                .map(|c| {
                                    engine.narrow_indices(
                                        &c.matches,
                                        &req.query,
                                        req.options,
                                        search_cap,
                                    )
                                })
                        }
                    } else {
                        None
                    };

                    let mut resp = match cached_resp {
                        Some(r) => r,
                        None => {
                            let Some(r) = engine.search_indices_cancellable(
                                &req.query,
                                req.options,
                                search_cap,
                                Some((&search_gen, req.gen_id)),
                            ) else {
                                continue;
                            };
                            r
                        }
                    };

                    // Store up to 4 recent raw results (bounded <= 2,500 handles each; cleared on hide).
                    if !has_content && resp.matches.len() <= MAX_VIRTUAL_RESULTS {
                        cache.retain(|c| !(c.query == req.query && c.options == req.options));
                        if cache.len() >= 4 {
                            cache.remove(0);
                        }
                        cache.push(NarrowCache {
                            query: req.query.clone(),
                            options: req.options,
                            epoch: cur_epoch,
                            total_matches: resp.total_matches,
                            matches: resp.matches.clone(),
                        });
                    }

                    let (size_filters, date_filters) =
                        parse_metadata_filters(&req.query, shell::local_today());
                    if !size_filters.is_empty() || !date_filters.is_empty() || has_content {
                        let scan_cap = if has_content {
                            20_000
                        } else {
                            MAX_LAZY_META_FILTER
                        };
                        if resp.matches.len() > scan_cap {
                            resp.matches.truncate(scan_cap);
                        }
                        let explicit_path = req.query.to_ascii_lowercase().contains("path:");
                        let found_count = std::sync::atomic::AtomicUsize::new(0);
                        let threads = thread::available_parallelism()
                            .map(|n| n.get().clamp(2, 4))
                            .unwrap_or(4);
                        let chunk_size = (resp.matches.len() / threads).max(32);
                        let filtered: Vec<IndexMatch> = thread::scope(|scope| {
                            let handles: Vec<_> = resp
                                .matches
                                .chunks(chunk_size)
                                .map(|chunk| {
                                    let eng = &engine;
                                    let sf = &size_filters;
                                    let df = &date_filters;
                                    let cf = &content_filters;
                                    let sgen = &search_gen;
                                    let fcnt = &found_count;
                                    let gid = req.gen_id;
                                    scope.spawn(move || {
                                        let mut local = Vec::new();
                                        for &m in chunk {
                                            if sgen.load(Ordering::Relaxed) != gid {
                                                break;
                                            }
                                            if has_content && fcnt.load(Ordering::Relaxed) >= 200 {
                                                break;
                                            }
                                            if let Some((_, is_dir, full_path)) =
                                                eng.resolve_display_row(m.drive, m.entry_idx)
                                            {
                                                if has_content && !explicit_path {
                                                    let lp = full_path.to_ascii_lowercase();
                                                    if lp.contains(":\\windows\\")
                                                        || lp.contains("\\appdata\\")
                                                        || lp.contains("\\programdata\\")
                                                        || lp.contains("\\node_modules\\")
                                                        || lp.contains("\\$recycle.bin\\")
                                                    {
                                                        continue;
                                                    }
                                                }
                                                if !sf.is_empty() || !df.is_empty() {
                                                    let Some((size, _mtime, date)) =
                                                        shell::query_size_and_mtime(
                                                            &full_path, is_dir,
                                                        )
                                                    else {
                                                        continue;
                                                    };
                                                    if !sf.iter().all(|f| f.matches(size))
                                                        || !df.iter().all(|f| f.matches(date))
                                                    {
                                                        continue;
                                                    }
                                                }
                                                if has_content
                                                    && (is_dir
                                                        || !file_matches_content(&full_path, cf))
                                                {
                                                    continue;
                                                }
                                                if has_content {
                                                    fcnt.fetch_add(1, Ordering::Relaxed);
                                                }
                                                local.push(m);
                                            }
                                        }
                                        local
                                    })
                                })
                                .collect();
                            let mut out = Vec::new();
                            for h in handles {
                                if let Ok(mut part) = h.join() {
                                    out.append(&mut part);
                                }
                            }
                            out
                        });
                        resp.matches = filtered;
                        resp.total_matches = resp.matches.len();
                    }

                    // Lazy sorting (`sort:dm`, `sort:size`, `sort:name`) on background worker thread.
                    if let Some(sort_mode) = parse_sort_mode(&req.query) {
                        match sort_mode {
                            SortMode::NameAsc => {
                                let mut keyed: Vec<(String, IndexMatch)> = resp
                                    .matches
                                    .iter()
                                    .map(|&m| {
                                        let key = engine
                                            .resolve_display_row(m.drive, m.entry_idx)
                                            .map(|(n, _, _)| n.to_lowercase())
                                            .unwrap_or_default();
                                        (key, m)
                                    })
                                    .collect();
                                keyed.sort_by(|a, b| a.0.cmp(&b.0));
                                resp.matches = keyed.into_iter().map(|(_, m)| m).collect();
                            }
                            SortMode::DateDesc | SortMode::SizeDesc => {
                                const MAX_META_SORT: usize = 500;
                                if resp.matches.len() > MAX_META_SORT {
                                    resp.matches.truncate(MAX_META_SORT);
                                }
                                let mut keyed: Vec<(u64, IndexMatch)> =
                                    Vec::with_capacity(resp.matches.len());
                                for &m in &resp.matches {
                                    if search_gen.load(Ordering::Relaxed) != req.gen_id {
                                        break;
                                    }
                                    let metric = engine
                                        .resolve_display_row(m.drive, m.entry_idx)
                                        .and_then(|(_, is_dir, full_path)| {
                                            shell::query_size_and_mtime(&full_path, is_dir)
                                        })
                                        .map(|(sz, mtime, _)| {
                                            if sort_mode == SortMode::SizeDesc {
                                                sz
                                            } else {
                                                mtime
                                            }
                                        })
                                        .unwrap_or(0);
                                    keyed.push((metric, m));
                                }
                                if search_gen.load(Ordering::SeqCst) != req.gen_id {
                                    continue;
                                }
                                keyed.sort_by(|a, b| b.0.cmp(&a.0));
                                resp.matches = keyed.into_iter().map(|(_, m)| m).collect();
                            }
                        }
                    }

                    if search_gen.load(Ordering::SeqCst) != req.gen_id {
                        continue;
                    }

                    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                    *pending_search.lock() = Some(AsyncSearchResult {
                        gen_id: req.gen_id,
                        matches: resp.matches,
                        total_matches: resp.total_matches,
                        elapsed_ms,
                    });
                    // SAFETY: Posting `wm_search_done` to main HWND is thread-safe.
                    unsafe {
                        PostMessageW(hwnd_raw as HWND, wm_search_done, 0, 0);
                    }
                }
            })
            .ok();

        Self { shared, handle }
    }

    pub fn submit(&self, req: SearchRequest) {
        let (lock, cv) = &*self.shared;
        lock.lock().next_req = Some(req);
        cv.notify_one();
    }

    pub fn clear_cache(&self) {
        let (lock, cv) = &*self.shared;
        lock.lock().clear_cache = true;
        cv.notify_one();
    }

    pub fn stop(&mut self) {
        {
            let (lock, cv) = &*self.shared;
            let mut st = lock.lock();
            st.stop = true;
            st.next_req = None;
            cv.notify_one();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    DateDesc,
    SizeDesc,
    NameAsc,
}

/// Parses optional `sort:dm` / `sort:size` / `sort:name` directive from a query string.
pub fn parse_sort_mode(query: &str) -> Option<SortMode> {
    for tok in query.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        if let Some(arg) = lower.strip_prefix("sort:") {
            match arg {
                "dm" | "date" | "newest" | "moi" => return Some(SortMode::DateDesc),
                "size" | "largest" | "nang" => return Some(SortMode::SizeDesc),
                "name" | "az" | "ten" => return Some(SortMode::NameAsc),
                _ => {}
            }
        }
    }
    None
}

pub fn extract_highlight_terms(query: &str, use_regex: bool) -> Vec<String> {
    if use_regex {
        return Vec::new();
    }
    let mut raw_tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in query.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    raw_tokens.push(mem::take(&mut cur));
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        raw_tokens.push(cur);
    }
    const SKIP: &[&str] = &[
        "ext:", "folder:", "file:", "audio:", "video:", "pic:", "doc:", "zip:", "exe:", "len:",
        "regex:", "path:", "case:", "ww:", "diacritics:", "size:", "dm:", "datemodified:",
        "content:", "sort:", "g:", "gg:", "yt:", "wiki:", "ddg:",
    ];
    let mut terms = Vec::new();
    for tok in raw_tokens {
        let t = tok.trim();
        if t.is_empty() || t == "|" || t.starts_with('!') {
            continue;
        }
        let lower = t.to_ascii_lowercase();
        if SKIP.iter().any(|p| lower.starts_with(p)) {
            continue;
        }
        for part in t.split(['*', '?']) {
            let clean = part.trim();
            if !clean.is_empty() && !terms.iter().any(|e: &String| e == clean) {
                terms.push(clean.to_owned());
            }
        }
    }
    terms
}

/// Extracts the first positive `content:<term>` value from a search query for preview jump & highlight.
pub fn extract_content_term(query: &str) -> Option<String> {
    let mut in_quotes = false;
    let mut cur = String::new();
    let mut tokens = Vec::new();
    for ch in query.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    tokens.push(mem::take(&mut cur));
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    for tok in tokens {
        let t = tok.trim();
        if t.starts_with('!') {
            continue;
        }
        if t.len() > 8 && t[..8].eq_ignore_ascii_case("content:") {
            let val = t[8..].trim().trim_matches('"');
            if !val.is_empty() {
                return Some(val.to_owned());
            }
        }
    }
    None
}

pub fn find_highlight_ranges(
    name: &str,
    terms: &[String],
    match_case: bool,
    match_diacritics: bool,
) -> Vec<(usize, usize)> {
    if name.is_empty() || terms.is_empty() {
        return Vec::new();
    }
    let mut folded_chars: Vec<char> = Vec::with_capacity(name.len());
    let mut byte_spans: Vec<(usize, usize)> = Vec::with_capacity(name.len());
    for (byte_idx, ch) in name.char_indices() {
        if !match_diacritics && ('\u{0300}'..='\u{036F}').contains(&ch) {
            if let Some(last) = byte_spans.last_mut() {
                last.1 = byte_idx + ch.len_utf8();
            }
            continue;
        }
        let end_byte = byte_idx + ch.len_utf8();
        let norm_str = if match_diacritics {
            if match_case {
                ch.to_string()
            } else {
                ch.to_lowercase().to_string()
            }
        } else {
            let f = fold_diacritics(&ch.to_string());
            if match_case {
                f
            } else {
                f.to_lowercase()
            }
        };
        for nc in norm_str.chars() {
            folded_chars.push(nc);
            byte_spans.push((byte_idx, end_byte));
        }
    }
    let mut raw: Vec<(usize, usize)> = Vec::new();
    for term in terms {
        let norm_term = if match_diacritics {
            if match_case {
                term.clone()
            } else {
                term.to_lowercase()
            }
        } else {
            let f = fold_diacritics(term);
            if match_case {
                f
            } else {
                f.to_lowercase()
            }
        };
        let needle: Vec<char> = norm_term.chars().collect();
        if needle.is_empty() || needle.len() > folded_chars.len() {
            continue;
        }
        let mut i = 0;
        while i + needle.len() <= folded_chars.len() {
            if folded_chars[i..i + needle.len()] == needle[..] {
                raw.push((byte_spans[i].0, byte_spans[i + needle.len() - 1].1));
                i += needle.len();
            } else {
                i += 1;
            }
        }
    }
    if raw.is_empty() {
        return raw;
    }
    raw.sort_unstable_by_key(|&(s, e)| (s, e));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(raw.len());
    for (s, e) in raw {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }
    merged
}
