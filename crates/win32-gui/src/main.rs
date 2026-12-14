#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod dialogs;
mod drag;
mod i18n;
mod icons;
mod launcher;
mod layout;
mod menu;
mod preview;
mod service;
mod settings;
mod shell;
mod theme;
mod updater;

use std::borrow::Cow;
use std::env;
use std::ffi::c_void;
use std::mem;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use fastfind_core::{
    file_matches_content, fold_diacritics, is_strict_refinement, list_ntfs_drives,
    parse_content_filters, parse_metadata_filters, scan_mft, spawn_volume_watcher, FilterCategory,
    IndexEngine, IndexMatch, NtfsError, NtfsVolume, SearchOptions, VolumeIndex, WatcherHandle,
};
use parking_lot::{Condvar, Mutex, RwLock};
use rustc_hash::FxHashMap;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT,
    SIZE, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC,
    DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW, GetTextExtentPoint32W,
    IntersectClipRect, InvalidateRect, MonitorFromPoint, RestoreDC, RoundRect, SaveDC,
    SelectObject, SetBkColor, SetBkMode, SetTextColor, UpdateWindow, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Controls::{EM_SETCUEBANNER, WM_MOUSELEAVE};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent,
    UnregisterHotKey, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE,
    VK_F2, VK_F3, VK_F5, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, FindWindowW, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible,
    KillTimer, LoadCursorW, LoadIconW, LoadImageW, MoveWindow, PeekMessageW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SendMessageW, SetCursor, SetForegroundWindow,
    SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, TranslateMessage, CS_DBLCLKS, CS_DROPSHADOW, CS_HREDRAW, CS_VREDRAW,
    EN_CHANGE, ES_AUTOHSCROLL, GWLP_USERDATA, GWLP_WNDPROC, HMENU, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HWND_TOPMOST, IDC_ARROW, IDC_HAND,
    IDC_SIZEWE, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, LWA_ALPHA, MINMAXINFO, MSG,
    MSGFLT_ALLOW, PM_REMOVE, SM_CXICON, SM_CXSCREEN, SM_CXSMICON, SM_CYICON, SM_CYSCREEN,
    SM_CYSMICON, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOW, WA_INACTIVE, WM_ACTIVATE, WM_APP,
    WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_COPYDATA, WM_CTLCOLOREDIT, WM_DESTROY,
    WM_DEVICECHANGE, WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE,
    WM_GETMINMAXINFO, WM_HOTKEY, WM_IME_CHAR, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION,
    WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_PAINT, WM_PASTE,
    WM_QUIT, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFONT, WM_SETTINGCHANGE, WM_SIZE, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
    WM_UNICHAR, WNDCLASSEXW, WNDPROC, WS_CHILD, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP, WS_TABSTOP, WS_VISIBLE,
};

use crate::dialogs::{show_options_dialog, show_rename_dialog};
use crate::i18n::{is_en, set_lang, tr, Lang};
use crate::icons::SystemIconCache;
use crate::launcher::{
    search_launcher, search_slash_commands, AppCatalog, FrecencyStore, LauncherAction,
    LauncherItem, FRECENCY_KIND_APP, FRECENCY_KIND_FILE, FRECENCY_KIND_SETTING,
};
use crate::layout::{compute_flow_layout, scale_px, BoxRect, LayoutFlags, UiLayout};
use crate::menu::{show_fluent_menu, FluentMenuItem};
use crate::preview::{draw_preview_pane, PreviewData};
use crate::settings::{
    apply_explorer_context_menu, apply_start_with_windows, AppSettings, ONE_CLICK_APP,
    ONE_CLICK_FILE, ONE_CLICK_FOLDER, ONE_CLICK_SETTING, ONE_CLICK_WEB_CALC,
};
use crate::theme::{
    apply_dwm_flow_chrome, draw_divider, draw_drive_selector, draw_match_badge, draw_status_bar,
    draw_underline_tab, enable_app_dark_mode, enable_per_monitor_dpi, resolve_is_light,
    to_win_rect, ThemeResources,
};

const WM_APP_TRAY: u32 = WM_APP + 1;
const WM_APP_SCAN_DONE: u32 = WM_APP + 2;
const WM_APP_RESCAN: u32 = WM_APP + 3;
const WM_APP_SEARCH_DONE: u32 = WM_APP + 4;
const WM_APP_PREVIEW_DONE: u32 = WM_APP + 5;
const WM_APP_SHOW_SELF: u32 = WM_APP + 6;
const WM_APP_UPDATE_FOUND: u32 = WM_APP + 7;
const COPYDATA_FOLDER_SCOPE: usize = 1;
const EM_SETSEL: u32 = 0x00B1;

const DBT_DEVICEARRIVAL: WPARAM = 0x8000;
const DBT_DEVICEREMOVECOMPLETE: WPARAM = 0x8004;
const DBT_DEVTYP_VOLUME: u32 = 0x0000_0002;

#[repr(C)]
struct DevBroadcastHdr {
    dbch_size: u32,
    dbch_devicetype: u32,
    dbch_reserved: u32,
}

const HOTKEY_ALT_SPACE_ID: i32 = 1;
const TRAY_UID: u32 = 1;
const TIMER_SEARCH_DEBOUNCE: usize = 101;
const TIMER_IDLE_TRIM: usize = 102;
const TIMER_LOAD_BAR: usize = 103;
const SEARCH_DEBOUNCE_MS: u32 = 18;
const SEARCH_DEBOUNCE_BROAD_MS: u32 = 45;
const IDC_SEARCH_EDIT: isize = 1001;

const IDM_FILE_OPEN: usize = 3001;
const IDM_FILE_OPEN_WITH: usize = 3002;
const IDM_FILE_REVEAL: usize = 3003;
const IDM_FILE_EXPORT: usize = 3004;
const IDM_FILE_RESCAN: usize = 3005;
const IDM_FILE_HIDE: usize = 3006;
const IDM_FILE_QUIT: usize = 3007;
const IDM_FILE_QUICKLOOK: usize = 3008;
const IDM_PIN_TOGGLE: usize = 3009;
const IDM_PIN_MOVE_UP: usize = 3010;
const IDM_PIN_MOVE_DOWN: usize = 3011;
const IDM_RECENT_REMOVE: usize = 3012;

const IDM_EDIT_CUT_FILE: usize = 3101;
const IDM_EDIT_COPY_FILE: usize = 3102;
const IDM_EDIT_COPY_PATH: usize = 3103;
const IDM_EDIT_COPY_NAME: usize = 3104;
const IDM_EDIT_RENAME: usize = 3105;
const IDM_EDIT_DELETE_RECYCLE: usize = 3106;
const IDM_EDIT_DELETE_PERM: usize = 3107;
const IDM_EDIT_PROPERTIES: usize = 3108;

const IDM_VIEW_FILTERS: usize = 3201;
const IDM_VIEW_PREVIEW: usize = 3202;
const IDM_VIEW_STATUS: usize = 3203;
const IDM_SEARCH_DRIVE_ALL: usize = 3340;
const IDM_SEARCH_DRIVE_BASE: usize = 3341;
const IDM_SEARCH_BOOKMARK_ADD: usize = 3355;
const IDM_SEARCH_BOOKMARK_BASE: usize = 3390;
const IDM_TOOLS_OPTIONS: usize = 3405;

const MAX_VIRTUAL_RESULTS: usize = 2_500;
const MAX_LAZY_META_FILTER: usize = 12_000;

const CATEGORIES: [(&str, &str, FilterCategory); 8] = [
    ("Tất cả", "All", FilterCategory::All),
    ("Thư mục", "Folders", FilterCategory::Folder),
    ("Tài liệu", "Docs", FilterCategory::Document),
    ("Hình ảnh", "Images", FilterCategory::Picture),
    ("Video", "Videos", FilterCategory::Video),
    ("Âm thanh", "Audio", FilterCategory::Audio),
    ("File nén", "Archives", FilterCategory::Compressed),
    ("Ứng dụng", "Apps", FilterCategory::Executable),
];

#[inline]
fn category_label(idx: usize) -> &'static str {
    let (vi, en, _) = CATEGORIES[idx];
    tr(vi, en)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoverTarget {
    None,
    SearchIcon,
    Clear,
    Drive,
    Settings,
    Category(usize),
    Row(usize),
    Scrollbar,
    PreviewSplitter,
}

struct AsyncSearchResult {
    gen_id: u64,
    matches: Vec<IndexMatch>,
    total_matches: usize,
    elapsed_ms: f64,
}

struct SearchRequest {
    gen_id: u64,
    query: String,
    options: SearchOptions,
    excludes: Vec<String>,
}

struct SearchWorkerState {
    next_req: Option<SearchRequest>,
    clear_cache: bool,
    stop: bool,
}

/// Persistent background search thread parked on a `Condvar` (0% idle CPU, ~10 µs wakeup).
/// Eliminates per-keystroke OS thread creation and caches exact results for < 0.05 ms prefix narrowing.
struct SearchWorker {
    shared: Arc<(Mutex<SearchWorkerState>, Condvar)>,
    handle: Option<thread::JoinHandle<()>>,
}

impl SearchWorker {
    fn spawn(
        engine: Arc<IndexEngine>,
        search_gen: Arc<AtomicU64>,
        pending_search: Arc<Mutex<Option<AsyncSearchResult>>>,
        hwnd_raw: usize,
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

                    // Store up to 4 recent raw results (bounded ≤ 2,500 handles each; cleared on hide).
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

                    if !req.excludes.is_empty() {
                        resp.matches.retain(|m| {
                            engine.resolve_path(m.drive, m.entry_idx).is_some_and(|p| {
                                let lower = p.to_lowercase();
                                !req.excludes.iter().any(|ex| lower.contains(ex))
                            })
                        });
                        resp.total_matches = resp.matches.len();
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
                                // Cap disk-metadata sort to top 500 matches for instant responsiveness.
                                const MAX_META_SORT: usize = 500;
                                if resp.matches.len() > MAX_META_SORT {
                                    resp.matches.truncate(MAX_META_SORT);
                                }
                                let mut keyed: Vec<(u64, IndexMatch)> = Vec::with_capacity(resp.matches.len());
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
                                            if sort_mode == SortMode::SizeDesc { sz } else { mtime }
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
                    // SAFETY: Posting `WM_APP_SEARCH_DONE` to main HWND is thread-safe.
                    unsafe {
                        PostMessageW(hwnd_raw as HWND, WM_APP_SEARCH_DONE, 0, 0);
                    }
                }
            })
            .ok();

        Self { shared, handle }
    }

    fn submit(&self, req: SearchRequest) {
        let (lock, cv) = &*self.shared;
        lock.lock().next_req = Some(req);
        cv.notify_one();
    }

    fn clear_cache(&self) {
        let (lock, cv) = &*self.shared;
        lock.lock().clear_cache = true;
        cv.notify_one();
    }

    fn stop(&mut self) {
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

struct AsyncPreviewResult {
    gen_id: u64,
    data: PreviewData,
}

struct ScanSummary {
    drives: Vec<String>,
    error_message: Option<String>,
}

struct AppState {
    hinstance: HINSTANCE,
    hwnd_main: HWND,
    hwnd_edit: HWND,
    orig_edit_proc: WNDPROC,
    dpi: u32,
    layout: UiLayout,
    theme: ThemeResources,
    icons: SystemIconCache,
    settings: AppSettings,
    tray_visible: bool,
    modal_open: bool,
    pinned_drawer_open: bool,
    browsing_results: bool,
    quicklook_session: bool,
    suppress_hide_until: Option<Instant>,
    engine: Arc<IndexEngine>,
    app_catalog: Arc<RwLock<AppCatalog>>,
    frecency: FrecencyStore,
    watchers: Arc<Mutex<Vec<WatcherHandle>>>,
    pipe_watcher: Arc<Mutex<Option<service::PipeWatcherHandle>>>,
    gui_visible: Arc<AtomicBool>,
    service_install_prompted: Arc<AtomicBool>,
    is_scanning: Arc<AtomicBool>,
    scan_summary: Arc<Mutex<ScanSummary>>,
    search_gen: Arc<AtomicU64>,
    pending_search: Arc<Mutex<Option<AsyncSearchResult>>>,
    search_worker: SearchWorker,
    preview_gen: Arc<AtomicU64>,
    pending_preview: Arc<Mutex<Option<AsyncPreviewResult>>>,
    pending_update: Arc<Mutex<Option<updater::UpdateInfo>>>,
    available_update: Option<updater::UpdateInfo>,
    options: SearchOptions,
    has_query_text: bool,
    hover: HoverTarget,
    tracking_mouse: bool,
    launcher_items: Vec<LauncherItem>,
    matches: Vec<IndexMatch>,
    total_matches: usize,
    selected_idx: usize,
    selected_rows: Vec<usize>,
    selection_anchor: Option<usize>,
    scroll_offset: usize,
    scrollbar_dragging: bool,
    preview_resizing: bool,
    user_resizing: bool,
    drag_start: Option<(usize, i32, i32)>,
    collapse_multi_on_up: Option<usize>,
    last_elapsed_ms: Option<f64>,
    search_loading: bool,
    load_bar_phase: f32,
    load_bar_done_at: Option<Instant>,
    // Unified 120Hz delta-time Fluent UI animations (auto-stopped immediately on settle -> 0% idle CPU).
    ui_anim_active: bool,
    last_anim_tick: Option<Instant>,
    fade_in_start: Option<Instant>,
    fade_in_origin: (i32, i32),
    last_anim_alpha: u8,
    last_anim_slide: i32,
    anim_win_h: f32,
    last_anim_h: i32,
    anim_scroll: f32,
    wheel_accum: i32,
    anim_sel_y: Option<f32>,
    anim_tab_bar: Option<(f32, f32)>,
    selected_preview: Option<String>,
    preview_data: Option<PreviewData>,
    toast_message: Option<String>,
    highlight_terms: Vec<String>,
    content_term: Option<String>,
    meta_cache: FxHashMap<(char, u32), String>,
    history_cursor: Option<usize>,
    suppress_history_reset: bool,
    tab_complete: Option<(Vec<String>, usize)>,
    suppress_tab_reset: bool,
    exiting: bool,
    back_dc: *mut c_void,
    back_bmp: *mut c_void,
    back_old_bmp: *mut c_void,
    back_w: i32,
    back_h: i32,
}

impl Drop for AppState {
    fn drop(&mut self) {
        self.release_back_buffer();
    }
}

impl AppState {
    fn release_back_buffer(&mut self) {
        if !self.back_dc.is_null() {
            // SAFETY: Restoring original bitmap before deleting owned back-buffer bitmap and memory DC.
            unsafe {
                if !self.back_old_bmp.is_null() {
                    SelectObject(self.back_dc, self.back_old_bmp);
                }
                if !self.back_bmp.is_null() {
                    DeleteObject(self.back_bmp);
                }
                DeleteDC(self.back_dc);
            }
            self.back_dc = ptr::null_mut();
            self.back_bmp = ptr::null_mut();
            self.back_old_bmp = ptr::null_mut();
            self.back_w = 0;
            self.back_h = 0;
        }
    }

    fn ensure_back_buffer(&mut self, hdc: *mut c_void, w: i32, h: i32) -> *mut c_void {
        // Reuse existing surface when it already covers `(w, h)` so toggling compact ↔ expanded
        // (e.g. clicking the magnifying glass repeatedly) incurs 0 GDI bitmap/DC allocations.
        // The full buffer is still released on `hide_to_tray()` to keep background RAM minimal.
        if !self.back_dc.is_null() && self.back_w >= w && self.back_h >= h {
            return self.back_dc;
        }
        self.release_back_buffer();
        // SAFETY: Creating cached double-buffer DC/bitmap sized to client rect; released on hide/resize/drop.
        unsafe {
            let mem_dc = CreateCompatibleDC(hdc);
            if mem_dc.is_null() {
                return ptr::null_mut();
            }
            let bmp = CreateCompatibleBitmap(hdc, w, h);
            if bmp.is_null() {
                DeleteDC(mem_dc);
                return ptr::null_mut();
            }
            let old_bmp = SelectObject(mem_dc, bmp);
            self.back_dc = mem_dc;
            self.back_bmp = bmp;
            self.back_old_bmp = old_bmp;
            self.back_w = w;
            self.back_h = h;
            mem_dc
        }
    }

    fn total_rows(&self) -> usize {
        self.launcher_items.len() + self.matches.len()
    }

    fn is_row_selected(&self, row: usize) -> bool {
        if self.selected_rows.is_empty() {
            row == self.selected_idx
        } else {
            self.selected_rows.binary_search(&row).is_ok()
        }
    }

    fn clear_multi_select(&mut self) {
        self.selected_rows.clear();
    }

    fn toggle_multi_select(&mut self, row: usize) {
        let total = self.total_rows();
        if row >= total {
            return;
        }
        if self.selected_rows.is_empty() {
            if self.selected_idx >= total || row == self.selected_idx {
                self.selected_idx = row;
                self.selection_anchor = Some(row);
                self.browsing_results = true;
                self.invalidate();
                return;
            }
            let (a, b) = if self.selected_idx < row {
                (self.selected_idx, row)
            } else {
                (row, self.selected_idx)
            };
            self.selected_rows.push(a);
            self.selected_rows.push(b);
            self.selected_idx = row;
            self.selection_anchor = Some(row);
            self.browsing_results = true;
            self.refresh_selection_details(row);
            self.invalidate();
            return;
        }

        match self.selected_rows.binary_search(&row) {
            Ok(pos) => {
                self.selected_rows.remove(pos);
                if self.selected_rows.len() == 1 {
                    let rem = self.selected_rows.remove(0);
                    self.selected_idx = rem;
                    self.selection_anchor = Some(rem);
                    self.anim_sel_y = self.target_selection_y();
                    self.refresh_selection_details(rem);
                } else if let Some(&last) = self.selected_rows.last() {
                    self.selected_idx = last;
                    self.refresh_selection_details(last);
                }
            }
            Err(pos) => {
                self.selected_rows.insert(pos, row);
                self.selected_idx = row;
                self.selection_anchor = Some(row);
                self.refresh_selection_details(row);
            }
        }
        self.browsing_results = true;
        self.invalidate();
    }

    fn range_multi_select(&mut self, row: usize) {
        let total = self.total_rows();
        if row >= total {
            return;
        }
        let anchor = self.selection_anchor.unwrap_or(self.selected_idx).min(total - 1);
        let (lo, hi) = if anchor <= row { (anchor, row) } else { (row, anchor) };
        if lo == hi {
            self.selected_rows.clear();
        } else {
            self.selected_rows = (lo..=hi).collect();
        }
        self.selected_idx = row;
        self.browsing_results = true;
        self.refresh_selection_details(row);
        self.invalidate();
    }

    fn select_all_file_rows(&mut self) {
        let start = self.launcher_items.len();
        let total = self.total_rows();
        if start >= total {
            return;
        }
        let end = (start + 500).min(total);
        self.selected_rows = (start..end).collect();
        self.selected_idx = start;
        self.selection_anchor = Some(start);
        self.browsing_results = true;
        self.set_toast(format!("Đã chọn {} tệp", self.selected_rows.len()));
    }

    fn collect_selected_file_rows(&self, fallback_row: usize) -> Vec<(usize, String, String)> {
        let mut out = Vec::new();
        if self.selected_rows.len() > 1 {
            for &r in &self.selected_rows {
                if let Some((name, _, path)) = self.resolve_file_row(r) {
                    out.push((r, name, path));
                }
            }
        }
        if out.is_empty() {
            if let Some((name, _, path)) = self.resolve_file_row(fallback_row) {
                out.push((fallback_row, name, path));
            }
        }
        out
    }

    fn is_expanded(&self) -> bool {
        self.has_query_text
            || self.options.category != FilterCategory::All
            || !self.launcher_items.is_empty()
            || !self.matches.is_empty()
    }

    fn max_rows(&self) -> usize {
        self.settings.max_visible_rows.clamp(4, 20)
    }

    fn should_single_click_open(&self, row: usize) -> bool {
        if !self.settings.single_click_open {
            return false;
        }
        let mask = self.settings.single_click_mask;
        let is_app_name = |name: &str| {
            name.rsplit_once('.').is_some_and(|(_, ext)| {
                ext.eq_ignore_ascii_case("exe")
                    || ext.eq_ignore_ascii_case("lnk")
                    || ext.eq_ignore_ascii_case("msi")
                    || ext.eq_ignore_ascii_case("bat")
                    || ext.eq_ignore_ascii_case("cmd")
            })
        };
        if row < self.launcher_items.len() {
            let item = &self.launcher_items[row];
            match &item.action {
                LauncherAction::OpenApp(_) => (mask & ONE_CLICK_APP) != 0,
                LauncherAction::OpenSetting(_) => (mask & ONE_CLICK_SETTING) != 0,
                LauncherAction::OpenUrl(_) | LauncherAction::CopyCalc(_) => {
                    (mask & ONE_CLICK_WEB_CALC) != 0
                }
                LauncherAction::OpenFile(p) => {
                    if std::path::Path::new(p).is_dir() {
                        (mask & ONE_CLICK_FOLDER) != 0
                    } else if is_app_name(&item.title) {
                        (mask & ONE_CLICK_APP) != 0
                    } else {
                        (mask & ONE_CLICK_FILE) != 0
                    }
                }
                LauncherAction::FillQuery(_)
                | LauncherAction::OpenOptions
                | LauncherAction::RunSystem(_) => true,
            }
        } else {
            let Some((name, is_dir, _)) = self.resolve_file_row(row) else {
                return false;
            };
            if is_dir {
                (mask & ONE_CLICK_FOLDER) != 0
            } else if is_app_name(&name) {
                (mask & ONE_CLICK_APP) != 0
            } else {
                (mask & ONE_CLICK_FILE) != 0
            }
        }
    }

    fn layout_flags(&self) -> LayoutFlags {
        let cap = self.max_rows();
        LayoutFlags {
            show_filters: self.settings.show_filters,
            show_preview: self.settings.show_preview,
            show_status_bar: self.settings.show_status_bar,
            show_settings_btn: self.settings.show_settings_btn,
            expanded: self.is_expanded(),
            visible_rows: self.total_rows().min(cap),
            max_rows: cap,
            icon_size: self.settings.icon_size,
            search_width: self.settings.search_width,
            preview_width: self.settings.preview_width,
        }
    }

    fn start_ui_anim(&mut self) {
        if !self.ui_anim_active {
            self.ui_anim_active = true;
            self.last_anim_tick = Some(Instant::now());
        }
    }

    fn stop_ui_anim(&mut self) {
        self.ui_anim_active = false;
        self.last_anim_tick = None;
    }

    fn target_window_alpha(&self) -> u8 {
        if self.settings.acrylic_backdrop {
            self.settings.window_opacity.clamp(178, 255)
        } else {
            255
        }
    }

    fn target_selection_y(&self) -> Option<f32> {
        let total = self.total_rows();
        if total == 0 || self.layout.results_area.h <= 0 {
            return None;
        }
        let rel = self.selected_idx as f32 - self.anim_scroll;
        let pad_y = scale_px(6, self.dpi) as f32;
        let ry = self.layout.results_area.y as f32 + pad_y + rel * self.layout.row_height as f32;
        Some(ry + 2.0)
    }

    fn target_tab_bar(&self) -> Option<(f32, f32)> {
        if self.layout.filter_band.h <= 0 {
            return None;
        }
        let idx = CATEGORIES
            .iter()
            .position(|&(_, _, c)| c == self.options.category)?;
        let rc = self.layout.cat_tabs[idx];
        let inset = scale_px(6, self.dpi);
        Some(((rc.x + inset) as f32, (rc.w - inset * 2).max(12) as f32))
    }

    fn tick_ui_anim(&mut self) {
        let now = Instant::now();
        let dt = self
            .last_anim_tick
            .map(|prev| now.duration_since(prev).as_secs_f32().clamp(0.001, 0.05))
            .unwrap_or(0.016);
        self.last_anim_tick = Some(now);
        let smooth_k = |speed: f32| 1.0 - (-speed * dt).exp();

        let mut running = false;
        let mut need_repaint = false;

        // 1. Silky 135ms ease-out quart slide-down (8px) + fade-in on show (pure DWM compositor).
        if let Some(t0) = self.fade_in_start {
            let t = (t0.elapsed().as_secs_f32() / 0.135).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - t).powi(4);
            let alpha = ((self.target_window_alpha() as f32) * (0.18 + 0.82 * eased)).round() as u8;
            let slide_offset = ((1.0 - eased) * scale_px(8, self.dpi) as f32).round() as i32;
            let (tx, ty) = self.fade_in_origin;
            // SAFETY: Updating layered alpha & micro-slide Y only when integer values change.
            unsafe {
                if alpha != self.last_anim_alpha {
                    self.last_anim_alpha = alpha;
                    SetLayeredWindowAttributes(self.hwnd_main, 0, alpha, LWA_ALPHA);
                }
                if slide_offset != self.last_anim_slide {
                    self.last_anim_slide = slide_offset;
                    SetWindowPos(
                        self.hwnd_main,
                        ptr::null_mut(),
                        tx,
                        ty - slide_offset,
                        0,
                        0,
                        0x0001 | SWP_NOZORDER | SWP_NOACTIVATE, // SWP_NOSIZE
                    );
                }
            }
            if t < 1.0 {
                running = true;
            } else {
                self.fade_in_start = None;
            }
        }

        // 2. Smooth compact <-> expanded window height glide (frame-rate independent spring).
        let target_h = self.layout.total_h as f32;
        if !self.user_resizing && (target_h - self.anim_win_h).abs() > 0.01 {
            let k = smooth_k(28.0);
            if (target_h - self.anim_win_h).abs() > 0.6 {
                self.anim_win_h += (target_h - self.anim_win_h) * k;
                running = true;
            } else {
                self.anim_win_h = target_h;
            }
            let next_h = self.anim_win_h.round() as i32;
            if next_h != self.last_anim_h {
                self.last_anim_h = next_h;
                // SAFETY: Smoothly resizing window height only when integer height changed.
                unsafe {
                    SetWindowPos(
                        self.hwnd_main,
                        ptr::null_mut(),
                        0,
                        0,
                        self.layout.total_w,
                        next_h,
                        0x0002 | SWP_NOZORDER | SWP_NOACTIVATE, // SWP_NOMOVE
                    );
                }
                need_repaint = true;
            }
        }

        // 3. Pixel-smooth list scrolling (continuous row units -> sub-pixel vertical offset).
        let target_sc = self.scroll_offset as f32;
        if (target_sc - self.anim_scroll).abs() > 0.0005 {
            let k = smooth_k(16.0);
            if (target_sc - self.anim_scroll).abs() > 0.004 {
                self.anim_scroll += (target_sc - self.anim_scroll) * k;
                running = true;
            } else {
                self.anim_scroll = target_sc;
            }
            need_repaint = true;
        }

        // 4. Sliding full selection card + 3px Fluent left accent indicator.
        if let Some(ty) = self.target_selection_y() {
            let k = smooth_k(22.0);
            match self.anim_sel_y {
                Some(ref mut cur) => {
                    if (ty - *cur).abs() > 0.15 {
                        *cur += (ty - *cur) * k;
                        running = true;
                        need_repaint = true;
                    } else if (ty - *cur).abs() > 0.01 {
                        *cur = ty;
                        need_repaint = true;
                    }
                }
                None => self.anim_sel_y = Some(ty),
            }
        } else {
            self.anim_sel_y = None;
        }

        // 5. Sliding category tab underline indicator.
        if let Some((tx, tw)) = self.target_tab_bar() {
            let k = smooth_k(20.0);
            match self.anim_tab_bar {
                Some((ref mut cx, ref mut cw)) => {
                    if (tx - *cx).abs() > 0.15 || (tw - *cw).abs() > 0.15 {
                        *cx += (tx - *cx) * k;
                        *cw += (tw - *cw) * k;
                        running = true;
                        need_repaint = true;
                    } else if (tx - *cx).abs() > 0.01 || (tw - *cw).abs() > 0.01 {
                        *cx = tx;
                        *cw = tw;
                        need_repaint = true;
                    }
                }
                None => self.anim_tab_bar = Some((tx, tw)),
            }
        } else {
            self.anim_tab_bar = None;
        }

        if need_repaint {
            self.invalidate();
            // SAFETY: Commit animation frame immediately on timer tick to prevent WM_PAINT starvation.
            unsafe {
                UpdateWindow(self.hwnd_main);
            }
        }
        if !running {
            self.stop_ui_anim();
        }
    }

    fn relayout_window(&mut self, recenter: bool) {
        let prev_edit = self.layout.search_edit;
        let prev_w = self.layout.total_w;
        let prev_h = self.layout.total_h;
        let next = compute_flow_layout(self.dpi, self.layout_flags());
        let width_changed = next.total_w != prev_w;
        let height_changed = next.total_h != prev_h;
        self.layout = next;

        // SAFETY: Positioning floating Flow Launcher palette and child `EDIT` box.
        unsafe {
            if recenter {
                self.anim_win_h = next.total_h as f32;
                self.last_anim_h = next.total_h;
                let (work_l, work_t, work_w, work_h) = active_cursor_monitor_work_area();
                let x = (work_l + (work_w - next.total_w) / 2).max(work_l + 16);
                let y = (work_t + ((work_h as f64) * 0.18) as i32).max(work_t + 32);
                self.fade_in_origin = (x, y);
                SetWindowPos(
                    self.hwnd_main,
                    HWND_TOPMOST,
                    x,
                    y,
                    next.total_w,
                    next.total_h,
                    SWP_NOACTIVATE,
                );
            } else if width_changed || (height_changed && (self.user_resizing || IsWindowVisible(self.hwnd_main) == 0)) {
                self.anim_win_h = next.total_h as f32;
                self.last_anim_h = next.total_h;
                SetWindowPos(
                    self.hwnd_main,
                    ptr::null_mut(),
                    0,
                    0,
                    next.total_w,
                    next.total_h,
                    0x0002 | SWP_NOZORDER | SWP_NOACTIVATE, // SWP_NOMOVE
                );
            } else if height_changed {
                if self.anim_win_h <= 0.0 {
                    self.anim_win_h = prev_h as f32;
                    self.last_anim_h = prev_h;
                }
                self.start_ui_anim();
            }
            let e = self.layout.search_edit;
            if recenter || e != prev_edit {
                MoveWindow(self.hwnd_edit, e.x, e.y, e.w, e.h, 1);
            }
            InvalidateRect(self.hwnd_main, ptr::null(), 0);
        }
    }

    fn invalidate(&self) {
        // SAFETY: `self.hwnd_main` is valid; double-buffered `WM_PAINT` redraws cleanly.
        unsafe {
            InvalidateRect(self.hwnd_main, ptr::null(), 0);
        }
    }

    fn load_bar_strip_rect(&self) -> RECT {
        let bar_h = scale_px(2, self.dpi).max(2);
        let y = self.layout.search_band.bottom() - bar_h;
        RECT {
            left: 0,
            top: y,
            right: self.layout.total_w.max(1),
            bottom: y + bar_h,
        }
    }

    fn invalidate_load_bar(&self) {
        let rc = self.load_bar_strip_rect();
        // SAFETY: Invalidating only the 2px progress bar strip avoids full-window 60fps repaints.
        unsafe {
            InvalidateRect(self.hwnd_main, &rc, 0);
        }
    }

    fn get_query_text(&self) -> String {
        // SAFETY: `self.hwnd_edit` is a valid edit control.
        let len = unsafe { GetWindowTextLengthW(self.hwnd_edit) };
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        // SAFETY: `buf` has capacity `len + 1`.
        let copied = unsafe { GetWindowTextW(self.hwnd_edit, buf.as_mut_ptr(), buf.len() as i32) };
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied as usize])
    }

    fn set_query_text(&mut self, text: &str) {
        self.suppress_history_reset = true;
        let wide = shell::to_wide_null(text);
        let end = wide.len().saturating_sub(1);
        // SAFETY: `self.hwnd_edit` is valid and `wide` is null-terminated.
        unsafe {
            SetWindowTextW(self.hwnd_edit, wide.as_ptr());
            SetFocus(self.hwnd_edit);
            SendMessageW(self.hwnd_edit, EM_SETSEL, end, end as LPARAM);
        }
        self.suppress_history_reset = false;
        self.run_search();
    }

    fn clear_query(&mut self) {
        self.tab_complete = None;
        self.set_query_text("");
    }

    /// Autocompletes Windows drive paths (`C:\...`, `D:\Rust...`) when pressing `Tab` / `Shift+Tab`.
    fn autocomplete_path_tab(&mut self, reverse: bool) -> bool {
        let q = self.get_query_text();
        let trimmed = q.trim();
        let b = trimmed.as_bytes();
        if b.len() < 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
            return false;
        }
        // Normalize bare drive like `D:` -> `D:\`
        if trimmed.len() == 2 {
            let completed = format!("{trimmed}\\");
            self.suppress_tab_reset = true;
            self.set_query_text(&completed);
            self.suppress_tab_reset = false;
            return true;
        }
        // Cycle through existing Tab matches if user presses Tab repeatedly
        if let Some((ref mut list, ref mut idx)) = self.tab_complete {
            if !list.is_empty() && list[*idx].eq_ignore_ascii_case(trimmed) {
                if reverse {
                    *idx = if *idx == 0 { list.len() - 1 } else { *idx - 1 };
                } else {
                    *idx = (*idx + 1) % list.len();
                }
                let next = list[*idx].clone();
                self.suppress_tab_reset = true;
                self.set_query_text(&next);
                self.suppress_tab_reset = false;
                return true;
            }
        }
        let norm = trimmed.replace('/', "\\");
        let Some(sep_pos) = norm.rfind('\\') else {
            return false;
        };
        let parent_dir = &norm[..=sep_pos];
        let partial = &norm[sep_pos + 1..];
        let partial_lower = partial.to_lowercase();

        let Ok(rd) = std::fs::read_dir(parent_dir) else {
            return false;
        };
        let mut dirs: Vec<String> = Vec::new();
        let mut files: Vec<String> = Vec::new();
        for entry in rd.take(2_000).flatten() {
            let Ok(name_os) = entry.file_name().into_string() else {
                continue;
            };
            if !partial_lower.is_empty() && !name_os.to_lowercase().starts_with(&partial_lower) {
                continue;
            }
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_dir {
                if dirs.len() < 64 {
                    dirs.push(format!("{parent_dir}{name_os}\\"));
                }
            } else if files.len() < 64 {
                files.push(format!("{parent_dir}{name_os}"));
            }
        }
        dirs.sort_by_key(|s| s.to_lowercase());
        files.sort_by_key(|s| s.to_lowercase());
        let mut matches = dirs;
        if matches.is_empty() {
            matches = files;
        }
        if matches.is_empty() {
            return false;
        }
        let first = matches[0].clone();
        self.tab_complete = if matches.len() > 1 {
            Some((matches, 0))
        } else {
            None
        };
        self.suppress_tab_reset = true;
        self.set_query_text(&first);
        self.suppress_tab_reset = false;
        true
    }

    fn schedule_debounced_search(&self) {
        // Pre-emptively cancel any in-flight search immediately on keystroke (< 0.1 ms abort).
        self.search_gen.fetch_add(1, Ordering::Relaxed);
        // SAFETY: Reading edit length (0 heap alloc) for adaptive debounce: 45ms on 1-2 char broad
        // full-volume scans to coalesce rapid typing, 18ms instant response on 3+ char narrowing.
        unsafe {
            let len = GetWindowTextLengthW(self.hwnd_edit);
            let delay = if len <= 2 {
                SEARCH_DEBOUNCE_BROAD_MS
            } else {
                SEARCH_DEBOUNCE_MS
            };
            SetTimer(self.hwnd_main, TIMER_SEARCH_DEBOUNCE, delay, None);
        }
    }

    fn flush_pending_pipe_deltas(&self) {
        if let Some(ref pw) = *self.pipe_watcher.lock() {
            pw.flush_pending();
        }
    }

    fn run_search(&mut self) {
        self.flush_pending_pipe_deltas();
        // SAFETY: Cancels any pending debounced search timer.
        unsafe {
            KillTimer(self.hwnd_main, TIMER_SEARCH_DEBOUNCE);
        }
        let query = self.get_query_text();
        self.has_query_text = !query.is_empty();
        self.toast_message = None;
        self.selected_rows.clear();
        self.selection_anchor = None;
        self.meta_cache.clear();
        self.highlight_terms = extract_highlight_terms(&query, self.options.use_regex);
        self.content_term = extract_content_term(&query);

        if query.trim().is_empty() && self.options.category == FilterCategory::All {
            self.search_gen.fetch_add(1, Ordering::SeqCst);
            self.search_loading = false;
            self.load_bar_done_at = None;
            // SAFETY: Stopping load bar timer on empty query.
            unsafe {
                KillTimer(self.hwnd_main, TIMER_LOAD_BAR);
            }
            self.launcher_items.clear();
            self.matches.clear();
            if self.matches.capacity() > 4096 {
                self.matches.shrink_to_fit();
            }
            self.total_matches = 0;
            self.selected_idx = 0;
            self.scroll_offset = 0;
            self.last_elapsed_ms = None;
            self.selected_preview = None;
            self.preview_data = None;
            self.show_pinned_list_if_enabled();
            self.relayout_window(false);
            return;
        }

        // 1. Instant (< 0.2ms) Launcher results: `/` commands & explicit web prefixes always work
        // even when scoped to a single drive (C:, D:) or category tab.
        let lower_q = query.trim().to_ascii_lowercase();
        let is_explicit_cmd = query.trim_start().starts_with('/')
            || lower_q.starts_with("g:")
            || lower_q.starts_with("gg:")
            || lower_q.starts_with("yt:")
            || lower_q.starts_with("wiki:")
            || lower_q.starts_with("ddg:");
        if is_explicit_cmd
            || (self.options.category == FilterCategory::All && self.options.drive_filter.is_none())
        {
            let catalog = self.app_catalog.read();
            self.launcher_items = search_launcher(&catalog, &self.frecency, &query, true);
        } else {
            self.launcher_items.clear();
        }

        let launcher_only = is_explicit_cmd
            || (!self.launcher_items.is_empty()
                && matches!(self.launcher_items[0].action, LauncherAction::CopyCalc(_)));
        if launcher_only {
            self.search_gen.fetch_add(1, Ordering::SeqCst);
            self.search_loading = false;
            self.load_bar_done_at = None;
            // SAFETY: Stopping load bar timer for instant launcher-only queries.
            unsafe {
                KillTimer(self.hwnd_main, TIMER_LOAD_BAR);
            }
            self.matches.clear();
            self.total_matches = self.launcher_items.len();
            self.selected_idx = 0;
            self.scroll_offset = 0;
            self.last_elapsed_ms = Some(0.05);
            self.refresh_selection_details(0);
            self.relayout_window(false);
            return;
        }

        // 2. Dispatch to persistent background search worker (0 OS thread spawns, <0.05ms narrowing).
        let gen_id = self.search_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.search_loading = true;
        self.load_bar_phase = 0.0;
        self.load_bar_done_at = None;
        // SAFETY: Starting 60fps progress bar animation only while search is active.
        unsafe {
            SetTimer(self.hwnd_main, TIMER_LOAD_BAR, 16, None);
        }
        self.search_worker.submit(SearchRequest {
            gen_id,
            query,
            options: self.options,
            excludes: self.settings.exclude_patterns(),
        });
    }

    fn apply_async_search_result(&mut self) {
        let Some(res) = self.pending_search.lock().take() else {
            return;
        };
        if res.gen_id != self.search_gen.load(Ordering::SeqCst) {
            return;
        }
        self.matches = res.matches;
        self.total_matches = res.total_matches + self.launcher_items.len();
        self.last_elapsed_ms = Some(res.elapsed_ms);
        self.search_loading = false;
        self.load_bar_done_at = Some(Instant::now());
        // SAFETY: Short 200ms completion sweep animation at 60fps, then timer auto-stops.
        unsafe {
            SetTimer(self.hwnd_main, TIMER_LOAD_BAR, 16, None);
        }
        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.refresh_selection_details(0);
        self.relayout_window(false);
    }

    fn apply_async_preview_result(&mut self) {
        let Some(res) = self.pending_preview.lock().take() else {
            return;
        };
        if res.gen_id != self.preview_gen.load(Ordering::SeqCst) || !self.settings.show_preview {
            return;
        }
        self.preview_data = Some(res.data);
        self.invalidate();
    }

    fn move_selection(&mut self, next_idx: usize) {
        let total = self.total_rows();
        if total == 0 {
            return;
        }
        self.selected_rows.clear();
        let cap = self.max_rows();
        let clamped = next_idx.min(total - 1);
        self.selection_anchor = Some(clamped);
        if clamped != self.selected_idx {
            if self.anim_sel_y.is_none() {
                self.anim_sel_y = self.target_selection_y();
            }
            self.selected_idx = clamped;
            if clamped < self.scroll_offset {
                self.scroll_offset = clamped;
            } else if clamped >= self.scroll_offset + cap {
                self.scroll_offset = clamped + 1 - cap;
            }
            self.start_ui_anim();
        } else {
            self.selected_idx = clamped;
        }
        self.refresh_selection_details(clamped);
        if self.quicklook_session {
            if let Some((_, _, full_path)) = self.resolve_file_row(clamped) {
                if !shell::quicklook_send(&full_path, true) {
                    self.quicklook_session = false;
                }
            }
        }
        self.invalidate();
    }

    fn scroll_by(&mut self, delta_rows: i32) {
        let total = self.total_rows();
        let cap = self.max_rows();
        if total <= cap {
            return;
        }
        let max_off = total - cap;
        let next = (self.scroll_offset as i32 + delta_rows).clamp(0, max_off as i32) as usize;
        if next != self.scroll_offset {
            self.scroll_offset = next;
            self.start_ui_anim();
            self.invalidate();
        }
    }

    fn scroll_to_track_y(&mut self, y: i32) {
        let total = self.total_rows();
        let cap = self.max_rows();
        if total <= cap {
            return;
        }
        let pad_y = scale_px(6, self.dpi);
        let track_top = self.layout.results_area.y + pad_y;
        let track_h = (self.layout.results_area.h - pad_y * 2).max(1);
        let ratio = ((y - track_top) as f64 / track_h as f64).clamp(0.0, 1.0);
        let max_off = total - cap;
        let next = (ratio * max_off as f64).round() as usize;
        if next != self.scroll_offset {
            self.scroll_offset = next;
            self.anim_scroll = next as f32;
            self.invalidate();
        }
    }

    fn refresh_selection_details(&mut self, idx: usize) {
        let l_len = self.launcher_items.len();
        if idx < l_len {
            self.preview_gen.fetch_add(1, Ordering::SeqCst);
            self.selected_preview = Some(self.launcher_items[idx].subtitle.clone());
            self.preview_data = None;
            return;
        }
        let Some(&m) = self.matches.get(idx - l_len) else {
            self.preview_gen.fetch_add(1, Ordering::SeqCst);
            self.selected_preview = None;
            self.preview_data = None;
            return;
        };
        let Some((name, is_dir, full_path)) =
            self.engine.resolve_display_row(m.drive, m.entry_idx)
        else {
            self.selected_preview = None;
            self.preview_data = None;
            return;
        };
        self.selected_preview = Some(full_path.clone());
        if self.settings.show_preview {
            let gen_id = self.preview_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let preview_gen = Arc::clone(&self.preview_gen);
            let pending_preview = Arc::clone(&self.pending_preview);
            let content_term = self.content_term.clone();
            let hwnd_raw = self.hwnd_main as usize;
            let _ = thread::Builder::new()
                .name("rsearch-async-preview".to_owned())
                .spawn(move || {
                    let data = PreviewData::load(name, full_path, is_dir, content_term);
                    if preview_gen.load(Ordering::SeqCst) != gen_id {
                        return;
                    }
                    *pending_preview.lock() = Some(AsyncPreviewResult { gen_id, data });
                    // SAFETY: Posting `WM_APP_PREVIEW_DONE` to main HWND is thread-safe.
                    unsafe {
                        PostMessageW(hwnd_raw as HWND, WM_APP_PREVIEW_DONE, 0, 0);
                    }
                });
        } else {
            self.preview_data = None;
        }
    }

    fn resolve_file_row(&self, idx: usize) -> Option<(String, bool, String)> {
        let l_len = self.launcher_items.len();
        if idx < l_len {
            return None;
        }
        let m = *self.matches.get(idx - l_len)?;
        self.engine.resolve_display_row(m.drive, m.entry_idx)
    }

    fn record_current_query(&mut self) {
        let q = self.get_query_text();
        if self.settings.record_history(&q) {
            self.settings.save();
        }
    }

    fn navigate_history(&mut self, older: bool) {
        if self.settings.history.is_empty() {
            return;
        }
        let next_idx = match (self.history_cursor, older) {
            (None, true) => Some(0),
            (None, false) => None,
            (Some(i), true) => Some((i + 1).min(self.settings.history.len() - 1)),
            (Some(0), false) => None,
            (Some(i), false) => Some(i - 1),
        };
        self.history_cursor = next_idx;
        let text = next_idx
            .and_then(|i| self.settings.history.get(i))
            .cloned()
            .unwrap_or_default();
        self.set_query_text(&text);
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast_message = Some(msg.into());
        self.invalidate();
    }

    fn handle_row_action(&mut self, action: usize) {
        let idx = self.selected_idx;
        if idx >= self.total_rows() {
            return;
        }
        if idx < self.launcher_items.len() {
            if action == IDM_FILE_QUICKLOOK {
                if let LauncherAction::OpenFile(path) = self.launcher_items[idx].action.clone() {
                    self.suppress_hide_until = Some(Instant::now() + Duration::from_millis(1200));
                    if shell::quicklook_send(&path, false) {
                        self.quicklook_session = true;
                    } else {
                        self.quicklook_session = false;
                        self.set_toast("Không tìm thấy QuickLook đang chạy — hãy mở QuickLook trước");
                    }
                }
                return;
            }
            if matches!(action, IDM_FILE_OPEN | IDM_FILE_OPEN_WITH | IDM_FILE_REVEAL) {
                self.record_current_query();
                let item = self.launcher_items[idx].clone();
                match item.action {
                    LauncherAction::OpenApp(target) => {
                        self.frecency.record(FRECENCY_KIND_APP, &target, &item.title);
                        self.frecency.save();
                        shell::open_file(&target);
                        self.hide_to_tray();
                    }
                    LauncherAction::OpenSetting(uri) => {
                        self.frecency
                            .record(FRECENCY_KIND_SETTING, &uri, &item.title);
                        self.frecency.save();
                        if let Some(args) = uri.strip_prefix("rundll32.exe ") {
                            let _ = std::process::Command::new("rundll32.exe").arg(args).spawn();
                        } else {
                            shell::open_file(&uri);
                        }
                        self.hide_to_tray();
                    }
                    LauncherAction::OpenUrl(url) => {
                        shell::open_file(&url);
                        self.hide_to_tray();
                    }
                    LauncherAction::CopyCalc(val) => {
                        shell::copy_to_clipboard(&val);
                        self.set_toast(format!("Đã sao chép kết quả: {val}"));
                    }
                    LauncherAction::FillQuery(prefix) => {
                        self.set_query_text(&prefix);
                    }
                    LauncherAction::OpenOptions => {
                        self.handle_command_id(IDM_TOOLS_OPTIONS);
                    }
                    LauncherAction::OpenFile(path) => {
                        self.frecency.record(FRECENCY_KIND_FILE, &path, &item.title);
                        self.frecency.save();
                        if action == IDM_FILE_REVEAL {
                            shell::reveal_in_explorer(&path);
                        } else {
                            shell::open_file(&path);
                        }
                        self.hide_to_tray();
                    }
                    LauncherAction::RunSystem(cmd) => {
                        self.hide_to_tray();
                        shell::run_system_command(self.hwnd_main, cmd);
                    }
                }
            }
            return;
        }

        let items = self.collect_selected_file_rows(idx);
        let Some((name, _is_dir, full_path)) = self.resolve_file_row(idx) else {
            return;
        };
        let paths: Vec<String> = items.iter().map(|(_, _, p)| p.clone()).collect();
        let count = paths.len();

        match action {
            IDM_FILE_QUICKLOOK => {
                self.suppress_hide_until = Some(Instant::now() + Duration::from_millis(1200));
                if shell::quicklook_send(&full_path, false) {
                    self.quicklook_session = true;
                } else {
                    self.quicklook_session = false;
                    self.set_toast("Không tìm thấy QuickLook đang chạy — hãy mở QuickLook trước");
                }
            }
            IDM_FILE_OPEN => {
                self.record_current_query();
                self.frecency.record(FRECENCY_KIND_FILE, &full_path, &name);
                self.frecency.save();
                shell::open_file(&full_path);
                self.hide_to_tray();
            }
            IDM_FILE_OPEN_WITH => {
                self.record_current_query();
                shell::open_with_dialog(&full_path);
            }
            IDM_FILE_REVEAL => {
                self.record_current_query();
                shell::reveal_in_explorer(&full_path);
                self.hide_to_tray();
            }
            IDM_EDIT_CUT_FILE => {
                if shell::copy_files_to_clipboard(&paths, true) {
                    self.set_toast(if count > 1 {
                        format!("Đã cắt {count} tệp")
                    } else {
                        format!("Đã cắt tệp: {name}")
                    });
                }
            }
            IDM_EDIT_COPY_FILE => {
                if shell::copy_files_to_clipboard(&paths, false) {
                    self.set_toast(if count > 1 {
                        format!("Đã sao chép {count} tệp")
                    } else {
                        format!("Đã sao chép tệp: {name}")
                    });
                }
            }
            IDM_EDIT_COPY_PATH => {
                let joined = paths.join("\r\n");
                shell::copy_to_clipboard(&joined);
                self.set_toast(if count > 1 {
                    format!("Đã sao chép {count} đường dẫn")
                } else {
                    format!("Đã sao chép đường dẫn: {full_path}")
                });
            }
            IDM_EDIT_COPY_NAME => {
                let joined = items
                    .iter()
                    .map(|(_, n, _)| n.as_str())
                    .collect::<Vec<_>>()
                    .join("\r\n");
                shell::copy_to_clipboard(&joined);
                self.set_toast(if count > 1 {
                    format!("Đã sao chép {count} tên tệp")
                } else {
                    format!("Đã sao chép tên: {name}")
                });
            }
            IDM_EDIT_RENAME => {
                self.modal_open = true;
                let res = show_rename_dialog(
                    self.hwnd_main,
                    self.hinstance,
                    self.dpi,
                    &self.theme,
                    &name,
                );
                self.modal_open = false;
                if let Some(new_name) = res {
                    if new_name != name {
                        match shell::rename_in_place(&full_path, &new_name) {
                            Ok(new_full) => self.set_toast(format!("Đã đổi tên: {new_full}")),
                            Err(e) => self.set_toast(e),
                        }
                    }
                }
            }
            IDM_EDIT_PROPERTIES => shell::show_properties(&full_path),
            IDM_EDIT_DELETE_RECYCLE => {
                if shell::delete_files(&paths, true) {
                    let l_len = self.launcher_items.len();
                    for &(r, _, _) in items.iter().rev() {
                        if r >= l_len {
                            let fi = r - l_len;
                            if fi < self.matches.len() {
                                self.matches.remove(fi);
                                self.total_matches = self.total_matches.saturating_sub(1);
                            }
                        }
                    }
                    self.selected_rows.clear();
                    self.set_toast(if count > 1 {
                        format!("Đã chuyển {count} tệp vào Thùng rác")
                    } else {
                        "Đã chuyển vào Thùng rác".to_owned()
                    });
                    self.relayout_window(false);
                }
            }
            IDM_EDIT_DELETE_PERM => {
                self.modal_open = true;
                let ok = shell::delete_files(&paths, false);
                self.modal_open = false;
                if ok {
                    let l_len = self.launcher_items.len();
                    for &(r, _, _) in items.iter().rev() {
                        if r >= l_len {
                            let fi = r - l_len;
                            if fi < self.matches.len() {
                                self.matches.remove(fi);
                                self.total_matches = self.total_matches.saturating_sub(1);
                            }
                        }
                    }
                    self.selected_rows.clear();
                    self.set_toast(if count > 1 {
                        format!("Đã xóa vĩnh viễn {count} tệp")
                    } else {
                        "Đã xóa vĩnh viễn".to_owned()
                    });
                    self.relayout_window(false);
                }
            }
            _ => {}
        }
    }

    fn selected_pinnable(&self) -> Option<(String, String, u8)> {
        let idx = self.selected_idx;
        if idx < self.launcher_items.len() {
            let item = &self.launcher_items[idx];
            match &item.action {
                LauncherAction::OpenApp(target) => Some((item.title.clone(), target.clone(), 1)),
                LauncherAction::OpenSetting(uri) => Some((item.title.clone(), uri.clone(), 2)),
                LauncherAction::OpenFile(path) => Some((item.title.clone(), path.clone(), 0)),
                _ => None,
            }
        } else {
            let (name, _, full_path) = self.resolve_file_row(idx)?;
            Some((name, full_path, 0))
        }
    }

    fn build_pinned_and_recent_items(&self) -> Vec<LauncherItem> {
        let cap = self.settings.pinned_items.len()
            + if self.settings.show_recent_items { 8 } else { 0 };
        let mut out: Vec<LauncherItem> = Vec::with_capacity(cap);
        for (i, (title, target, kind)) in self.settings.pinned_items.iter().enumerate() {
            let (action, icon_hint) = match *kind {
                1 => (LauncherAction::OpenApp(target.clone()), target.clone()),
                2 => (LauncherAction::OpenSetting(target.clone()), "control.exe".to_owned()),
                _ => (LauncherAction::OpenFile(target.clone()), target.clone()),
            };
            out.push(LauncherItem {
                title: title.clone(),
                subtitle: target.clone(),
                kind_tag: tr("Đã ghim", "Pinned"),
                icon_hint,
                action,
                score: 260 - (i as i32),
            });
        }
        if self.settings.show_recent_items {
            for recent in self.frecency.top_recent(8) {
                let dup = self
                    .settings
                    .pinned_items
                    .iter()
                    .any(|(_, p, _)| p.eq_ignore_ascii_case(&recent.subtitle));
                if !dup {
                    out.push(recent);
                }
            }
        }
        out
    }

    fn handle_command_id(&mut self, cmd: usize) {
        if cmd == IDM_SEARCH_DRIVE_ALL {
            self.options.drive_filter = None;
            self.run_search();
            return;
        }
        if (IDM_SEARCH_DRIVE_BASE..IDM_SEARCH_DRIVE_BASE + 26).contains(&cmd) {
            let letter = (b'A' + (cmd - IDM_SEARCH_DRIVE_BASE) as u8) as char;
            self.options.drive_filter = Some(letter);
            self.run_search();
            return;
        }
        if (IDM_SEARCH_BOOKMARK_BASE..IDM_SEARCH_BOOKMARK_BASE + settings::MAX_BOOKMARKS)
            .contains(&cmd)
        {
            let i = cmd - IDM_SEARCH_BOOKMARK_BASE;
            if let Some((_, q)) = self.settings.bookmarks.get(i).cloned() {
                self.set_query_text(&q);
            }
            return;
        }
        match cmd {
            IDM_FILE_OPEN
            | IDM_FILE_OPEN_WITH
            | IDM_FILE_REVEAL
            | IDM_FILE_QUICKLOOK
            | IDM_EDIT_CUT_FILE
            | IDM_EDIT_COPY_FILE
            | IDM_EDIT_COPY_PATH
            | IDM_EDIT_COPY_NAME
            | IDM_EDIT_RENAME
            | IDM_EDIT_DELETE_RECYCLE
            | IDM_EDIT_DELETE_PERM
            | IDM_EDIT_PROPERTIES => self.handle_row_action(cmd),

            IDM_PIN_TOGGLE => {
                if let Some((title, target, kind)) = self.selected_pinnable() {
                    let pinned = self.settings.toggle_pin(&title, &target, kind);
                    self.settings.save();
                    if !self.has_query_text {
                        let items = self.build_pinned_and_recent_items();
                        self.launcher_items = items;
                        self.total_matches = self.launcher_items.len();
                        if self.selected_idx >= self.total_rows() {
                            self.selected_idx = self.total_rows().saturating_sub(1);
                        }
                        self.relayout_window(false);
                    }
                    self.set_toast(if pinned {
                        format!("Đã ghim lên đầu: {title}")
                    } else {
                        format!("Đã bỏ ghim: {title}")
                    });
                }
            }
            IDM_PIN_MOVE_UP | IDM_PIN_MOVE_DOWN => {
                let up = cmd == IDM_PIN_MOVE_UP;
                if !self.has_query_text
                    && self.options.category == FilterCategory::All
                    && self.selected_idx < self.settings.pinned_items.len()
                {
                    if let Some(new_idx) = self.settings.move_pinned(self.selected_idx, up) {
                        self.settings.save();
                        self.launcher_items = self.build_pinned_and_recent_items();
                        self.total_matches = self.launcher_items.len();
                        self.move_selection(new_idx);
                    }
                }
            }
            IDM_RECENT_REMOVE => {
                if let Some(item) = self.launcher_items.get(self.selected_idx) {
                    if item.kind_tag == "Gần đây" {
                        let target = item.subtitle.clone();
                        let title = item.title.clone();
                        if self.frecency.remove_target(&target) {
                            self.frecency.save();
                            if !self.has_query_text && self.options.category == FilterCategory::All {
                                self.launcher_items = self.build_pinned_and_recent_items();
                                self.total_matches = self.launcher_items.len();
                                if self.selected_idx >= self.total_rows() {
                                    self.selected_idx = self.total_rows().saturating_sub(1);
                                }
                                if self.launcher_items.is_empty() {
                                    self.pinned_drawer_open = false;
                                }
                                self.relayout_window(false);
                            }
                            self.set_toast(format!("Đã xóa khỏi gần đây: {title}"));
                        }
                    }
                }
            }
            IDM_FILE_EXPORT => {
                let paths: Vec<String> = self
                    .matches
                    .iter()
                    .take(50_000)
                    .filter_map(|m| self.engine.resolve_path(m.drive, m.entry_idx))
                    .collect();
                if paths.is_empty() {
                    self.set_toast("Không có kết quả nào để xuất");
                } else {
                    self.modal_open = true;
                    let res = shell::export_results_dialog(self.hwnd_main, &paths);
                    self.modal_open = false;
                    if let Some(r) = res {
                        match r {
                            Ok(n) => self.set_toast(format!("Đã xuất {} mục", format_count(n))),
                            Err(e) => self.set_toast(e),
                        }
                    }
                }
            }
            IDM_FILE_RESCAN => {
                self.service_install_prompted.store(false, Ordering::SeqCst);
                self.start_background_scan();
            }
            IDM_FILE_HIDE => self.hide_to_tray(),
            IDM_FILE_QUIT => self.quit_app(),
            IDM_VIEW_FILTERS => {
                self.settings.show_filters = !self.settings.show_filters;
                self.settings.save();
                self.relayout_window(false);
            }
            IDM_VIEW_PREVIEW => {
                self.settings.show_preview = !self.settings.show_preview;
                self.settings.save();
                if self.settings.show_preview {
                    self.refresh_selection_details(self.selected_idx);
                } else {
                    self.preview_data = None;
                }
                self.relayout_window(false);
            }
            IDM_VIEW_STATUS => {
                self.settings.show_status_bar = !self.settings.show_status_bar;
                self.settings.save();
                self.relayout_window(false);
            }
            IDM_SEARCH_BOOKMARK_ADD => {
                let q = self.get_query_text();
                if !q.trim().is_empty() {
                    self.modal_open = true;
                    let res = show_rename_dialog(
                        self.hwnd_main,
                        self.hinstance,
                        self.dpi,
                        &self.theme,
                        q.trim(),
                    );
                    self.modal_open = false;
                    if let Some(label) = res {
                        if self.settings.add_bookmark(&label, &q) {
                            self.settings.save();
                            self.set_toast(format!("Đã lưu Bookmark: {label}"));
                        }
                    }
                }
            }
            IDM_TOOLS_OPTIONS => {
                let prev_hotkey = (self.settings.hotkey_mods, self.settings.hotkey_vk);
                self.modal_open = true;
                // SAFETY: Pause global hotkey while Options dialog is open so user can record any combo freely.
                unsafe {
                    UnregisterHotKey(self.hwnd_main, HOTKEY_ALT_SPACE_ID);
                }
                let dlg_theme = ThemeResources::new(
                    self.dpi,
                    self.settings.font_delta,
                    self.settings.accent_preset,
                    self.settings.custom_accent,
                    self.settings.theme_mode,
                );
                let mut draft = self.settings.clone();
                let mut upd = self.available_update.take();
                let should_quit = show_options_dialog(
                    self.hwnd_main,
                    self.hinstance,
                    self.dpi,
                    &dlg_theme,
                    &mut draft,
                    &mut upd,
                    &mut |next, clear_history, save_disk| {
                        self.apply_settings_live(next, clear_history, save_disk);
                    },
                );
                self.available_update = upd;
                self.modal_open = false;
                if should_quit {
                    self.quit_app();
                    return;
                }
                let hotkey_ok = register_app_hotkey(
                    self.hwnd_main,
                    self.settings.hotkey_mods,
                    self.settings.hotkey_vk,
                );
                if !hotkey_ok && (self.settings.hotkey_mods, self.settings.hotkey_vk) != prev_hotkey {
                    self.set_toast(tr(
                        "Phím tắt đã bị ứng dụng khác chiếm — hãy chọn tổ hợp khác",
                        "Hotkey is already in use by another app — choose another combination",
                    ));
                }
            }
            _ => {}
        }
    }

    fn apply_settings_live(&mut self, next: &AppSettings, clear_history: bool, save_disk: bool) {
        let prev_language = self.settings.language;
        let prev_autostart = self.settings.start_with_windows;
        let prev_explorer = self.settings.explorer_context_menu;
        let prev_acrylic = (
            self.settings.acrylic_backdrop,
            self.settings.window_opacity,
            self.settings.show_search_border,
        );
        let prev_theme = (
            self.settings.font_delta,
            self.settings.accent_preset,
            self.settings.custom_accent,
            self.settings.theme_mode,
        );
        let prev_layout = (
            self.settings.search_width,
            self.settings.preview_width,
            self.settings.max_visible_rows,
            self.settings.icon_size,
            self.settings.font_delta,
            self.settings.show_filters,
            self.settings.show_status_bar,
            self.settings.show_settings_btn,
            self.settings.show_preview,
        );
        let prev_search_flags = (
            self.settings.show_pinned_on_open,
            self.settings.show_recent_items,
        );
        let excludes_changed = self.settings.excludes != next.excludes;
        let exts_changed = self.settings.ext_document != next.ext_document
            || self.settings.ext_picture != next.ext_picture
            || self.settings.ext_video != next.ext_video
            || self.settings.ext_audio != next.ext_audio
            || self.settings.ext_compressed != next.ext_compressed
            || self.settings.ext_executable != next.ext_executable;

        self.settings = next.clone();
        if clear_history {
            self.frecency.clear();
            self.frecency.save();
            self.settings.history.clear();
            self.history_cursor = None;
        }
        if self.settings.start_with_windows != prev_autostart {
            apply_start_with_windows(self.settings.start_with_windows);
        }
        if self.settings.explorer_context_menu != prev_explorer {
            apply_explorer_context_menu(self.settings.explorer_context_menu);
        }
        let cur_theme = (
            self.settings.font_delta,
            self.settings.accent_preset,
            self.settings.custom_accent,
            self.settings.theme_mode,
        );
        let theme_changed = cur_theme != prev_theme;
        if theme_changed {
            self.theme = ThemeResources::new(
                self.dpi,
                self.settings.font_delta,
                self.settings.accent_preset,
                self.settings.custom_accent,
                self.settings.theme_mode,
            );
            // SAFETY: Updating search edit box font after theme/font_delta change.
            unsafe {
                SendMessageW(
                    self.hwnd_edit,
                    WM_SETFONT,
                    self.theme.font_flow_search as WPARAM,
                    1,
                );
            }
        }
        let chrome_changed = (
            self.settings.acrylic_backdrop,
            self.settings.window_opacity,
            self.settings.show_search_border,
        ) != prev_acrylic
            || theme_changed;
        if chrome_changed {
            let border_col = if self.settings.show_search_border {
                self.theme.accent_color
            } else {
                self.theme.col_border
            };
            apply_dwm_flow_chrome(
                self.hwnd_main,
                self.settings.acrylic_backdrop,
                self.settings.window_opacity,
                border_col,
                self.theme.is_light,
            );
        }
        if exts_changed {
            self.engine
                .set_category_extensions(self.settings.to_category_extensions());
        }
        if save_disk {
            self.settings.save();
        }
        self.sync_tray_visibility();

        let cur_layout = (
            self.settings.search_width,
            self.settings.preview_width,
            self.settings.max_visible_rows,
            self.settings.icon_size,
            self.settings.font_delta,
            self.settings.show_filters,
            self.settings.show_status_bar,
            self.settings.show_settings_btn,
            self.settings.show_preview,
        );
        let layout_changed = cur_layout != prev_layout;
        let lang_changed = self.settings.language != prev_language;
        if lang_changed {
            set_lang(Lang::from_u8(self.settings.language));
            let cue = shell::to_wide_null(tr("Tìm kiếm... (gõ /)", "Search... (type /)"));
            // SAFETY: Updating search box placeholder text for the newly selected language.
            unsafe {
                SendMessageW(self.hwnd_edit, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
            }
        }
        let search_changed = clear_history
            || lang_changed
            || excludes_changed
            || exts_changed
            || (self.settings.show_pinned_on_open, self.settings.show_recent_items) != prev_search_flags;

        if layout_changed {
            self.relayout_window(false);
            if self.settings.show_preview && !prev_layout.8 {
                self.refresh_selection_details(self.selected_idx);
            } else if !self.settings.show_preview {
                self.preview_data = None;
                self.selected_preview = None;
            }
        } else if chrome_changed {
            self.invalidate();
        }
        if search_changed {
            self.run_search();
        }
    }

    fn sync_tray_visibility(&mut self) {
        if self.settings.show_tray_icon && !self.tray_visible {
            add_tray_icon(self.hwnd_main, self.hinstance);
            self.tray_visible = true;
        } else if !self.settings.show_tray_icon && self.tray_visible {
            remove_tray_icon(self.hwnd_main);
            self.tray_visible = false;
        }
    }

    fn show_pinned_list_if_enabled(&mut self) {
        if !self.has_query_text
            && self.options.category == FilterCategory::All
            && self.total_rows() == 0
        {
            let should_show = self.pinned_drawer_open
                || (self.settings.show_pinned_on_open && !self.settings.pinned_items.is_empty());
            if should_show {
                let items = self.build_pinned_and_recent_items();
                if !items.is_empty() {
                    self.launcher_items = items;
                    self.pinned_drawer_open = true;
                    self.selected_idx = 0;
                    self.scroll_offset = 0;
                    self.browsing_results = false;
                }
            }
        }
    }

    fn toggle_pinned_drawer(&mut self) {
        if !self.has_query_text
            && self.options.category == FilterCategory::All
            && !self.launcher_items.is_empty()
        {
            self.launcher_items.clear();
            self.pinned_drawer_open = false;
            self.selected_idx = 0;
            self.scroll_offset = 0;
            self.browsing_results = false;
            self.relayout_window(false);
            return;
        }
        if self.has_query_text {
            self.suppress_history_reset = true;
            let empty = [0u16];
            // SAFETY: Clearing edit box before displaying pinned/recent drawer.
            unsafe {
                SetWindowTextW(self.hwnd_edit, empty.as_ptr());
            }
            self.suppress_history_reset = false;
            self.has_query_text = false;
        }
        self.options.category = FilterCategory::All;
        self.matches.clear();
        self.total_matches = 0;
        let items = self.build_pinned_and_recent_items();
        if items.is_empty() {
            self.pinned_drawer_open = false;
            self.set_toast(if self.settings.show_recent_items {
                tr("Chưa có mục đã ghim hoặc mở gần đây", "No pinned or recent items yet")
            } else {
                tr("Chưa có mục đã ghim", "No pinned items yet")
            });
        } else {
            self.launcher_items = items;
            self.pinned_drawer_open = true;
            self.selected_idx = 0;
            self.scroll_offset = 0;
            self.browsing_results = false;
            self.relayout_window(false);
        }
    }

    fn show_and_focus(&mut self) {
        self.gui_visible.store(true, Ordering::SeqCst);
        self.flush_pending_pipe_deltas();
        // SAFETY: Canceling any pending idle RAM trim timer now that the window is active.
        unsafe {
            KillTimer(self.hwnd_main, TIMER_IDLE_TRIM);
        }
        if (self.has_query_text || self.options.category != FilterCategory::All)
            && self.total_rows() == 0
        {
            self.run_search();
        } else {
            self.show_pinned_list_if_enabled();
        }
        self.relayout_window(true);
        if self.settings.sound_on_open {
            shell::play_open_sound();
        }
        // SAFETY: Showing floating Flow Launcher palette with smooth 160ms DWM slide-down + fade-in.
        unsafe {
            let was_hidden = IsWindowVisible(self.hwnd_main) == 0;
            if was_hidden {
                let (tx, ty) = self.fade_in_origin;
                let slide_px = scale_px(8, self.dpi);
                let start_alpha = ((self.target_window_alpha() as f32) * 0.18).round() as u8;
                self.last_anim_alpha = start_alpha;
                self.last_anim_slide = slide_px;
                SetLayeredWindowAttributes(self.hwnd_main, 0, start_alpha, LWA_ALPHA);
                SetWindowPos(
                    self.hwnd_main,
                    ptr::null_mut(),
                    tx,
                    ty - slide_px,
                    0,
                    0,
                    0x0001 | SWP_NOZORDER | SWP_NOACTIVATE, // SWP_NOSIZE
                );
            }
            ShowWindow(self.hwnd_main, SW_SHOW);
            SetForegroundWindow(self.hwnd_main);
            SetFocus(self.hwnd_edit);
            if self.settings.select_search_on_activate {
                SendMessageW(self.hwnd_edit, EM_SETSEL, 0, -1);
            }
            if was_hidden {
                self.fade_in_start = Some(Instant::now());
                self.start_ui_anim();
            }
        }
    }

    fn hide_to_tray(&mut self) {
        self.gui_visible.store(false, Ordering::SeqCst);
        self.quicklook_session = false;
        self.pinned_drawer_open = false;
        self.preview_resizing = false;
        self.scrollbar_dragging = false;
        self.drag_start = None;
        self.collapse_multi_on_up = None;
        self.search_loading = false;
        self.load_bar_done_at = None;
        self.fade_in_start = None;
        self.anim_scroll = 0.0;
        self.wheel_accum = 0;
        self.anim_sel_y = None;
        self.anim_tab_bar = None;
        self.stop_ui_anim();
        // SAFETY: Stopping load bar timer when hiding to tray.
        unsafe {
            KillTimer(self.hwnd_main, TIMER_LOAD_BAR);
        }
        self.search_gen.fetch_add(1, Ordering::SeqCst);
        self.preview_gen.fetch_add(1, Ordering::SeqCst);
        self.preview_data = None;
        self.selected_preview = None;
        self.toast_message = None;
        self.pending_search.lock().take();
        self.pending_preview.lock().take();
        self.search_worker.clear_cache();
        self.matches.clear();
        self.matches.shrink_to_fit();
        self.selected_rows.clear();
        self.selected_rows.shrink_to_fit();
        self.selection_anchor = None;
        self.launcher_items.clear();
        self.launcher_items.shrink_to_fit();
        self.highlight_terms.clear();
        self.highlight_terms.shrink_to_fit();
        self.content_term = None;
        self.tab_complete = None;
        self.meta_cache.clear();
        self.meta_cache.shrink_to_fit();
        self.total_matches = 0;
        self.icons.trim_cache();
        // SAFETY: Hide first so collapsing the window does not trigger a wasted WM_PAINT allocation.
        unsafe {
            ShowWindow(self.hwnd_main, SW_HIDE);
        }
        // Collapse to compact bar height so DWM drops the large expanded backing surface.
        self.relayout_window(false);
        self.release_back_buffer();
        // SAFETY: Scheduling a delayed deep working-set trim while hidden.
        unsafe {
            SetTimer(self.hwnd_main, TIMER_IDLE_TRIM, 2_500, None);
        }
        shell::trim_working_set();
    }

    fn quit_app(&mut self) {
        self.exiting = true;
        self.settings.save();
        self.search_worker.stop();
        for w in mem::take(&mut *self.watchers.lock()) {
            w.stop();
        }
        if let Some(pw) = self.pipe_watcher.lock().take() {
            pw.stop();
        }
        // SAFETY: `self.hwnd_main` is valid.
        unsafe {
            DestroyWindow(self.hwnd_main);
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> HoverTarget {
        if point_in_rect(x, y, self.layout.search_icon) {
            return HoverTarget::SearchIcon;
        }
        if self.has_query_text && point_in_rect(x, y, self.layout.clear_btn) {
            return HoverTarget::Clear;
        }
        if point_in_rect(x, y, self.layout.drive_btn) {
            return HoverTarget::Drive;
        }
        if point_in_rect(x, y, self.layout.settings_btn) {
            return HoverTarget::Settings;
        }
        if self.layout.filter_band.h > 0 {
            for (i, &rc) in self.layout.cat_tabs.iter().enumerate() {
                if point_in_rect(x, y, rc) {
                    return HoverTarget::Category(i);
                }
            }
        }
        if self.layout.preview_pane.w > 0
            && y >= self.layout.preview_pane.y
            && y < self.layout.preview_pane.bottom()
            && (x - self.layout.preview_pane.x).abs() <= scale_px(5, self.dpi)
        {
            return HoverTarget::PreviewSplitter;
        }
        if self.layout.results_area.h > 0 && point_in_rect(x, y, self.layout.results_area) {
            let cap = self.max_rows();
            if self.total_rows() > cap
                && x >= self.layout.results_area.right() - scale_px(14, self.dpi)
            {
                return HoverTarget::Scrollbar;
            }
            let pad_y = scale_px(6, self.dpi);
            let rel_y = y - (self.layout.results_area.y + pad_y);
            if rel_y >= 0 && self.layout.row_height > 0 {
                let vis_idx = (rel_y / self.layout.row_height) as usize;
                let row = self.scroll_offset + vis_idx;
                if vis_idx < cap && row < self.total_rows() {
                    return HoverTarget::Row(row);
                }
            }
        }
        HoverTarget::None
    }

    fn start_background_scan(&self) {
        self.start_background_scan_inner(false);
    }

    fn start_background_scan_inner(&self, use_cache_first: bool) {
        if self
            .is_scanning
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let engine = Arc::clone(&self.engine);
        let watchers = Arc::clone(&self.watchers);
        let pipe_watcher = Arc::clone(&self.pipe_watcher);
        let gui_visible = Arc::clone(&self.gui_visible);
        let service_install_prompted = Arc::clone(&self.service_install_prompted);
        let is_scanning = Arc::clone(&self.is_scanning);
        let scan_summary = Arc::clone(&self.scan_summary);
        let hwnd_raw = self.hwnd_main as usize;

        self.invalidate();

        let spawn_res = thread::Builder::new()
            .name("rsearch-native-scan".to_owned())
            .spawn(move || {
                {
                    for w in mem::take(&mut *watchers.lock()) {
                        w.stop();
                    }
                    if let Some(pw) = pipe_watcher.lock().take() {
                        pw.stop();
                    }
                }

                // Fast-path startup: load persisted disk cache sequentially (avoiding 2× heap peak
                // from concurrent cache + full MFT scan) and attach live USN watcher directly.
                if use_cache_first {
                    if let Some(cache_path) = index_cache_path() {
                        if let Ok(cached_drives) = engine.load_cache(&cache_path) {
                            let current_drives = list_ntfs_drives().unwrap_or_default();
                            let drives_match = !cached_drives.is_empty()
                                && cached_drives.len() == current_drives.len()
                                && cached_drives.iter().all(|d| current_drives.contains(d));
                            if drives_match {
                                let vol_cursors: Vec<(char, u64, i64)> = engine
                                    .volume_stats()
                                    .into_iter()
                                    .map(|s| (s.drive, s.journal_id, s.next_usn))
                                    .collect();
                                if let Ok(pw) = service::pipe_spawn_watcher(
                                    vol_cursors,
                                    Arc::clone(&engine),
                                    Arc::clone(&gui_visible),
                                    move || {
                                        // SAFETY: Posting `WM_APP_RESCAN` to main HWND is thread-safe.
                                        unsafe {
                                            PostMessageW(hwnd_raw as HWND, WM_APP_RESCAN, 0, 0);
                                        }
                                    },
                                ) {
                                    *pipe_watcher.lock() = Some(pw);
                                    {
                                        let mut guard = scan_summary.lock();
                                        guard.drives = cached_drives.iter().map(|d| format!("{d}:")).collect();
                                        guard.error_message = None;
                                    }
                                    is_scanning.store(false, Ordering::SeqCst);
                                    shell::trim_working_set();
                                    // SAFETY: Posting `WM_APP_SCAN_DONE` to main HWND is thread-safe.
                                    unsafe {
                                        PostMessageW(hwnd_raw as HWND, WM_APP_SCAN_DONE, 0, 0);
                                    }
                                    return;
                                }
                            }
                        }
                    }
                }

                let finish_from_service = |drives: Vec<char>| {
                    let active_labels: Vec<String> =
                        drives.iter().map(|d| format!("{d}:")).collect();
                    let vol_cursors: Vec<(char, u64, i64)> = engine
                        .volume_stats()
                        .into_iter()
                        .map(|s| (s.drive, s.journal_id, s.next_usn))
                        .collect();
                    if let Ok(pw) = service::pipe_spawn_watcher(
                        vol_cursors,
                        Arc::clone(&engine),
                        Arc::clone(&gui_visible),
                        move || {
                            // SAFETY: Posting `WM_APP_RESCAN` to main HWND is thread-safe.
                            unsafe {
                                PostMessageW(hwnd_raw as HWND, WM_APP_RESCAN, 0, 0);
                            }
                        },
                    ) {
                        *pipe_watcher.lock() = Some(pw);
                    }
                    {
                        let mut guard = scan_summary.lock();
                        guard.drives = active_labels;
                        guard.error_message = None;
                    }
                    if let Some(cache_path) = index_cache_path() {
                        let _ = engine.save_cache(&cache_path);
                    }
                    is_scanning.store(false, Ordering::SeqCst);
                    shell::trim_working_set();
                    // SAFETY: Posting `WM_APP_SCAN_DONE` to main HWND is thread-safe.
                    unsafe {
                        PostMessageW(hwnd_raw as HWND, WM_APP_SCAN_DONE, 0, 0);
                    }
                };

                if let Ok(svc_drives) = service::pipe_scan_all(&engine) {
                    if !svc_drives.is_empty() {
                        finish_from_service(svc_drives);
                        return;
                    }
                }

                let drives = match list_ntfs_drives() {
                    Ok(list) => list,
                    Err(err) => {
                        scan_summary.lock().error_message =
                            Some(format!("Không thể liệt kê ổ NTFS: {err}"));
                        is_scanning.store(false, Ordering::SeqCst);
                        // SAFETY: Thread-safe notification.
                        unsafe {
                            PostMessageW(hwnd_raw as HWND, WM_APP_SCAN_DONE, 0, 0);
                        }
                        return;
                    }
                };

                let results: Vec<(char, Result<VolumeIndex, NtfsError>)> = thread::scope(|scope| {
                    let handles: Vec<_> = drives
                        .iter()
                        .copied()
                        .map(|drive| {
                            scope.spawn(move || {
                                let vol = NtfsVolume::open(drive)?;
                                let scan = scan_mft(&vol)?;
                                Ok(VolumeIndex::from_scan_result(drive, scan))
                            })
                        })
                        .collect();
                    drives
                        .iter()
                        .copied()
                        .zip(handles)
                        .map(|(drive, handle)| {
                            let outcome = handle.join().unwrap_or_else(|_| {
                                Err(NtfsError::Win32 {
                                    operation: "scan_thread::join",
                                    code: 0,
                                })
                            });
                            (drive, outcome)
                        })
                        .collect()
                });

                let mut access_denied = false;
                let mut indexed = Vec::new();
                let mut active_labels = Vec::new();
                let mut last_err = None;
                for (drive, outcome) in results {
                    match outcome {
                        Ok(vi) => {
                            let (jid, nusn) = (vi.journal_id, vi.next_usn);
                            engine.replace_volume(vi);
                            indexed.push((drive, jid, nusn));
                            active_labels.push(format!("{drive}:"));
                        }
                        Err(NtfsError::AccessDenied { .. }) => access_denied = true,
                        Err(err) => last_err = Some(err.to_string()),
                    }
                }

                if indexed.is_empty() && access_denied {
                    if service_install_prompted
                        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                        && service::launch_elevated_service_install()
                    {
                        for _ in 0..25 {
                            thread::sleep(std::time::Duration::from_millis(400));
                            if let Ok(svc_drives) = service::pipe_scan_all(&engine) {
                                if !svc_drives.is_empty() {
                                    finish_from_service(svc_drives);
                                    return;
                                }
                            }
                        }
                    }
                }

                if indexed.is_empty() {
                    if !access_denied {
                        engine.retain_volumes(&[]);
                    }
                    let mut guard = scan_summary.lock();
                    if engine.total_entries() == 0 {
                        guard.drives.clear();
                    }
                    guard.error_message = Some(if access_denied {
                        "Chưa cài dịch vụ nền RSearchService — nhấn F5 để cài (1 lần duy nhất)."
                            .to_owned()
                    } else {
                        last_err.unwrap_or_else(|| "Không tìm thấy ổ đĩa NTFS khả dụng.".to_owned())
                    });
                } else {
                    let active_chars: Vec<char> = indexed.iter().map(|&(d, _, _)| d).collect();
                    engine.retain_volumes(&active_chars);
                    let mut spawned = Vec::with_capacity(indexed.len());
                    for (drive, jid, nusn) in indexed {
                        if let Ok(h) = spawn_volume_watcher(drive, jid, nusn, Arc::clone(&engine)) {
                            spawned.push(h);
                        }
                    }
                    *watchers.lock() = spawned;
                    {
                        let mut guard = scan_summary.lock();
                        guard.drives = active_labels;
                        guard.error_message = None;
                    }
                    if let Some(cache_path) = index_cache_path() {
                        let _ = engine.save_cache(&cache_path);
                    }
                }

                is_scanning.store(false, Ordering::SeqCst);
                shell::trim_working_set();
                // SAFETY: Thread-safe notification.
                unsafe {
                    PostMessageW(hwnd_raw as HWND, WM_APP_SCAN_DONE, 0, 0);
                }
            });

        if spawn_res.is_err() {
            self.is_scanning.store(false, Ordering::SeqCst);
        }
    }

    fn paint(&mut self) {
        // SAFETY: `PAINTSTRUCT` is a POD C struct.
        let mut ps: PAINTSTRUCT = unsafe { mem::zeroed() };
        // SAFETY: Standard Win32 `BeginPaint` / `EndPaint` pair.
        let hdc = unsafe { BeginPaint(self.hwnd_main, &mut ps) };
        if hdc.is_null() {
            return;
        }

        let mut client: RECT = unsafe { mem::zeroed() };
        // SAFETY: Querying client rect of valid `self.hwnd_main`.
        unsafe {
            GetClientRect(self.hwnd_main, &mut client);
        }
        let w = (client.right - client.left).max(1);
        let h = (client.bottom - client.top).max(1);
        let dpi = self.dpi;

        // Fast-path: when only the 2px search loading bar strip is dirty, paint directly to `hdc`
        // without allocating a full-window offscreen bitmap or redrawing result rows.
        let strip = self.load_bar_strip_rect();
        if ps.rcPaint.top >= strip.top && ps.rcPaint.bottom <= strip.bottom {
            // SAFETY: Drawing only the 2px strip directly onto the valid `BeginPaint` DC.
            unsafe {
                FillRect(hdc, &strip, self.theme.brush_header);
                if self.search_loading || self.load_bar_done_at.is_some() {
                    let (x0, x1) = self.load_bar_span(w);
                    if x1 > x0 {
                        let bar_rc = RECT {
                            left: x0,
                            top: strip.top,
                            right: x1,
                            bottom: strip.bottom,
                        };
                        FillRect(hdc, &bar_rc, self.theme.brush_accent);
                    }
                }
                EndPaint(self.hwnd_main, &ps);
            }
            return;
        }

        let mem_dc = self.ensure_back_buffer(hdc, w, h);
        if mem_dc.is_null() {
            // SAFETY: Fallback when GDI cannot allocate back buffer.
            unsafe {
                EndPaint(self.hwnd_main, &ps);
            }
            return;
        }

        // SAFETY: Double-buffered GDI paint into cached `mem_dc`; blitted once to `hdc` before `EndPaint`.
        unsafe {
            // Base Flow Launcher dark surface (`#202020`)
            FillRect(mem_dc, &client, self.theme.brush_header);
            SetBkMode(mem_dc, TRANSPARENT as i32);

            // Band 0: Minimalist Search Bar — clickable Fluent magnifying glass (`\u{E721}`) to toggle pinned/recent
            if self.hover == HoverTarget::SearchIcon {
                draw_flow_icon_btn(
                    mem_dc,
                    self.layout.search_icon,
                    0xE721,
                    true,
                    dpi,
                    &self.theme,
                );
            } else {
                let mut icon_rc = to_win_rect(self.layout.search_icon);
                let old_f = SelectObject(mem_dc, self.theme.font_icon_lg);
                SetTextColor(
                    mem_dc,
                    if self.has_query_text || !self.launcher_items.is_empty() {
                        self.theme.col_text_primary
                    } else {
                        self.theme.col_text_muted
                    },
                );
                let search_glyph = [0xE721u16];
                DrawTextW(
                    mem_dc,
                    search_glyph.as_ptr(),
                    1,
                    &mut icon_rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(mem_dc, old_f);
            }

            // Clear `×` button
            if self.has_query_text {
                draw_flow_icon_btn(
                    mem_dc,
                    self.layout.clear_btn,
                    0xE711,
                    self.hover == HoverTarget::Clear,
                    dpi,
                    &self.theme,
                );
            }

            // Compact Drive Scope pill (`Tất cả ▾` / `All ▾` / `C: ▾`)
            let drive_label = match self.options.drive_filter {
                Some(d) => format!("{d}:"),
                None => tr("Tất cả", "All").to_owned(),
            };
            draw_drive_selector(
                mem_dc,
                self.layout.drive_btn,
                &drive_label,
                self.options.drive_filter.is_some(),
                self.hover == HoverTarget::Drive,
                dpi,
                &self.theme,
            );

            if self.layout.settings_btn.w > 0 {
                draw_flow_icon_btn(
                    mem_dc,
                    self.layout.settings_btn,
                    0xE713,
                    self.hover == HoverTarget::Settings,
                    dpi,
                    &self.theme,
                );
            }

            // Sleek 2px search loading progress line directly under search bar (synced to theme accent)
            if self.search_loading || self.load_bar_done_at.is_some() {
                let (x0, x1) = self.load_bar_span(w);
                if x1 > x0 {
                    let bar_rc = RECT {
                        left: x0,
                        top: strip.top,
                        right: x1,
                        bottom: strip.bottom,
                    };
                    FillRect(mem_dc, &bar_rc, self.theme.brush_accent);
                }
            }

            // Band 1: Optional Category Filter Strip
            if self.layout.filter_band.h > 0 {
                let frc = to_win_rect(self.layout.filter_band);
                FillRect(mem_dc, &frc, self.theme.brush_filter);
                draw_divider(mem_dc, self.layout.filter_band.y, w, &self.theme);
                draw_divider(mem_dc, self.layout.filter_band.bottom() - 1, w, &self.theme);

                for (i, &rc) in self.layout.cat_tabs.iter().enumerate() {
                    let (_, _, cat) = CATEGORIES[i];
                    draw_underline_tab(
                        mem_dc,
                        rc,
                        category_label(i),
                        self.options.category == cat,
                        self.hover == HoverTarget::Category(i),
                        false,
                        dpi,
                        &self.theme,
                    );
                }
                if let Some((tx, tw)) = self.anim_tab_bar.or_else(|| self.target_tab_bar()) {
                    let bar_h = scale_px(2, dpi).max(2);
                    let bar_rc = RECT {
                        left: tx.round() as i32,
                        top: self.layout.filter_band.bottom() - bar_h - 1,
                        right: (tx + tw).round() as i32,
                        bottom: self.layout.filter_band.bottom() - 1,
                    };
                    FillRect(mem_dc, &bar_rc, self.theme.brush_accent);
                }
                if let Some(ms) = self.last_elapsed_ms {
                    let badge = format!("{} · {:.1} ms", format_count(self.total_matches), ms);
                    draw_match_badge(mem_dc, self.layout.match_badge, &badge, &self.theme);
                }
            } else if self.layout.results_area.h > 0 {
                draw_divider(mem_dc, self.layout.search_band.bottom(), w, &self.theme);
            }

            // Band 2: Rich 2-line Flow Launcher Result Rows
            if self.layout.results_area.h > 0 {
                let rrc = to_win_rect(self.layout.results_area);
                FillRect(mem_dc, &rrc, self.theme.brush_canvas);
                self.paint_flow_rows(mem_dc);
            }

            // Optional Right Preview Drawer (`Alt+P`) + interactive resizable splitter affordance
            if self.layout.preview_pane.w > 0 {
                draw_preview_pane(
                    mem_dc,
                    self.layout.preview_pane,
                    self.preview_data.as_ref(),
                    dpi,
                    &self.theme,
                );
                if self.preview_resizing || self.hover == HoverTarget::PreviewSplitter {
                    let sw = scale_px(2, dpi).max(2);
                    let sp_rc = RECT {
                        left: self.layout.preview_pane.x,
                        top: self.layout.preview_pane.y,
                        right: self.layout.preview_pane.x + sw,
                        bottom: self.layout.preview_pane.bottom(),
                    };
                    FillRect(mem_dc, &sp_rc, self.theme.brush_accent);
                }
            }

            // Band 3: Minimal Footer
            if self.layout.footer_band.h > 0 {
                let summary = self.scan_summary.lock();
                let right_text = if self.selected_rows.len() > 1 {
                    if is_en() {
                        format!("{} selected", self.selected_rows.len())
                    } else {
                        format!("Đã chọn {} mục", self.selected_rows.len())
                    }
                } else if self.is_scanning.load(Ordering::Relaxed) {
                    tr("Đang đồng bộ NTFS...", "Syncing NTFS...").to_owned()
                } else {
                    let total = format_count(self.engine.total_entries());
                    let unit = tr("mục", "items");
                    let drives = summary.drives.join(" ");
                    if drives.is_empty() {
                        format!("{total} {unit}")
                    } else {
                        format!("{total} {unit} · {drives}")
                    }
                };
                let left_text = if let Some(ref toast) = self.toast_message {
                    toast.clone()
                } else if let Some(ref err) = summary.error_message {
                    err.clone()
                } else if let Some(ref path) = self.selected_preview {
                    path.clone()
                } else {
                    String::new()
                };
                drop(summary);

                draw_status_bar(
                    mem_dc,
                    self.layout.footer_band,
                    &left_text,
                    &right_text,
                    dpi,
                    &self.theme,
                );
            }

            BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
            EndPaint(self.hwnd_main, &ps);
        }
    }

    fn load_bar_span(&self, w: i32) -> (i32, i32) {
        if self.search_loading {
            let seg_w = (w as f32 * 0.28).max(48.0);
            let travel = w as f32 + seg_w;
            let left = (self.load_bar_phase * travel) - seg_w;
            (left.max(0.0) as i32, (left + seg_w).min(w as f32) as i32)
        } else if let Some(t0) = self.load_bar_done_at {
            let p = (t0.elapsed().as_secs_f32() / 0.18).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - p) * (1.0 - p);
            (0, ((w as f32) * eased).round() as i32)
        } else {
            (0, 0)
        }
    }

    /// Paints up to 8 Flow Launcher-style 2-line result rows with 32×32 icons, rounded selection
    /// cards, `#60CDFF` left accent bar, keyword highlighting, and a slim Fluent scrollbar.
    fn paint_flow_rows(&mut self, hdc: *mut c_void) {
        let area = self.layout.results_area;
        let dpi = self.dpi;
        let total = self.total_rows();
        let pad_x = scale_px(10, dpi);
        let pad_y = scale_px(6, dpi);
        let row_h = self.layout.row_height;

        if total == 0 {
            let mut empty_rc = to_win_rect(area);
            // SAFETY: Drawing muted empty message on valid paint DC.
            unsafe {
                let old_f = SelectObject(hdc, self.theme.font_small);
                SetTextColor(hdc, self.theme.col_text_muted);
                let msg = shell::to_wide_null("Không tìm thấy kết quả phù hợp");
                DrawTextW(
                    hdc,
                    msg.as_ptr(),
                    (msg.len().saturating_sub(1)) as i32,
                    &mut empty_rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(hdc, old_f);
            }
            return;
        }

        let cap = self.max_rows();
        let has_scroll = total > cap;
        let scroll_w = if has_scroll { scale_px(12, dpi) } else { 0 };
        let card_r = area.right() - pad_x - scroll_w;
        let radius = scale_px(6, dpi);
        let icon_sz = scale_px(self.settings.icon_size.clamp(16, 44), dpi);
        let l_len = self.launcher_items.len();

        // SAFETY: Uses cached GDI brushes from `self.theme` (zero per-frame GDI allocations).
        unsafe {
            let saved_dc = SaveDC(hdc);
            IntersectClipRect(hdc, area.x, area.y, area.right(), area.bottom());

            let sel_brush = self.theme.brush_row_sel;
            let hov_brush = self.theme.brush_row_hover;
            let scroll_active = self.scrollbar_dragging || self.hover == HoverTarget::Scrollbar;
            let scroll_brush = if self.scrollbar_dragging {
                self.theme.brush_accent
            } else if scroll_active {
                self.theme.brush_scroll_hover
            } else {
                self.theme.brush_scroll
            };

            // Clamp `anim_scroll` to current valid range so new searches never start off-bounds.
            let max_sc = total.saturating_sub(cap) as f32;
            let cur_scroll = self.anim_scroll.clamp(0.0, max_sc);
            let first_row = cur_scroll.floor() as usize;
            let sub_px = ((cur_scroll - first_row as f32) * row_h as f32).round() as i32;

            // Paint the smoothly gliding full selection card + 3px left accent bar ONLY in single-select mode.
            // In multi-select mode (`!self.selected_rows.is_empty()`), every selected row is drawn directly
            // from `self.selected_rows` so deselecting a row via `Ctrl+Click` immediately clears its highlight.
            if self.selected_rows.is_empty() {
                if let Some(sel_y_f) = self.anim_sel_y.or_else(|| self.target_selection_y()) {
                    let sel_y = sel_y_f.round() as i32;
                    let sel_card = BoxRect::new(area.x + pad_x, sel_y, card_r - (area.x + pad_x), row_h - 4);
                    if sel_card.bottom() > area.y && sel_card.y < area.bottom() {
                        let ob = SelectObject(hdc, sel_brush);
                        let op = SelectObject(hdc, self.theme.pen_border);
                        RoundRect(
                            hdc,
                            sel_card.x,
                            sel_card.y,
                            sel_card.right(),
                            sel_card.bottom(),
                            radius,
                            radius,
                        );
                        SelectObject(hdc, ob);
                        SelectObject(hdc, op);

                        let accent_w = scale_px(3, dpi);
                        let accent_pad = scale_px(10, dpi);
                        let acc_rc = RECT {
                            left: sel_card.x + scale_px(2, dpi),
                            top: sel_card.y + accent_pad,
                            right: sel_card.x + scale_px(2, dpi) + accent_w,
                            bottom: sel_card.bottom() - accent_pad,
                        };
                        FillRect(hdc, &acc_rc, self.theme.brush_accent);
                    }
                }
            }

            for vis in 0..=cap {
                let row = first_row + vis;
                if row >= total {
                    break;
                }
                let ry = area.y + pad_y + (vis as i32) * row_h - sub_px;
                if ry >= area.bottom() {
                    break;
                }
                if ry + row_h <= area.y {
                    continue;
                }
                let card = BoxRect::new(area.x + pad_x, ry + 2, card_r - (area.x + pad_x), row_h - 4);
                let is_single_sel = self.selected_rows.is_empty() && row == self.selected_idx;
                let is_multi_sel = !self.selected_rows.is_empty()
                    && self.selected_rows.binary_search(&row).is_ok();
                let hovered = self.hover == HoverTarget::Row(row);

                if is_multi_sel {
                    let ob = SelectObject(hdc, sel_brush);
                    let op = SelectObject(hdc, self.theme.pen_border);
                    RoundRect(hdc, card.x, card.y, card.right(), card.bottom(), radius, radius);
                    SelectObject(hdc, ob);
                    SelectObject(hdc, op);

                    let accent_w = scale_px(3, dpi);
                    let accent_pad = scale_px(10, dpi);
                    let acc_rc = RECT {
                        left: card.x + scale_px(2, dpi),
                        top: card.y + accent_pad,
                        right: card.x + scale_px(2, dpi) + accent_w,
                        bottom: card.bottom() - accent_pad,
                    };
                    FillRect(hdc, &acc_rc, self.theme.brush_accent);
                } else if hovered && !is_single_sel {
                    let ob = SelectObject(hdc, hov_brush);
                    let op = SelectObject(hdc, self.theme.pen_border);
                    RoundRect(hdc, card.x, card.y, card.right(), card.bottom(), radius, radius);
                    SelectObject(hdc, ob);
                    SelectObject(hdc, op);
                }

                let icon_x = card.x + scale_px(12, dpi);
                let icon_y = card.y + (card.h - icon_sz) / 2;

                // Resolve row data (Launcher item vs NTFS file) using `Cow` to avoid per-frame clones.
                let (title, subtitle, right_tag, right_meta, is_launcher_badge): (
                    Cow<'_, str>,
                    Cow<'_, str>,
                    Option<&'static str>,
                    Cow<'_, str>,
                    bool,
                ) = if row < l_len {
                    let item = &self.launcher_items[row];
                    match item.action {
                        LauncherAction::OpenSetting(_) => {
                            draw_fluent_row_glyph(hdc, icon_x, icon_y, icon_sz, 0xE713, &self.theme);
                        }
                        LauncherAction::OpenUrl(_) => {
                            draw_fluent_row_glyph(hdc, icon_x, icon_y, icon_sz, 0xE774, &self.theme);
                        }
                        LauncherAction::CopyCalc(_) => {
                            draw_fluent_row_glyph(hdc, icon_x, icon_y, icon_sz, 0xE8EF, &self.theme);
                        }
                        LauncherAction::OpenApp(_) => {
                            let idx = self.icons.icon_for_app_path(&item.icon_hint);
                            self.icons.draw_icon(hdc, idx, icon_x, icon_y, icon_sz);
                        }
                        LauncherAction::FillQuery(_) => {
                            draw_fluent_row_glyph(hdc, icon_x, icon_y, icon_sz, 0xE71C, &self.theme);
                        }
                        LauncherAction::OpenOptions => {
                            draw_fluent_row_glyph(hdc, icon_x, icon_y, icon_sz, 0xE713, &self.theme);
                        }
                        LauncherAction::OpenFile(_) => {
                            let is_dir = item.icon_hint == "dir";
                            let idx = self.icons.icon_for(&item.title, is_dir);
                            self.icons.draw_icon(hdc, idx, icon_x, icon_y, icon_sz);
                        }
                        LauncherAction::RunSystem(_) => {
                            draw_fluent_row_glyph(hdc, icon_x, icon_y, icon_sz, 0xE7E8, &self.theme);
                        }
                    }
                    (
                        Cow::Borrowed(item.title.as_str()),
                        Cow::Borrowed(item.subtitle.as_str()),
                        Some(item.kind_tag),
                        Cow::Borrowed(""),
                        true,
                    )
                } else if let Some(&m) = self.matches.get(row - l_len) {
                    if let Some((name, is_dir, full_path)) =
                        self.engine.resolve_display_row(m.drive, m.entry_idx)
                    {
                        let idx = self.icons.icon_for(&name, is_dir);
                        self.icons.draw_icon(hdc, idx, icon_x, icon_y, icon_sz);
                        let parent = shell::split_parent_dir(&full_path).to_owned();
                        let cache_key = (m.drive, m.entry_idx);
                        let meta = if let Some(cached) = self.meta_cache.get(&cache_key) {
                            Cow::Borrowed(cached.as_str())
                        } else {
                            let (sz, dt) = shell::query_lazy_metadata_strings(&full_path, is_dir);
                            let built = if sz.is_empty() {
                                dt
                            } else if dt.is_empty() {
                                sz
                            } else {
                                format!("{sz} · {dt}")
                            };
                            if self.meta_cache.len() >= 512 {
                                let mut keep = false;
                                self.meta_cache.retain(|_, _| {
                                    keep = !keep;
                                    keep
                                });
                            }
                            self.meta_cache.insert(cache_key, built.clone());
                            Cow::Owned(built)
                        };
                        (Cow::Owned(name), Cow::Owned(parent), None, meta, false)
                    } else {
                        continue;
                    }
                } else {
                    continue;
                };

                // Right-side pill badge (Launcher) or size/date metadata (File)
                let right_zone_w = if is_launcher_badge {
                    scale_px(78, dpi)
                } else if !right_meta.is_empty() {
                    scale_px(164, dpi)
                } else {
                    0
                };
                let text_l = icon_x + icon_sz + scale_px(12, dpi);
                let text_r = (card.right() - scale_px(12, dpi) - right_zone_w).max(text_l + 40);

                if let Some(tag) = right_tag {
                    let pill_h = scale_px(22, dpi);
                    let pill_w = scale_px(68, dpi);
                    let pill = BoxRect::new(
                        card.right() - scale_px(12, dpi) - pill_w,
                        card.y + (card.h - pill_h) / 2,
                        pill_w,
                        pill_h,
                    );
                    let ob = SelectObject(hdc, self.theme.brush_pill_active);
                    let op = SelectObject(hdc, self.theme.pen_border);
                    RoundRect(hdc, pill.x, pill.y, pill.right(), pill.bottom(), 6, 6);
                    SelectObject(hdc, ob);
                    SelectObject(hdc, op);

                    let old_f = SelectObject(hdc, self.theme.font_small);
                    SetTextColor(hdc, self.theme.accent_color);
                    let mut prc = to_win_rect(pill);
                    let tw = shell::to_wide_null(&tag);
                    DrawTextW(
                        hdc,
                        tw.as_ptr(),
                        (tw.len().saturating_sub(1)) as i32,
                        &mut prc,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    SelectObject(hdc, old_f);
                } else if !right_meta.is_empty() {
                    let old_f = SelectObject(hdc, self.theme.font_small);
                    SetTextColor(hdc, self.theme.col_text_muted);
                    let mut mrc = RECT {
                        left: text_r + scale_px(6, dpi),
                        top: card.y,
                        right: card.right() - scale_px(12, dpi),
                        bottom: card.bottom(),
                    };
                    let mw = shell::to_wide_null(&right_meta);
                    DrawTextW(
                        hdc,
                        mw.as_ptr(),
                        (mw.len().saturating_sub(1)) as i32,
                        &mut mrc,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                    SelectObject(hdc, old_f);
                }

                // Line 1: Title (14px) with `#60CDFF` matched keyword highlight
                let line1_rc = RECT {
                    left: text_l,
                    top: card.y + scale_px(6, dpi),
                    right: text_r,
                    bottom: card.y + scale_px(26, dpi),
                };
                let ranges = find_highlight_ranges(
                    &title,
                    &self.highlight_terms,
                    self.options.match_case,
                    self.options.match_diacritics,
                );
                draw_highlighted_line(
                    hdc,
                    line1_rc,
                    &title,
                    &ranges,
                    self.theme.font_flow_title,
                    self.theme.col_text_primary,
                    self.theme.accent_color,
                );

                // Line 2: Subtitle (12px muted)
                let mut line2_rc = RECT {
                    left: text_l,
                    top: card.y + scale_px(26, dpi),
                    right: text_r,
                    bottom: card.bottom() - scale_px(5, dpi),
                };
                let old_f = SelectObject(hdc, self.theme.font_small);
                SetTextColor(hdc, self.theme.col_text_muted);
                shell::with_wide_stack(&subtitle, |p, len| {
                    DrawTextW(
                        hdc,
                        p,
                        len,
                        &mut line2_rc,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                });
                SelectObject(hdc, old_f);
            }

            // Slim Fluent vertical scrollbar when `total > cap`
            if has_scroll {
                let track_top = area.y + pad_y;
                let track_h = (area.h - pad_y * 2).max(20);
                let thumb_h = ((cap as f64 / total as f64) * track_h as f64)
                    .round()
                    .clamp(scale_px(28, dpi) as f64, track_h as f64)
                    as i32;
                let max_off = (total - cap).max(1) as f64;
                let thumb_y = track_top
                    + ((cur_scroll as f64 / max_off) * (track_h - thumb_h) as f64).round()
                        as i32;
                let thumb_w = scale_px(if scroll_active { 6 } else { 4 }, dpi);
                let sx = area.right() - scale_px(4, dpi) - thumb_w;
                let ob = SelectObject(hdc, scroll_brush);
                let op = SelectObject(hdc, self.theme.pen_border);
                RoundRect(hdc, sx, thumb_y, sx + thumb_w, thumb_y + thumb_h, 4, 4);
                SelectObject(hdc, ob);
                SelectObject(hdc, op);
            }
            RestoreDC(hdc, saved_dc);
        }
    }
}

fn draw_flow_icon_btn(
    hdc: *mut c_void,
    rect: BoxRect,
    glyph: u16,
    hovered: bool,
    dpi: u32,
    theme: &ThemeResources,
) {
    let mut wr = to_win_rect(rect);
    let radius = scale_px(5, dpi);
    // SAFETY: `hdc` is a valid paint DC; GDI objects are restored.
    unsafe {
        if hovered {
            let ob = SelectObject(hdc, theme.brush_pill_hover);
            let op = SelectObject(hdc, theme.pen_border);
            RoundRect(hdc, wr.left, wr.top, wr.right, wr.bottom, radius, radius);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
        }
        let old_f = SelectObject(hdc, theme.font_icon);
        SetTextColor(
            hdc,
            if hovered {
                theme.col_text_primary
            } else {
                theme.col_text_muted
            },
        );
        let ch = [glyph];
        DrawTextW(
            hdc,
            ch.as_ptr(),
            1,
            &mut wr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old_f);
    }
}

fn draw_fluent_row_glyph(
    hdc: *mut c_void,
    x: i32,
    y: i32,
    size: i32,
    glyph: u16,
    theme: &ThemeResources,
) {
    let mut rc = RECT {
        left: x,
        top: y,
        right: x + size,
        bottom: y + size,
    };
    // SAFETY: `hdc` is a valid paint DC; GDI objects are restored.
    unsafe {
        let ob = SelectObject(hdc, theme.brush_pill_active);
        let op = SelectObject(hdc, theme.pen_border);
        RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, 8, 8);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);

        let old_f = SelectObject(hdc, theme.font_icon_lg);
        SetTextColor(hdc, theme.accent_color);
        let ch = [glyph];
        DrawTextW(
            hdc,
            ch.as_ptr(),
            1,
            &mut rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old_f);
    }
}

fn draw_highlighted_line(
    hdc: *mut c_void,
    rc: RECT,
    text: &str,
    ranges: &[(usize, usize)],
    font: *mut c_void,
    normal_col: u32,
    accent_col: u32,
) {
    // SAFETY: `hdc` is a valid paint DC; font is restored.
    unsafe {
        let old_f = SelectObject(hdc, font);
        if ranges.is_empty() {
            let mut trc = rc;
            SetTextColor(hdc, normal_col);
            let wide = shell::to_wide_null(text);
            DrawTextW(
                hdc,
                wide.as_ptr(),
                (wide.len().saturating_sub(1)) as i32,
                &mut trc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(hdc, old_f);
            return;
        }

        let mut x = rc.left;
        let max_x = rc.right;
        let mut cursor = 0usize;

        let draw_seg = |seg: &str, col: u32, x: &mut i32| {
            if seg.is_empty() || *x >= max_x {
                return;
            }
            shell::with_wide_stack(seg, |p, len| {
                if len == 0 {
                    return;
                }
                let mut sz: SIZE = mem::zeroed();
                GetTextExtentPoint32W(hdc, p, len, &mut sz);
                let mut s_rc = RECT {
                    left: *x,
                    top: rc.top,
                    right: max_x,
                    bottom: rc.bottom,
                };
                SetTextColor(hdc, col);
                let flags = if *x + sz.cx > max_x {
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS
                } else {
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX
                };
                DrawTextW(hdc, p, len, &mut s_rc, flags);
                *x += sz.cx;
            });
        };

        for &(s, e) in ranges {
            if s > cursor {
                draw_seg(&text[cursor..s], normal_col, &mut x);
            }
            draw_seg(&text[s..e], accent_col, &mut x);
            cursor = e;
        }
        if cursor < text.len() {
            draw_seg(&text[cursor..], normal_col, &mut x);
        }
        SelectObject(hdc, old_f);
    }
}

fn open_drive_dropdown(state: &mut AppState) {
    let mut items = vec![FluentMenuItem::item(
        IDM_SEARCH_DRIVE_ALL,
        tr("Tất cả ổ đĩa NTFS", "All NTFS drives"),
        "",
        state.options.drive_filter.is_none(),
    )];
    let drives_snapshot = state.scan_summary.lock().drives.clone();
    if !drives_snapshot.is_empty() {
        items.push(FluentMenuItem::separator());
        for label in drives_snapshot {
            if let Some(ch) = label.chars().next() {
                let upper = ch.to_ascii_uppercase();
                if upper.is_ascii_uppercase() {
                    items.push(FluentMenuItem::item(
                        IDM_SEARCH_DRIVE_BASE + (upper as u8 - b'A') as usize,
                        if is_en() {
                            format!("Search drive {upper}: only")
                        } else {
                            format!("Chỉ tìm ổ {upper}:")
                        },
                        "",
                        state.options.drive_filter == Some(upper),
                    ));
                }
            }
        }
    }
    if !state.settings.bookmarks.is_empty() || state.has_query_text {
        items.push(FluentMenuItem::separator());
        if state.has_query_text {
            items.push(FluentMenuItem::item(
                IDM_SEARCH_BOOKMARK_ADD,
                tr("Lưu truy vấn làm Bookmark...", "Save query as Bookmark..."),
                "",
                false,
            ));
        }
        for (i, (label, _)) in state.settings.bookmarks.iter().enumerate() {
            items.push(FluentMenuItem::item(
                IDM_SEARCH_BOOKMARK_BASE + i,
                format!("★ {label}"),
                "",
                false,
            ));
        }
    }

    let btn_rc = state.layout.drive_btn;
    let mut pt = POINT {
        x: btn_rc.x,
        y: btn_rc.bottom() + 4,
    };
    // SAFETY: Converting client coordinates to screen coordinates.
    unsafe {
        ClientToScreen(state.hwnd_main, &mut pt);
    }
    state.modal_open = true;
    let cmd = show_fluent_menu(
        state.hwnd_main,
        state.hinstance,
        pt.x,
        pt.y,
        state.dpi,
        &state.theme,
        &items,
        Some(to_win_rect(btn_rc)),
    );
    state.modal_open = false;
    if cmd != 0 {
        state.handle_command_id(cmd);
    }
}

fn show_row_context_menu(state: &mut AppState) {
    let pin_label = match state.selected_pinnable() {
        Some((_, ref target, _)) if state.settings.is_pinned(target) => tr("Bỏ ghim khỏi đầu danh sách", "Unpin from top"),
        _ => tr("Ghim lên đầu", "Pin to top"),
    };
    let in_pinned_list = !state.has_query_text
        && state.options.category == FilterCategory::All
        && state.selected_idx < state.settings.pinned_items.len()
        && state.settings.pinned_items.len() > 1;
    let is_recent_row = state
        .launcher_items
        .get(state.selected_idx)
        .is_some_and(|it| it.kind_tag == "Gần đây" || it.kind_tag == "Recent");

    let mut items = vec![
        FluentMenuItem::item(IDM_FILE_OPEN, tr("Mở", "Open"), "Enter", false),
        FluentMenuItem::item(IDM_PIN_TOGGLE, pin_label, "", false),
    ];
    if in_pinned_list {
        if state.selected_idx > 0 {
            items.push(FluentMenuItem::item(IDM_PIN_MOVE_UP, tr("Đưa ghim lên trên", "Move pin up"), "Alt+↑", false));
        }
        if state.selected_idx + 1 < state.settings.pinned_items.len() {
            items.push(FluentMenuItem::item(IDM_PIN_MOVE_DOWN, tr("Đưa ghim xuống dưới", "Move pin down"), "Alt+↓", false));
        }
    }
    if is_recent_row {
        items.push(FluentMenuItem::item(IDM_RECENT_REMOVE, tr("Xóa khỏi gần đây", "Remove from recent"), "", false));
    }
    items.extend([
        FluentMenuItem::item(IDM_FILE_OPEN_WITH, tr("Mở bằng...", "Open with..."), "", false),
        FluentMenuItem::item(IDM_FILE_REVEAL, tr("Mở thư mục chứa", "Open containing folder"), "Ctrl+Enter", false),
        FluentMenuItem::separator(),
        FluentMenuItem::item(IDM_EDIT_CUT_FILE, tr("Cắt tệp", "Cut"), "Ctrl+X", false),
        FluentMenuItem::item(IDM_EDIT_COPY_FILE, tr("Sao chép tệp", "Copy"), "Ctrl+C", false),
        FluentMenuItem::item(IDM_EDIT_COPY_PATH, tr("Sao chép đường dẫn", "Copy path"), "Ctrl+Shift+C", false),
        FluentMenuItem::item(IDM_EDIT_COPY_NAME, tr("Sao chép tên tệp", "Copy file name"), "", false),
        FluentMenuItem::separator(),
        FluentMenuItem::item(IDM_EDIT_RENAME, tr("Đổi tên...", "Rename..."), "F2", false),
        FluentMenuItem::danger(IDM_EDIT_DELETE_RECYCLE, tr("Xóa vào Thùng rác", "Move to Recycle Bin"), "Del"),
        FluentMenuItem::danger(IDM_EDIT_DELETE_PERM, tr("Xóa vĩnh viễn...", "Delete permanently..."), "Shift+Del"),
        FluentMenuItem::separator(),
        FluentMenuItem::item(IDM_VIEW_PREVIEW, tr("Khung xem trước", "Preview pane"), "Alt+P", state.settings.show_preview),
        FluentMenuItem::item(IDM_FILE_EXPORT, tr("Xuất kết quả (CSV / TXT)...", "Export results (CSV / TXT)..."), "Ctrl+S", false),
        FluentMenuItem::item(IDM_EDIT_PROPERTIES, tr("Thuộc tính", "Properties"), "Alt+Enter", false),
    ]);

    let mut pt: POINT = unsafe { mem::zeroed() };
    // SAFETY: Querying cursor screen position and ensuring owner foreground for reliable popup focus.
    unsafe {
        GetCursorPos(&mut pt);
        SetForegroundWindow(state.hwnd_main);
    }
    state.modal_open = true;
    let cmd = show_fluent_menu(
        state.hwnd_main,
        state.hinstance,
        pt.x,
        pt.y,
        state.dpi,
        &state.theme,
        &items,
        None,
    );
    state.modal_open = false;
    if cmd != 0 {
        state.handle_command_id(cmd);
    }
}

fn show_tray_menu(state: &mut AppState) {
    let items = [
        FluentMenuItem::item(1, tr("Mở RSearch", "Open RSearch"), "Alt+Space", false),
        FluentMenuItem::item(2, tr("Quét lại ổ đĩa", "Rescan drives"), "F5", false),
        FluentMenuItem::item(3, tr("Tùy chọn RSearch...", "RSearch Settings..."), "Ctrl+P", false),
        FluentMenuItem::separator(),
        FluentMenuItem::danger(4, tr("Thoát RSearch", "Quit RSearch"), "Ctrl+Q"),
    ];
    let mut pt: POINT = unsafe { mem::zeroed() };
    // SAFETY: Querying cursor screen position.
    unsafe {
        GetCursorPos(&mut pt);
        SetForegroundWindow(state.hwnd_main);
    }
    state.modal_open = true;
    let cmd = show_fluent_menu(
        state.hwnd_main,
        state.hinstance,
        pt.x,
        pt.y,
        state.dpi,
        &state.theme,
        &items,
        None,
    );
    state.modal_open = false;
    match cmd {
        1 => state.show_and_focus(),
        2 => state.handle_command_id(IDM_FILE_RESCAN),
        3 => {
            state.show_and_focus();
            state.handle_command_id(IDM_TOOLS_OPTIONS);
        }
        4 => state.quit_app(),
        _ => {}
    }
}

fn handle_shortcuts(state: &mut AppState, vk: u16) -> bool {
    let ctrl = is_key_down(VK_CONTROL);
    let shift = is_key_down(VK_SHIFT);
    let alt = is_key_down(VK_MENU);

    if alt && !ctrl && !shift && vk == 0x50 {
        state.handle_command_id(IDM_VIEW_PREVIEW);
        return true;
    }
    if vk == VK_TAB && !ctrl && !alt {
        return state.autocomplete_path_tab(shift);
    }
    if alt && !ctrl && !shift && (vk == VK_UP || vk == VK_DOWN) {
        if !state.has_query_text
            && state.options.category == FilterCategory::All
            && state.selected_idx < state.settings.pinned_items.len()
            && state.settings.pinned_items.len() > 1
        {
            state.handle_command_id(if vk == VK_UP {
                IDM_PIN_MOVE_UP
            } else {
                IDM_PIN_MOVE_DOWN
            });
        } else {
            state.navigate_history(vk == VK_UP);
        }
        return true;
    }
    if vk == VK_F3
        || (ctrl && !alt && !shift && vk == VK_SPACE)
        || (vk == VK_SPACE
            && !ctrl
            && !alt
            && !shift
            && state.browsing_results
            && state.selected_idx >= state.launcher_items.len()
            && state.selected_idx < state.total_rows())
    {
        state.handle_command_id(IDM_FILE_QUICKLOOK);
        return true;
    }
    if vk == VK_F5 {
        state.handle_command_id(IDM_FILE_RESCAN);
        return true;
    }
    if vk == VK_F2 {
        state.handle_command_id(IDM_EDIT_RENAME);
        return true;
    }
    if ctrl && shift && !alt && vk == 0x41 {
        state.select_all_file_rows();
        return true;
    }
    if ctrl && !shift && !alt {
        if vk == 0x41 && state.browsing_results {
            state.select_all_file_rows();
            return true;
        }
        match vk {
            0x50 => {
                state.handle_command_id(IDM_TOOLS_OPTIONS);
                return true;
            }
            0x53 => {
                state.handle_command_id(IDM_FILE_EXPORT);
                return true;
            }
            0x51 => {
                state.handle_command_id(IDM_FILE_QUIT);
                return true;
            }
            0x49 => {
                state.options.match_case = !state.options.match_case;
                state.settings.sync_from_options(state.options);
                state.settings.save();
                state.run_search();
                return true;
            }
            0x42 => {
                state.options.match_whole_word = !state.options.match_whole_word;
                state.settings.sync_from_options(state.options);
                state.settings.save();
                state.run_search();
                return true;
            }
            0x55 => {
                state.options.match_path = !state.options.match_path;
                state.settings.sync_from_options(state.options);
                state.settings.save();
                state.run_search();
                return true;
            }
            0x4D => {
                state.options.match_diacritics = !state.options.match_diacritics;
                state.settings.sync_from_options(state.options);
                state.settings.save();
                state.run_search();
                return true;
            }
            0x52 => {
                state.options.use_regex = !state.options.use_regex;
                state.set_toast(if state.options.use_regex {
                    "Chế độ Regex: BẬT (bấm Ctrl+R để tắt)"
                } else {
                    "Chế độ Regex: TẮT"
                });
                state.run_search();
                return true;
            }
            _ => {}
        }
    }
    if ctrl && shift && vk == 0x43 {
        state.handle_command_id(IDM_EDIT_COPY_PATH);
        return true;
    }
    if vk == VK_DELETE && ctrl {
        state.handle_command_id(if shift {
            IDM_EDIT_DELETE_PERM
        } else {
            IDM_EDIT_DELETE_RECYCLE
        });
        return true;
    }

    match vk {
        VK_DOWN => {
            if state.total_rows() > 0 {
                state.browsing_results = true;
                state.move_selection(state.selected_idx + 1);
            } else if !state.has_query_text {
                let mut items = state.build_pinned_and_recent_items();
                let from_pinned = !items.is_empty();
                if items.is_empty() {
                    items = search_slash_commands("/");
                }
                if !items.is_empty() {
                    state.launcher_items = items;
                    state.pinned_drawer_open = from_pinned;
                    state.total_matches = state.launcher_items.len();
                    state.selected_idx = 0;
                    state.scroll_offset = 0;
                    state.browsing_results = true;
                    state.relayout_window(false);
                }
            }
            true
        }
        VK_UP => {
            if state.total_rows() > 0 {
                state.browsing_results = true;
                state.move_selection(state.selected_idx.saturating_sub(1));
            }
            true
        }
        VK_NEXT => {
            if state.total_rows() > 0 {
                state.browsing_results = true;
                let step = state.max_rows();
                state.move_selection(state.selected_idx + step);
            }
            true
        }
        VK_PRIOR => {
            if state.total_rows() > 0 {
                state.browsing_results = true;
                let step = state.max_rows();
                state.move_selection(state.selected_idx.saturating_sub(step));
            }
            true
        }
        VK_RETURN => {
            if shift && !alt && !ctrl {
                let q = state.get_query_text();
                if !q.trim().is_empty() {
                    state.record_current_query();
                    shell::open_file(&launcher::google_search_url(&q));
                    state.hide_to_tray();
                    return true;
                }
            }
            if alt {
                state.handle_command_id(IDM_EDIT_PROPERTIES);
            } else if ctrl {
                state.handle_command_id(IDM_FILE_REVEAL);
            } else {
                state.handle_command_id(IDM_FILE_OPEN);
            }
            true
        }
        VK_ESCAPE => {
            if state.has_query_text {
                state.clear_query();
            } else {
                state.hide_to_tray();
            }
            true
        }
        _ => false,
    }
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` holds our `AppState` pointer while window lives.
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState };
    if state_ptr.is_null() {
        // SAFETY: Default proc fallback.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: Exclusively accessed on the UI thread.
    let state = unsafe { &mut *state_ptr };
    let orig = state.orig_edit_proc;

    if msg == WM_CHAR && wparam == 0x09 {
        // Swallow Tab character so the single-line EDIT box never plays an error beep.
        return 0;
    }
    if msg == WM_CHAR && wparam == 0x20 && state.browsing_results {
        // Swallow spacebar character when Space was used to trigger QuickLook while browsing results.
        return 0;
    }
    if msg == WM_MOUSEWHEEL {
        let delta = ((wparam >> 16) & 0xFFFF) as i16;
        state.scroll_by(if delta > 0 { -2 } else { 2 });
        return 0;
    }
    if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) && handle_shortcuts(state, wparam as u16) {
        return 0;
    }
    // SAFETY: Forwarding unhandled messages to original edit control WndProc.
    unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` holds our `Box<AppState>` pointer once initialized.
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState };
    if state_ptr.is_null() {
        // SAFETY: Default handling before `AppState` is attached.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: `state_ptr` is accessed exclusively on the UI thread.
    let state = unsafe { &mut *state_ptr };

    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            state.paint();
            0
        }
        WM_ACTIVATE => {
            let active_state = (wparam & 0xFFFF) as u32;
            let suppressed = state
                .suppress_hide_until
                .is_some_and(|until| Instant::now() < until);
            if active_state == WA_INACTIVE
                && !state.modal_open
                && !suppressed
                && !state.exiting
                && state.settings.run_in_background
                && !state.settings.always_on_top
            {
                state.hide_to_tray();
            }
            0
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam & 0xFFFF) as u32;
            if new_dpi >= 96 && new_dpi != state.dpi {
                state.dpi = new_dpi;
                state.theme = ThemeResources::new(
                    new_dpi,
                    state.settings.font_delta,
                    state.settings.accent_preset,
                    state.settings.custom_accent,
                    state.settings.theme_mode,
                );
                // SAFETY: Updating edit font on DPI change.
                unsafe {
                    SendMessageW(
                        state.hwnd_edit,
                        WM_SETFONT,
                        state.theme.font_flow_search as WPARAM,
                        1,
                    );
                }
                state.relayout_window(false);
            }
            0
        }
        WM_NCHITTEST => {
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            // SAFETY: `RECT` is a POD C struct; querying screen bounds of `hwnd`.
            let mut wr: RECT = unsafe { mem::zeroed() };
            if unsafe { GetWindowRect(hwnd, &mut wr) } != 0 {
                let grip = scale_px(6, state.dpi).max(6);
                let on_l = sx < wr.left + grip;
                let on_r = sx >= wr.right - grip;
                let on_b = state.is_expanded() && sy >= wr.bottom - grip;
                if on_b && on_l {
                    return HTBOTTOMLEFT as LRESULT;
                }
                if on_b && on_r {
                    return HTBOTTOMRIGHT as LRESULT;
                }
                if on_l {
                    return HTLEFT as LRESULT;
                }
                if on_r {
                    return HTRIGHT as LRESULT;
                }
                if on_b {
                    return HTBOTTOM as LRESULT;
                }
            }
            HTCLIENT as LRESULT
        }
        WM_GETMINMAXINFO => {
            if lparam != 0 {
                // SAFETY: `lparam` points to Windows-provided `MINMAXINFO`.
                let mmi = unsafe { &mut *(lparam as *mut MINMAXINFO) };
                mmi.ptMinTrackSize.x = scale_px(480, state.dpi);
                mmi.ptMaxTrackSize.x = scale_px(1440, state.dpi);
                mmi.ptMinTrackSize.y = if state.is_expanded() {
                    scale_px(180, state.dpi)
                } else {
                    scale_px(54, state.dpi)
                };
                // SAFETY: Querying primary screen height for safe upper resize bound.
                let scr_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
                mmi.ptMaxTrackSize.y = (scr_h - 80).max(scale_px(400, state.dpi));
            }
            0
        }
        WM_ENTERSIZEMOVE => {
            state.user_resizing = true;
            0
        }
        WM_SIZE => {
            if state.user_resizing {
                let new_w = (lparam & 0xFFFF) as i16 as i32;
                let new_h = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                if new_w > 0 {
                    let eff_dpi = state.dpi.clamp(96, 384) as i64;
                    let base_total_w = ((new_w as i64 * 96 + eff_dpi / 2) / eff_dpi) as i32;
                    state.settings.search_width = base_total_w.clamp(480, 1440);
                }
                if state.is_expanded() && new_h > 0 && state.layout.row_height > 0 {
                    let chrome_h = state.layout.search_band.h
                        + state.layout.filter_band.h
                        + state.layout.footer_band.h
                        + scale_px(12, state.dpi);
                    let avail = (new_h - chrome_h).max(state.layout.row_height);
                    let rows = (avail / state.layout.row_height) as usize;
                    state.settings.max_visible_rows = rows.clamp(4, 20);
                }
                let mut next = compute_flow_layout(state.dpi, state.layout_flags());
                if new_w > 0 && new_h > 0 {
                    next.total_w = new_w;
                    next.total_h = new_h;
                    if state.is_expanded() {
                        next.footer_band.y = (new_h - next.footer_band.h).max(next.results_area.y);
                        next.footer_band.w = new_w;
                        let avail_h = (next.footer_band.y - next.results_area.y).max(0);
                        next.results_area.h = avail_h;
                        next.preview_pane.h = avail_h;
                    }
                }
                state.layout = next;
                let e = state.layout.search_edit;
                // SAFETY: Updating child `EDIT` control bounds during live edge resize.
                unsafe {
                    MoveWindow(state.hwnd_edit, e.x, e.y, e.w, e.h, 1);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_EXITSIZEMOVE => {
            if state.user_resizing {
                state.user_resizing = false;
                state.relayout_window(false);
                state.settings.save();
            }
            0
        }
        WM_MOUSEMOVE => {
            if !state.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: `tme` has `cbSize` properly initialized.
                unsafe {
                    TrackMouseEvent(&mut tme);
                }
                state.tracking_mouse = true;
            }
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;

            if state.preview_resizing {
                let dpi = state.dpi;
                let min_pw = scale_px(180, dpi);
                let max_pw = (state.layout.total_w - scale_px(260, dpi)).max(min_pw);
                let new_pw_px = (state.layout.total_w - x).clamp(min_pw, max_pw);
                let base_pw = ((new_pw_px as f64 * 96.0) / dpi as f64).round() as i32;
                if base_pw != state.settings.preview_width {
                    state.settings.preview_width = base_pw.clamp(180, 720);
                    state.layout = compute_flow_layout(dpi, state.layout_flags());
                    state.invalidate();
                    // SAFETY: Committing live Preview splitter resize immediately for 0-lag dragging.
                    unsafe {
                        UpdateWindow(hwnd);
                    }
                }
                return 0;
            }
            if state.scrollbar_dragging {
                state.scroll_to_track_y(y);
                return 0;
            }

            // Start native Shell Drag & Drop if user drags a file row > 6px (supports multi-select!)
            if let Some((row, sx, sy)) = state.drag_start {
                if (x - sx).abs() > 6 || (y - sy).abs() > 6 {
                    state.drag_start = None;
                    state.collapse_multi_on_up = None;
                    let items = state.collect_selected_file_rows(row);
                    if !items.is_empty() {
                        let paths: Vec<String> = items.into_iter().map(|(_, _, p)| p).collect();
                        state.modal_open = true;
                        drag::start_files_drag(hwnd, &paths);
                        state.modal_open = false;
                    }
                    return 0;
                }
            }

            let next = state.hit_test(x, y);
            if next != state.hover {
                state.hover = next;
                state.invalidate();
            }
            0
        }
        WM_MOUSELEAVE => {
            state.tracking_mouse = false;
            state.drag_start = None;
            if state.hover != HoverTarget::None {
                state.hover = HoverTarget::None;
                state.invalidate();
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16 as i32;
            if (delta > 0 && state.wheel_accum < 0) || (delta < 0 && state.wheel_accum > 0) {
                state.wheel_accum = 0;
            }
            state.wheel_accum += delta;
            let steps = -(state.wheel_accum / 60);
            if steps != 0 {
                state.wheel_accum %= 60;
                state.scroll_by(steps);
            }
            0
        }
        WM_SETCURSOR => {
            let hit_code = (lparam & 0xFFFF) as u16;
            if hit_code == 1 && (state.preview_resizing || state.hover == HoverTarget::PreviewSplitter) {
                // SAFETY: Horizontal resize cursor for draggable Preview Pane splitter.
                unsafe {
                    SetCursor(LoadCursorW(ptr::null_mut(), IDC_SIZEWE));
                }
                return 1;
            }
            if hit_code == 1 && state.hover != HoverTarget::None {
                // SAFETY: Hand cursor for interactive Flow Launcher elements.
                unsafe {
                    SetCursor(LoadCursorW(ptr::null_mut(), IDC_HAND));
                }
                return 1;
            }
            // SAFETY: Default cursor.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            match state.hit_test(x, y) {
                HoverTarget::SearchIcon => state.toggle_pinned_drawer(),
                HoverTarget::Clear => state.clear_query(),
                HoverTarget::Drive => open_drive_dropdown(state),
                HoverTarget::Settings => state.handle_command_id(IDM_TOOLS_OPTIONS),
                HoverTarget::Category(i) => {
                    let (_, _, cat) = CATEGORIES[i];
                    if state.options.category != cat {
                        if state.anim_tab_bar.is_none() {
                            state.anim_tab_bar = state.target_tab_bar();
                        }
                        state.options.category = cat;
                        state.start_ui_anim();
                        state.run_search();
                    }
                }
                HoverTarget::PreviewSplitter => {
                    state.preview_resizing = true;
                    // SAFETY: Capturing mouse while dragging the Preview Pane vertical splitter.
                    unsafe {
                        SetCapture(hwnd);
                    }
                    state.invalidate();
                }
                HoverTarget::Scrollbar => {
                    state.scrollbar_dragging = true;
                    // SAFETY: Capturing mouse while dragging the vertical scrollbar thumb.
                    unsafe {
                        SetCapture(hwnd);
                    }
                    state.scroll_to_track_y(y);
                }
                HoverTarget::Row(row) => {
                    let ctrl = is_key_down(VK_CONTROL);
                    let shift = is_key_down(VK_SHIFT);
                    if ctrl {
                        state.toggle_multi_select(row);
                    } else if shift {
                        state.range_multi_select(row);
                    } else {
                        state.browsing_results = true;
                        if state.selected_rows.len() <= 1 || !state.is_row_selected(row) {
                            state.collapse_multi_on_up = None;
                            state.clear_multi_select();
                            state.selection_anchor = Some(row);
                            state.move_selection(row);
                        } else {
                            // Keep multi-select intact in case user drags all selected files;
                            // collapse to single-select on mouse-up if they don't drag.
                            state.collapse_multi_on_up = Some(row);
                            state.selected_idx = row;
                            state.refresh_selection_details(row);
                            state.invalidate();
                        }
                        if row < state.launcher_items.len()
                            && matches!(
                                state.launcher_items[row].action,
                                LauncherAction::FillQuery(_)
                                    | LauncherAction::OpenOptions
                                    | LauncherAction::RunSystem(_)
                            )
                        {
                            state.collapse_multi_on_up = None;
                            state.handle_row_action(IDM_FILE_OPEN);
                        } else {
                            state.drag_start = Some((row, x, y));
                        }
                    }
                }
                HoverTarget::None => {
                    // Drag floating Flow Launcher bar by grabbing empty header area
                    if point_in_rect(x, y, state.layout.search_band) {
                        // SAFETY: Standard Win32 borderless window drag via `HTCAPTION`.
                        unsafe {
                            ReleaseCapture();
                            SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                        }
                    }
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let pending_click = state.drag_start.take();
            let pending_collapse = state.collapse_multi_on_up.take();
            if state.preview_resizing {
                state.preview_resizing = false;
                // SAFETY: Releasing mouse capture taken during Preview splitter drag.
                unsafe {
                    ReleaseCapture();
                }
                state.settings.save();
                state.invalidate();
            } else if state.scrollbar_dragging {
                state.scrollbar_dragging = false;
                // SAFETY: Releasing mouse capture taken during scrollbar drag.
                unsafe {
                    ReleaseCapture();
                }
                state.invalidate();
            } else if let Some(row) = pending_collapse {
                state.clear_multi_select();
                state.selection_anchor = Some(row);
                state.move_selection(row);
            } else if let Some((row, _, _)) = pending_click {
                if state.should_single_click_open(row) {
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    if state.hit_test(x, y) == HoverTarget::Row(row) {
                        state.move_selection(row);
                        state.handle_row_action(IDM_FILE_OPEN);
                    }
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            if state.preview_resizing {
                state.preview_resizing = false;
                state.settings.save();
                state.invalidate();
            }
            if state.scrollbar_dragging {
                state.scrollbar_dragging = false;
                state.invalidate();
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            match state.hit_test(x, y) {
                // Treat rapid clicks on toolbar controls as immediate clicks (never swallow 2nd click).
                HoverTarget::SearchIcon => state.toggle_pinned_drawer(),
                HoverTarget::Clear => state.clear_query(),
                HoverTarget::Drive => open_drive_dropdown(state),
                HoverTarget::Settings => state.handle_command_id(IDM_TOOLS_OPTIONS),
                HoverTarget::Category(i) => {
                    let (_, _, cat) = CATEGORIES[i];
                    if state.options.category != cat {
                        if state.anim_tab_bar.is_none() {
                            state.anim_tab_bar = state.target_tab_bar();
                        }
                        state.options.category = cat;
                        state.start_ui_anim();
                        state.run_search();
                    }
                }
                HoverTarget::PreviewSplitter => {
                    // Double-clicking the splitter resets Preview Pane width back to automatic (~38%).
                    state.settings.preview_width = 0;
                    state.settings.save();
                    state.layout = compute_flow_layout(state.dpi, state.layout_flags());
                    state.invalidate();
                }
                HoverTarget::Row(row) => {
                    if is_key_down(VK_CONTROL) {
                        state.toggle_multi_select(row);
                    } else if is_key_down(VK_SHIFT) {
                        state.range_multi_select(row);
                    } else if !state.should_single_click_open(row) {
                        state.move_selection(row);
                        state.handle_row_action(IDM_FILE_OPEN);
                    }
                }
                _ => {}
            }
            0
        }
        WM_RBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if let HoverTarget::Row(row) = state.hit_test(x, y) {
                if state.selected_rows.len() <= 1 || !state.is_row_selected(row) {
                    state.clear_multi_select();
                    state.selection_anchor = Some(row);
                    state.move_selection(row);
                } else {
                    state.selected_idx = row;
                    state.invalidate();
                }
                show_row_context_menu(state);
            }
            0
        }
        WM_HOTKEY => {
            if wparam as i32 == HOTKEY_ALT_SPACE_ID {
                // SAFETY: `hwnd` is valid.
                let visible = unsafe { IsWindowVisible(hwnd) != 0 };
                if visible {
                    state.hide_to_tray();
                } else {
                    state.show_and_focus();
                }
            }
            0
        }
        WM_APP_TRAY => {
            let tray_msg = (lparam & 0xFFFF) as u32;
            match tray_msg {
                WM_LBUTTONUP if state.settings.single_click_tray => state.show_and_focus(),
                WM_LBUTTONDBLCLK if !state.settings.single_click_tray => state.show_and_focus(),
                WM_RBUTTONUP => show_tray_menu(state),
                _ => {}
            }
            0
        }
        WM_APP_SCAN_DONE => {
            if let Some(selected_drive) = state.options.drive_filter {
                let still_present = state.scan_summary.lock().drives.iter().any(|label| {
                    label
                        .chars()
                        .next()
                        .is_some_and(|c| c.eq_ignore_ascii_case(&selected_drive))
                });
                if !still_present {
                    state.options.drive_filter = None;
                    state.toast_message = Some(if is_en() {
                        format!("Drive {selected_drive}: disconnected — switched to All drives")
                    } else {
                        format!("Ổ {selected_drive}: đã ngắt kết nối — chuyển về Tất cả ổ")
                    });
                }
            }
            if state.is_expanded() {
                state.run_search();
            } else {
                state.invalidate();
            }
            // SAFETY: Trim cold index pages 4s after scan finishes even if window stays open.
            unsafe {
                SetTimer(hwnd, TIMER_IDLE_TRIM, 4_000, None);
            }
            0
        }
        WM_APP_RESCAN => {
            state.start_background_scan();
            0
        }
        WM_APP_SEARCH_DONE => {
            state.apply_async_search_result();
            // SAFETY: Trim cold index pages 4s after search settles while keeping active UI responsive.
            unsafe {
                SetTimer(hwnd, TIMER_IDLE_TRIM, 4_000, None);
            }
            0
        }
        WM_APP_PREVIEW_DONE => {
            state.apply_async_preview_result();
            0
        }
        WM_APP_SHOW_SELF => {
            state.show_and_focus();
            0
        }
        WM_APP_UPDATE_FOUND => {
            let found = state.pending_update.lock().take();
            if let Some(info) = found {
                let tag = info.tag_name.clone();
                state.available_update = Some(info);
                state.set_toast(if is_en() {
                    format!("Update {tag} available — open Settings → About to update")
                } else {
                    format!("Có bản cập nhật mới {tag} — mở Cài đặt → Thông tin để cập nhật")
                });
            }
            0
        }
        WM_COPYDATA => {
            if lparam != 0 {
                // SAFETY: `lparam` points to `COPYDATASTRUCT` sent by a second `RSearch.exe --folder` invocation.
                let cds = unsafe { &*(lparam as *const COPYDATASTRUCT) };
                if cds.dwData == COPYDATA_FOLDER_SCOPE && !cds.lpData.is_null() && cds.cbData > 0 {
                    // SAFETY: `lpData` holds `cbData` UTF-8 bytes from the sender.
                    let bytes = unsafe {
                        std::slice::from_raw_parts(cds.lpData.cast::<u8>(), cds.cbData as usize)
                    };
                    if let Ok(folder) = std::str::from_utf8(bytes) {
                        let q = format_folder_scope_query(folder);
                        state.show_and_focus();
                        state.set_query_text(&q);
                        return 1;
                    }
                }
            }
            0
        }
        WM_SETTINGCHANGE => {
            if state.settings.theme_mode == 2 {
                let want_light = resolve_is_light(2);
                if want_light != state.theme.is_light {
                    state.theme = ThemeResources::new(
                        state.dpi,
                        state.settings.font_delta,
                        state.settings.accent_preset,
                        state.settings.custom_accent,
                        state.settings.theme_mode,
                    );
                    // SAFETY: Updating edit box font and DWM backdrop when Windows switches Light/Dark mode.
                    unsafe {
                        SendMessageW(
                            state.hwnd_edit,
                            WM_SETFONT,
                            state.theme.font_flow_search as WPARAM,
                            1,
                        );
                    }
                    let border_col = if state.settings.show_search_border {
                        state.theme.accent_color
                    } else {
                        state.theme.col_border
                    };
                    apply_dwm_flow_chrome(
                        state.hwnd_main,
                        state.settings.acrylic_backdrop,
                        state.settings.window_opacity,
                        border_col,
                        state.theme.is_light,
                    );
                    state.invalidate();
                }
            }
            0
        }
        WM_DEVICECHANGE => {
            if (wparam == DBT_DEVICEARRIVAL || wparam == DBT_DEVICEREMOVECOMPLETE) && lparam != 0 {
                // SAFETY: `lparam` points to `DEV_BROADCAST_HDR` for volume arrival/removal.
                let hdr = unsafe { &*(lparam as *const DevBroadcastHdr) };
                if hdr.dbch_devicetype == DBT_DEVTYP_VOLUME {
                    state.start_background_scan();
                }
            }
            1
        }
        WM_TIMER => {
            if wparam == TIMER_SEARCH_DEBOUNCE {
                state.run_search();
            } else if wparam == TIMER_IDLE_TRIM {
                // One-shot working-set trim once idle (2.5s after hide or 4s after search/scan),
                // then kill timer completely so hidden tray state has 0 periodic wakeups & 0% CPU.
                // SAFETY: Validating visibility before trimming and stopping one-shot timer.
                unsafe {
                    if IsWindowVisible(hwnd) == 0 || !state.search_loading {
                        shell::trim_working_set();
                    }
                    KillTimer(hwnd, TIMER_IDLE_TRIM);
                }
            } else if wparam == TIMER_LOAD_BAR {
                if state.search_loading {
                    state.load_bar_phase = (state.load_bar_phase + 0.045) % 1.0;
                    state.invalidate_load_bar();
                } else if let Some(t0) = state.load_bar_done_at {
                    if t0.elapsed() >= Duration::from_millis(200) {
                        state.load_bar_done_at = None;
                        // SAFETY: Stopping load bar timer once finish sweep completes (0% idle CPU).
                        unsafe {
                            KillTimer(hwnd, TIMER_LOAD_BAR);
                        }
                    }
                    state.invalidate_load_bar();
                } else {
                    // SAFETY: Stopping stale load bar timer.
                    unsafe {
                        KillTimer(hwnd, TIMER_LOAD_BAR);
                    }
                }
            }
            0
        }
        WM_COMMAND => {
            let ctrl_id = (wparam & 0xFFFF) as isize;
            let notify = ((wparam >> 16) & 0xFFFF) as u32;
            if ctrl_id == IDC_SEARCH_EDIT && notify == EN_CHANGE {
                state.browsing_results = false;
                if !state.suppress_history_reset {
                    state.history_cursor = None;
                }
                if !state.suppress_tab_reset {
                    state.tab_complete = None;
                }
                state.has_query_text = !state.get_query_text().is_empty();
                state.schedule_debounced_search();
                return 0;
            }
            0
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as *mut c_void;
            // SAFETY: Seamless themed Flow Launcher search input background.
            unsafe {
                SetTextColor(hdc, state.theme.col_text_primary);
                SetBkColor(hdc, state.theme.col_header);
            }
            state.theme.brush_header as LRESULT
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if handle_shortcuts(state, wparam as u16) {
                return 0;
            }
            // SAFETY: Forward unhandled keys.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            if state.exiting || !state.settings.run_in_background {
                state.quit_app();
            } else {
                state.hide_to_tray();
            }
            0
        }
        WM_DESTROY => {
            if state.tray_visible {
                remove_tray_icon(hwnd);
            }
            // SAFETY: Unregister global hotkey and exit message loop.
            unsafe {
                UnregisterHotKey(hwnd, HOTKEY_ALT_SPACE_ID);
                PostQuitMessage(0);
            }
            0
        }
        WM_NCDESTROY => {
            // SAFETY: Detach and drop `Box<AppState>` once on window destruction.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(state_ptr));
            }
            0
        }
        _ => {
            // SAFETY: Forward remaining messages.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn format_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

fn point_in_rect(x: i32, y: i32, r: BoxRect) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

fn is_key_down(vk: u16) -> bool {
    // SAFETY: `GetKeyState` has no memory preconditions.
    unsafe { (GetKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn load_app_icon(hinstance: HINSTANCE, small: bool) -> *mut c_void {
    // SAFETY: Loading exact-size embedded icon ID 101.
    unsafe {
        let (cx, cy) = if small {
            (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON))
        } else {
            (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON))
        };
        let exact = LoadImageW(
            hinstance,
            101 as *const u16,
            IMAGE_ICON,
            cx,
            cy,
            LR_DEFAULTCOLOR | LR_SHARED,
        );
        if !exact.is_null() {
            exact
        } else {
            LoadIconW(ptr::null_mut(), IDI_APPLICATION)
        }
    }
}

fn allow_uipi_ime_messages(hwnd: HWND) {
    const MSGS: [u32; 12] = [
        WM_KEYDOWN,
        WM_KEYUP,
        WM_SYSKEYDOWN,
        WM_SYSKEYUP,
        WM_CHAR,
        WM_UNICHAR,
        WM_IME_STARTCOMPOSITION,
        WM_IME_COMPOSITION,
        WM_IME_ENDCOMPOSITION,
        WM_IME_CHAR,
        WM_PASTE,
        WM_COPYDATA,
    ];
    for msg in MSGS {
        // SAFETY: `hwnd` is a valid window handle.
        unsafe {
            ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, ptr::null_mut());
        }
    }
}

fn add_tray_icon(hwnd: HWND, hinstance: HINSTANCE) {
    // SAFETY: `NOTIFYICONDATAW` is a POD C struct.
    let mut nid: NOTIFYICONDATAW = unsafe { mem::zeroed() };
    nid.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_UID;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_APP_TRAY;
    nid.hIcon = load_app_icon(hinstance, true);
    let tip = shell::to_wide_null("RSearch (Alt+Space)");
    let copy_len = tip.len().min(nid.szTip.len());
    nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
    // SAFETY: `nid` is initialized with `cbSize`.
    unsafe {
        Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn remove_tray_icon(hwnd: HWND) {
    // SAFETY: `NOTIFYICONDATAW` is a POD C struct.
    let mut nid: NOTIFYICONDATAW = unsafe { mem::zeroed() };
    nid.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_UID;
    // SAFETY: Removing registered tray icon.
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn extract_highlight_terms(query: &str, use_regex: bool) -> Vec<String> {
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
fn extract_content_term(query: &str) -> Option<String> {
    let mut in_quotes = false;
    let mut cur = String::new();
    let mut tokens = Vec::new();
    for ch in query.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortMode {
    DateDesc,
    SizeDesc,
    NameAsc,
}

/// Parses optional `sort:dm` / `sort:size` / `sort:name` directive from a query string.
fn parse_sort_mode(query: &str) -> Option<SortMode> {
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

/// Returns `(left, top, width, height)` of the monitor work area containing the mouse cursor.
fn active_cursor_monitor_work_area() -> (i32, i32, i32, i32) {
    // SAFETY: Querying cursor screen position and nearest monitor work area (`MONITORINFO`).
    unsafe {
        let mut pt: POINT = mem::zeroed();
        if GetCursorPos(&mut pt) != 0 {
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            if !hmon.is_null() {
                let mut mi: MONITORINFO = mem::zeroed();
                mi.cbSize = mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(hmon, &mut mi) != 0 {
                    let w = mi.rcWork;
                    return (w.left, w.top, (w.right - w.left).max(640), (w.bottom - w.top).max(480));
                }
            }
        }
        (0, 0, GetSystemMetrics(SM_CXSCREEN).max(640), GetSystemMetrics(SM_CYSCREEN).max(480))
    }
}

fn find_highlight_ranges(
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
            if match_case { ch.to_string() } else { ch.to_lowercase().to_string() }
        } else {
            let f = fold_diacritics(&ch.to_string());
            if match_case { f } else { f.to_lowercase() }
        };
        for nc in norm_str.chars() {
            folded_chars.push(nc);
            byte_spans.push((byte_idx, end_byte));
        }
    }
    let mut raw: Vec<(usize, usize)> = Vec::new();
    for term in terms {
        let norm_term = if match_diacritics {
            if match_case { term.clone() } else { term.to_lowercase() }
        } else {
            let f = fold_diacritics(term);
            if match_case { f } else { f.to_lowercase() }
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

fn index_cache_path() -> Option<PathBuf> {
    let local = env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("RSearch").join("index.bin"))
}

fn register_app_hotkey(hwnd: HWND, mods: u32, vk: u32) -> bool {
    const MOD_NOREPEAT: u32 = 0x4000;
    // SAFETY: Re-registering our single global hotkey ID on valid `hwnd`.
    unsafe {
        UnregisterHotKey(hwnd, HOTKEY_ALT_SPACE_ID);
        RegisterHotKey(hwnd, HOTKEY_ALT_SPACE_ID, mods | MOD_NOREPEAT, vk) != 0
    }
}

fn format_folder_scope_query(folder: &str) -> String {
    let trimmed = folder.trim().trim_matches('"');
    if trimmed.ends_with('\\') {
        format!("path:\"{trimmed}\" ")
    } else {
        format!("path:\"{trimmed}\\\" ")
    }
}

fn extract_folder_arg() -> Option<String> {
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--folder" {
            return args.next();
        }
    }
    None
}

fn main() {
    if service::handle_cli_service_args() {
        return;
    }
    fastfind_core::configure_search_threads(4);

    let initial_folder = extract_folder_arg();
    let start_hidden = initial_folder.is_none()
        && env::args()
            .skip(1)
            .any(|a| a == "--background" || a == "--minimized");

    // Single-instance guard: if RSearch GUI is already running, summon it (and pass `--folder` if set).
    let mutex_name = shell::to_wide_null("Local\\RSearchSingleInstanceV1");
    // SAFETY: Creating a named mutex owned by this process; closed automatically at exit.
    let single_mutex = unsafe { CreateMutexW(ptr::null(), 0, mutex_name.as_ptr()) };
    // SAFETY: Checking `ERROR_ALREADY_EXISTS` immediately after `CreateMutexW`.
    if !single_mutex.is_null() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let cls = shell::to_wide_null("RSearchFlowPaletteWindow");
        // SAFETY: Finding existing RSearch palette window and forwarding activation / folder scope.
        unsafe {
            let existing = FindWindowW(cls.as_ptr(), ptr::null());
            if !existing.is_null() {
                if let Some(ref folder) = initial_folder {
                    let bytes = folder.as_bytes();
                    let cds = COPYDATASTRUCT {
                        dwData: COPYDATA_FOLDER_SCOPE,
                        cbData: bytes.len() as u32,
                        lpData: bytes.as_ptr() as *mut c_void,
                    };
                    SendMessageW(existing, WM_COPYDATA, 0, ptr::addr_of!(cds) as LPARAM);
                } else if !start_hidden {
                    PostMessageW(existing, WM_APP_SHOW_SELF, 0, 0);
                }
            }
            CloseHandle(single_mutex);
        }
        return;
    }

    enable_per_monitor_dpi();
    let _ole = drag::OleGuard::init();
    enable_app_dark_mode();

    // SAFETY: Returns current executable's `HINSTANCE`.
    let hinstance: HINSTANCE = unsafe { GetModuleHandleW(ptr::null()) };
    let class_name = shell::to_wide_null("RSearchFlowPaletteWindow");

    // SAFETY: `WNDCLASSEXW` is a POD C struct.
    let mut wc: WNDCLASSEXW = unsafe { mem::zeroed() };
    wc.cbSize = mem::size_of::<WNDCLASSEXW>() as u32;
    wc.style = CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS | CS_DROPSHADOW;
    wc.lpfnWndProc = Some(main_wnd_proc);
    wc.hInstance = hinstance;
    // SAFETY: Standard arrow cursor.
    wc.hCursor = unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) };
    wc.hIcon = load_app_icon(hinstance, false);
    wc.hIconSm = load_app_icon(hinstance, true);
    wc.lpszClassName = class_name.as_ptr();

    // SAFETY: Registering floating Flow Launcher window class.
    if unsafe { RegisterClassExW(&wc) } == 0 {
        return;
    }

    let settings = AppSettings::load();
    set_lang(Lang::from_u8(settings.language));
    let initial_layout = compute_flow_layout(96, LayoutFlags::default());
    let title = shell::to_wide_null("RSearch");

    let main_style = if start_hidden {
        WS_POPUP | WS_CLIPCHILDREN
    } else {
        WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN
    };
    // SAFETY: Creating frameless topmost Flow Launcher floating palette (`WS_POPUP | WS_CLIPCHILDREN`).
    let hwnd_main = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            title.as_ptr(),
            main_style,
            0,
            0,
            initial_layout.total_w,
            initial_layout.total_h,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        )
    };
    if hwnd_main.is_null() {
        return;
    }

    allow_uipi_ime_messages(hwnd_main);

    // SAFETY: Querying monitor DPI for valid `hwnd_main`.
    let dpi = unsafe { GetDpiForWindow(hwnd_main) }.max(96);
    let theme = ThemeResources::new(
        dpi,
        settings.font_delta,
        settings.accent_preset,
        settings.custom_accent,
        settings.theme_mode,
    );
    let init_border = if settings.show_search_border {
        theme.accent_color
    } else {
        theme.col_border
    };
    apply_dwm_flow_chrome(
        hwnd_main,
        settings.acrylic_backdrop,
        settings.window_opacity,
        init_border,
        theme.is_light,
    );
    let icons = SystemIconCache::new();
    let layout = compute_flow_layout(dpi, LayoutFlags::default());

    let edit_cls = shell::to_wide_null("EDIT");
    let empty = [0u16];
    // SAFETY: Creating large borderless Flow Launcher search input control.
    let hwnd_edit = unsafe {
        CreateWindowExW(
            0,
            edit_cls.as_ptr(),
            empty.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            layout.search_edit.x,
            layout.search_edit.y,
            layout.search_edit.w,
            layout.search_edit.h,
            hwnd_main,
            IDC_SEARCH_EDIT as HMENU,
            hinstance,
            ptr::null(),
        )
    };
    let cue = shell::to_wide_null(tr("Tìm kiếm... (gõ /)", "Search... (type /)"));
    allow_uipi_ime_messages(hwnd_edit);
    // SAFETY: Setting large 20px font and cue banner.
    unsafe {
        SendMessageW(hwnd_edit, WM_SETFONT, theme.font_flow_search as WPARAM, 1);
        SendMessageW(hwnd_edit, EM_SETCUEBANNER, 1, cue.as_ptr() as LPARAM);
    }

    // SAFETY: Subclassing search edit control.
    let orig_proc_raw = unsafe {
        SetWindowLongPtrW(
            hwnd_edit,
            GWLP_WNDPROC,
            edit_subclass_proc as *const () as isize,
        )
    };
    // SAFETY: Previous WndProc returned by `SetWindowLongPtrW`.
    let orig_edit_proc: WNDPROC = unsafe { mem::transmute(orig_proc_raw) };
    let initial_options = settings.to_search_options(FilterCategory::All);

    let engine = Arc::new(IndexEngine::new());
    let search_gen = Arc::new(AtomicU64::new(0));
    let pending_search = Arc::new(Mutex::new(None));
    let search_worker = SearchWorker::spawn(
        Arc::clone(&engine),
        Arc::clone(&search_gen),
        Arc::clone(&pending_search),
        hwnd_main as usize,
    );

    let state = Box::new(AppState {
        hinstance,
        hwnd_main,
        hwnd_edit,
        orig_edit_proc,
        dpi,
        layout,
        theme,
        icons,
        settings,
        tray_visible: false,
        modal_open: false,
        pinned_drawer_open: false,
        browsing_results: false,
        quicklook_session: false,
        suppress_hide_until: None,
        engine,
        app_catalog: Arc::new(RwLock::new(AppCatalog::default())),
        frecency: FrecencyStore::load(),
        watchers: Arc::new(Mutex::new(Vec::new())),
        pipe_watcher: Arc::new(Mutex::new(None)),
        gui_visible: Arc::new(AtomicBool::new(!start_hidden)),
        service_install_prompted: Arc::new(AtomicBool::new(false)),
        is_scanning: Arc::new(AtomicBool::new(false)),
        scan_summary: Arc::new(Mutex::new(ScanSummary {
            drives: Vec::new(),
            error_message: None,
        })),
        search_gen,
        pending_search,
        search_worker,
        preview_gen: Arc::new(AtomicU64::new(0)),
        pending_preview: Arc::new(Mutex::new(None)),
        pending_update: Arc::new(Mutex::new(None)),
        available_update: None,
        options: initial_options,
        has_query_text: false,
        hover: HoverTarget::None,
        tracking_mouse: false,
        launcher_items: Vec::new(),
        matches: Vec::new(),
        total_matches: 0,
        selected_idx: 0,
        selected_rows: Vec::new(),
        selection_anchor: None,
        scroll_offset: 0,
        scrollbar_dragging: false,
        preview_resizing: false,
        user_resizing: false,
        drag_start: None,
        collapse_multi_on_up: None,
        last_elapsed_ms: None,
        search_loading: false,
        load_bar_phase: 0.0,
        load_bar_done_at: None,
        ui_anim_active: false,
        last_anim_tick: None,
        fade_in_start: None,
        fade_in_origin: (0, 0),
        last_anim_alpha: 255,
        last_anim_slide: 0,
        anim_win_h: layout.total_h as f32,
        last_anim_h: layout.total_h,
        anim_scroll: 0.0,
        wheel_accum: 0,
        anim_sel_y: None,
        anim_tab_bar: None,
        selected_preview: None,
        preview_data: None,
        toast_message: None,
        highlight_terms: Vec::new(),
        content_term: None,
        meta_cache: FxHashMap::default(),
        history_cursor: None,
        suppress_history_reset: false,
        tab_complete: None,
        suppress_tab_reset: false,
        exiting: false,
        back_dc: ptr::null_mut(),
        back_bmp: ptr::null_mut(),
        back_old_bmp: ptr::null_mut(),
        back_w: 0,
        back_h: 0,
    });

    let state_ptr = Box::into_raw(state);
    // SAFETY: Storing `state_ptr` on main window & edit box; freed in `WM_NCDESTROY`.
    unsafe {
        SetWindowLongPtrW(hwnd_main, GWLP_USERDATA, state_ptr as isize);
        SetWindowLongPtrW(hwnd_edit, GWLP_USERDATA, state_ptr as isize);
    }
    // SAFETY: Reading custom hotkey from valid `state_ptr` on UI thread.
    let (hk_mods, hk_vk) = unsafe { ((*state_ptr).settings.hotkey_mods, (*state_ptr).settings.hotkey_vk) };
    register_app_hotkey(hwnd_main, hk_mods, hk_vk);

    // SAFETY: `state_ptr` is valid on the UI thread before message loop begins.
    unsafe {
        let st = &mut *state_ptr;
        st.engine
            .set_category_extensions(st.settings.to_category_extensions());
        if st.settings.start_with_windows {
            // Auto-upgrade existing HKCU\...\Run entry so Windows startup launches silently with `--background`.
            apply_start_with_windows(true);
        }
        if st.settings.explorer_context_menu {
            // Re-sync HKCU Explorer context menu entries (including Drive\shell) with current exe path.
            apply_explorer_context_menu(true);
        }
        st.sync_tray_visibility();
        st.relayout_window(true);
        // Load Start Menu/Registry app catalog asynchronously off the UI thread (<64 KB).
        {
            let catalog_boot = Arc::clone(&st.app_catalog);
            let visible_boot = Arc::clone(&st.gui_visible);
            let _ = thread::Builder::new()
                .name("rsearch-async-boot".to_owned())
                .spawn(move || {
                    let loaded_catalog = AppCatalog::load();
                    *catalog_boot.write() = loaded_catalog;
                    if !visible_boot.load(Ordering::Relaxed) {
                        shell::trim_working_set();
                    }
                });
        }
        st.start_background_scan_inner(true);
        // Clean up any leftover `.old` binary from a prior self-update and run a deferred 1-shot
        // silent update check 5s after boot (0ms startup impact, 0% idle CPU after completion).
        updater::cleanup_old_binary();
        if st.settings.auto_check_updates {
            let pending_upd = Arc::clone(&st.pending_update);
            let visible_upd = Arc::clone(&st.gui_visible);
            let hwnd_raw = st.hwnd_main as usize;
            let _ = thread::Builder::new()
                .name("rsearch-auto-update".to_owned())
                .spawn(move || {
                    thread::sleep(Duration::from_secs(5));
                    if let updater::UpdateCheckResult::Available(info) =
                        updater::check_latest_release()
                    {
                        *pending_upd.lock() = Some(info);
                        // SAFETY: Posting `WM_APP_UPDATE_FOUND` to main HWND is thread-safe.
                        PostMessageW(hwnd_raw as HWND, WM_APP_UPDATE_FOUND, 0, 0);
                    }
                    // Reclaim WinHTTP DLL / TLS buffer working set immediately if app is hidden.
                    if !visible_upd.load(Ordering::Relaxed) {
                        shell::trim_working_set();
                    }
                });
        }
        if let Some(ref folder) = initial_folder {
            let q = format_folder_scope_query(folder);
            st.set_query_text(&q);
        } else if !start_hidden {
            st.show_pinned_list_if_enabled();
            if st.is_expanded() {
                st.relayout_window(true);
            }
        }
        if start_hidden {
            SetTimer(st.hwnd_main, TIMER_IDLE_TRIM, 2_500, None);
            shell::trim_working_set();
        } else {
            SetForegroundWindow(st.hwnd_main);
            SetFocus(st.hwnd_edit);
        }
    }

    // SAFETY: Standard Win32 message pump with VSync-locked `DwmFlush` while animations are active (0% idle CPU).
    let mut msg: MSG = unsafe { mem::zeroed() };
    // SAFETY: Running thread message loop until `PostQuitMessage`.
    unsafe {
        loop {
            let anim_active = {
                let p = GetWindowLongPtrW(hwnd_main, GWLP_USERDATA) as *mut AppState;
                !p.is_null() && (*p).ui_anim_active && !(*p).modal_open
            };
            if anim_active {
                let mut quit = false;
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.message == WM_QUIT {
                        quit = true;
                        break;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if quit {
                    break;
                }
                let p = GetWindowLongPtrW(hwnd_main, GWLP_USERDATA) as *mut AppState;
                if !p.is_null() && (*p).ui_anim_active && !(*p).modal_open {
                    (*p).tick_ui_anim();
                    if (*p).ui_anim_active && DwmFlush() != 0 {
                        thread::sleep(Duration::from_millis(8));
                    }
                }
            } else {
                if GetMessageW(&mut msg, ptr::null_mut(), 0, 0) <= 0 {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if !single_mutex.is_null() {
            CloseHandle(single_mutex);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_highlight_terms() {
        assert_eq!(
            extract_highlight_terms("bao cao ext:pdf content:secret !draft *.docx", false),
            vec!["bao", "cao", ".docx"]
        );
        assert_eq!(
            extract_highlight_terms("\"báo cáo 2026\" folder:", false),
            vec!["báo cáo 2026"]
        );
        assert!(extract_highlight_terms("^report_\\d+$", true).is_empty());
    }

    #[test]
    fn test_find_highlight_ranges_vietnamese() {
        let name = "Báo cáo tháng 12.pdf";
        let terms = vec!["bao cao".to_owned(), "12".to_owned()];
        let ranges = find_highlight_ranges(name, &terms, false, false);
        let highlighted: Vec<&str> = ranges.iter().map(|&(s, e)| &name[s..e]).collect();
        assert_eq!(highlighted, vec!["Báo cáo", "12"]);
    }
}
