use std::env;
use std::fs;
use std::path::PathBuf;
use std::ptr;

use fastfind_core::{
    CategoryExtensions, SearchOptions, DEFAULT_AUDIO_EXTS, DEFAULT_COMPRESSED_EXTS,
    DEFAULT_DOCUMENT_EXTS, DEFAULT_EXECUTABLE_EXTS, DEFAULT_PICTURE_EXTS, DEFAULT_VIDEO_EXTS,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};

use crate::layout::DEFAULT_COL_WEIGHTS;
use crate::shell::to_wide_null;

pub const ONE_CLICK_APP: u8 = 1 << 0;
pub const ONE_CLICK_FILE: u8 = 1 << 1;
pub const ONE_CLICK_FOLDER: u8 = 1 << 2;
pub const ONE_CLICK_SETTING: u8 = 1 << 3;
pub const ONE_CLICK_WEB_CALC: u8 = 1 << 4;
pub const ONE_CLICK_ALL: u8 =
    ONE_CLICK_APP | ONE_CLICK_FILE | ONE_CLICK_FOLDER | ONE_CLICK_SETTING | ONE_CLICK_WEB_CALC;

/// Persistent user preferences mirroring Everything's Options dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppSettings {
    pub run_in_background: bool,
    pub show_tray_icon: bool,
    pub single_click_tray: bool,
    pub single_click_open: bool,
    pub single_click_mask: u8,
    pub search_as_you_type: bool,
    pub select_search_on_activate: bool,
    pub full_row_select: bool,
    pub always_on_top: bool,
    pub sound_on_open: bool,
    pub auto_check_updates: bool,
    pub show_filters: bool,
    pub show_preview: bool,
    pub show_status_bar: bool,
    pub show_settings_btn: bool,
    pub show_pinned_on_open: bool,
    pub show_recent_items: bool,
    pub start_with_windows: bool,
    pub explorer_context_menu: bool,
    pub acrylic_backdrop: bool,
    pub show_search_border: bool,
    pub window_opacity: u8,
    /// `0` = Tối (Dark), `1` = Sáng (Light), `2` = Tự động (theo Windows).
    pub theme_mode: u8,
    /// `0` = Tiếng Việt, `1` = English.
    pub language: u8,
    pub accent_preset: u8,
    pub custom_accent: Option<u32>,
    pub hotkey_mods: u32,
    pub hotkey_vk: u32,
    pub font_delta: i32,
    pub icon_size: i32,
    pub search_width: i32,
    /// User-dragged Preview Pane width in 96-DPI pixels (`0` = automatic ~38% split).
    pub preview_width: i32,
    pub max_visible_rows: usize,
    pub match_case: bool,
    pub match_whole_word: bool,
    pub match_path: bool,
    pub match_diacritics: bool,
    pub use_regex: bool,
    pub excludes: String,
    pub ext_document: String,
    pub ext_picture: String,
    pub ext_video: String,
    pub ext_audio: String,
    pub ext_compressed: String,
    pub ext_executable: String,
    pub window_x: Option<i32>,
    pub window_y: Option<i32>,
    pub window_w: i32,
    pub window_h: i32,
    pub col_weights: [u16; 4],
    pub history: Vec<String>,
    pub bookmarks: Vec<(String, String)>,
    /// Pinned favorite items `(title, target, kind)` where kind: 0 = file/folder, 1 = app, 2 = setting.
    pub pinned_items: Vec<(String, String, u8)>,
}

pub const MAX_SEARCH_HISTORY: usize = 15;
pub const MAX_BOOKMARKS: usize = 12;
pub const MAX_PINNED_ITEMS: usize = 12;

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            run_in_background: true,
            show_tray_icon: true,
            single_click_tray: true,
            single_click_open: false,
            single_click_mask: ONE_CLICK_ALL,
            search_as_you_type: true,
            select_search_on_activate: true,
            full_row_select: true,
            always_on_top: false,
            sound_on_open: true,
            auto_check_updates: true,
            show_filters: true,
            show_preview: false,
            show_status_bar: true,
            show_settings_btn: false,
            show_pinned_on_open: true,
            show_recent_items: true,
            start_with_windows: false,
            explorer_context_menu: false,
            acrylic_backdrop: true,
            show_search_border: true,
            window_opacity: 236,
            theme_mode: 0,
            language: 0,
            accent_preset: 0,
            custom_accent: None,
            hotkey_mods: 0x0001, // MOD_ALT
            hotkey_vk: 0x20,     // VK_SPACE
            font_delta: 0,
            icon_size: 28,
            search_width: 740,
            preview_width: 0,
            max_visible_rows: 8,
            match_case: false,
            match_whole_word: false,
            match_path: false,
            match_diacritics: false,
            use_regex: false,
            excludes: String::new(),
            ext_document: DEFAULT_DOCUMENT_EXTS.join(";"),
            ext_picture: DEFAULT_PICTURE_EXTS.join(";"),
            ext_video: DEFAULT_VIDEO_EXTS.join(";"),
            ext_audio: DEFAULT_AUDIO_EXTS.join(";"),
            ext_compressed: DEFAULT_COMPRESSED_EXTS.join(";"),
            ext_executable: DEFAULT_EXECUTABLE_EXTS.join(";"),
            window_x: None,
            window_y: None,
            window_w: 1120,
            window_h: 700,
            col_weights: DEFAULT_COL_WEIGHTS,
            history: Vec::new(),
            bookmarks: Vec::new(),
            pinned_items: Vec::new(),
        }
    }
}

impl AppSettings {
    pub fn to_category_extensions(&self) -> CategoryExtensions {
        let parse_or_default = |raw: &str, fallback: &[&str]| -> Vec<String> {
            let parsed = CategoryExtensions::parse_list(raw);
            if parsed.is_empty() {
                fallback.iter().map(|&s| s.to_owned()).collect()
            } else {
                parsed
            }
        };
        CategoryExtensions {
            audio: parse_or_default(&self.ext_audio, DEFAULT_AUDIO_EXTS),
            compressed: parse_or_default(&self.ext_compressed, DEFAULT_COMPRESSED_EXTS),
            document: parse_or_default(&self.ext_document, DEFAULT_DOCUMENT_EXTS),
            executable: parse_or_default(&self.ext_executable, DEFAULT_EXECUTABLE_EXTS),
            picture: parse_or_default(&self.ext_picture, DEFAULT_PICTURE_EXTS),
            video: parse_or_default(&self.ext_video, DEFAULT_VIDEO_EXTS),
        }
    }
    pub fn to_search_options(&self, category: fastfind_core::FilterCategory) -> SearchOptions {
        SearchOptions {
            match_case: self.match_case,
            match_whole_word: self.match_whole_word,
            match_path: self.match_path,
            match_diacritics: self.match_diacritics,
            // Never boot silently trapped in slow Regex mode (users can type `regex:` or press Ctrl+R).
            use_regex: false,
            category,
            drive_filter: None,
        }
    }

    pub fn sync_from_options(&mut self, opts: SearchOptions) {
        self.match_case = opts.match_case;
        self.match_whole_word = opts.match_whole_word;
        self.match_path = opts.match_path;
        self.match_diacritics = opts.match_diacritics;
        self.use_regex = opts.use_regex;
    }

    pub fn load() -> Self {
        let Some(path) = settings_file_path() else {
            return Self::default();
        };
        Self::load_from_path(&path)
    }

    pub fn save(&self) {
        let Some(path) = settings_file_path() else {
            return;
        };
        self.save_to_path(&path);
    }

    /// Loads settings from `path`, automatically recovering from `settings.ini.bak` if `path` is missing or corrupted.
    fn load_from_path(path: &std::path::Path) -> Self {
        if let Ok(content) = fs::read_to_string(path) {
            if content.contains('=') {
                return Self::from_ini(&content);
            }
        }
        let bak_path = with_appended_suffix(path, ".bak");
        if let Ok(bak_content) = fs::read_to_string(&bak_path) {
            if bak_content.contains('=') {
                let _ = fs::copy(&bak_path, path);
                return Self::from_ini(&bak_content);
            }
        }
        Self::default()
    }

    /// Atomically saves settings via `.tmp` rename while maintaining a `.bak` recovery copy.
    fn save_to_path(&self, path: &std::path::Path) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let content = self.to_ini();
        let tmp_path = with_appended_suffix(path, ".tmp");
        let bak_path = with_appended_suffix(path, ".bak");

        if fs::write(&tmp_path, &content).is_err() {
            return;
        }
        if let Ok(meta) = fs::metadata(path) {
            if meta.len() > 0 {
                let _ = fs::copy(path, &bak_path);
            }
        }
        let _ = fs::remove_file(path);
        if fs::rename(&tmp_path, path).is_err() {
            // Fallback restore from backup if atomic swap fails.
            let _ = fs::copy(&bak_path, path);
            let _ = fs::remove_file(&tmp_path);
        }
    }

    pub fn to_ini(&self) -> String {
        let mut out = format!(
            "run_in_background={}\n\
             show_tray_icon={}\n\
             single_click_tray={}\n\
             single_click_open={}\n\
             single_click_mask={}\n\
             search_as_you_type={}\n\
             select_search_on_activate={}\n\
             full_row_select={}\n\
             always_on_top={}\n\
             sound_on_open={}\n\
             auto_check_updates={}\n\
             show_filters={}\n\
             show_preview={}\n\
             show_status_bar={}\n\
             show_settings_btn={}\n\
             show_pinned_on_open={}\n\
             show_recent_items={}\n\
             start_with_windows={}\n\
             explorer_context_menu={}\n\
             acrylic_backdrop={}\n\
             show_search_border={}\n\
             window_opacity={}\n\
             theme_mode={}\n\
             language={}\n\
             accent_preset={}\n\
             hotkey_mods={}\n\
             hotkey_vk={}\n\
             font_delta={}\n\
             icon_size={}\n\
             search_width={}\n\
             preview_width={}\n\
             max_visible_rows={}\n\
             match_case={}\n\
             match_whole_word={}\n\
             match_path={}\n\
             match_diacritics={}\n\
             use_regex={}\n\
             excludes={}\n\
             ext_document={}\n\
             ext_picture={}\n\
             ext_video={}\n\
             ext_audio={}\n\
             ext_compressed={}\n\
             ext_executable={}\n\
             window_w={}\n\
             window_h={}\n",
            self.run_in_background,
            self.show_tray_icon,
            self.single_click_tray,
            self.single_click_open,
            self.single_click_mask & ONE_CLICK_ALL,
            self.search_as_you_type,
            self.select_search_on_activate,
            self.full_row_select,
            self.always_on_top,
            self.sound_on_open,
            self.auto_check_updates,
            self.show_filters,
            self.show_preview,
            self.show_status_bar,
            self.show_settings_btn,
            self.show_pinned_on_open,
            self.show_recent_items,
            self.start_with_windows,
            self.explorer_context_menu,
            self.acrylic_backdrop,
            self.show_search_border,
            self.window_opacity.clamp(178, 255),
            self.theme_mode.min(2),
            self.language.min(1),
            self.accent_preset.min(4),
            self.hotkey_mods,
            self.hotkey_vk,
            self.font_delta.clamp(-2, 6),
            self.icon_size.clamp(16, 44),
            self.search_width.clamp(480, 1440),
            self.preview_width.clamp(0, 720),
            self.max_visible_rows.clamp(4, 20),
            self.match_case,
            self.match_whole_word,
            self.match_path,
            self.match_diacritics,
            self.use_regex,
            self.excludes.replace(['\r', '\n'], ""),
            self.ext_document.replace(['\r', '\n'], ""),
            self.ext_picture.replace(['\r', '\n'], ""),
            self.ext_video.replace(['\r', '\n'], ""),
            self.ext_audio.replace(['\r', '\n'], ""),
            self.ext_compressed.replace(['\r', '\n'], ""),
            self.ext_executable.replace(['\r', '\n'], ""),
            self.window_w.clamp(640, 3840),
            self.window_h.clamp(420, 2160),
        );
        if let Some(ca) = self.custom_accent {
            out.push_str(&format!("custom_accent={ca}\n"));
        }
        if let (Some(x), Some(y)) = (self.window_x, self.window_y) {
            out.push_str(&format!("window_x={x}\nwindow_y={y}\n"));
        }
        out.push_str(&format!(
            "col_weights={},{},{},{}\n",
            self.col_weights[0], self.col_weights[1], self.col_weights[2], self.col_weights[3]
        ));
        for (i, item) in self.history.iter().take(MAX_SEARCH_HISTORY).enumerate() {
            let clean = item.replace(['\r', '\n'], "");
            if !clean.is_empty() {
                out.push_str(&format!("history_{i}={clean}\n"));
            }
        }
        for (i, (label, query)) in self.bookmarks.iter().take(MAX_BOOKMARKS).enumerate() {
            let l = label.replace(['\r', '\n', '|'], " ");
            let q = query.replace(['\r', '\n'], "");
            if !l.is_empty() && !q.is_empty() {
                out.push_str(&format!("bookmark_{i}={l}|{q}\n"));
            }
        }
        for (i, (title, target, kind)) in self.pinned_items.iter().take(MAX_PINNED_ITEMS).enumerate() {
            let t = title.replace(['\r', '\n', '|'], " ");
            let p = target.replace(['\r', '\n', '|'], "");
            if !t.is_empty() && !p.is_empty() {
                out.push_str(&format!("pin_{i}={kind}|{t}|{p}\n"));
            }
        }
        out
    }

    pub fn from_ini(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            let parse_bool = || val.eq_ignore_ascii_case("true") || val == "1";
            match key {
                "run_in_background" => s.run_in_background = parse_bool(),
                "show_tray_icon" => s.show_tray_icon = parse_bool(),
                "single_click_tray" => s.single_click_tray = parse_bool(),
                "single_click_open" => s.single_click_open = parse_bool(),
                "single_click_mask" => {
                    if let Ok(m) = val.parse::<u8>() {
                        s.single_click_mask = m & ONE_CLICK_ALL;
                    }
                }
                "search_as_you_type" => s.search_as_you_type = parse_bool(),
                "select_search_on_activate" => s.select_search_on_activate = parse_bool(),
                "full_row_select" => s.full_row_select = parse_bool(),
                "always_on_top" => s.always_on_top = parse_bool(),
                "sound_on_open" => s.sound_on_open = parse_bool(),
                "auto_check_updates" => s.auto_check_updates = parse_bool(),
                "show_filters" => s.show_filters = parse_bool(),
                "show_preview" => s.show_preview = parse_bool(),
                "show_status_bar" => s.show_status_bar = parse_bool(),
                "show_settings_btn" => s.show_settings_btn = parse_bool(),
                "show_pinned_on_open" => s.show_pinned_on_open = parse_bool(),
                "show_recent_items" => s.show_recent_items = parse_bool(),
                "start_with_windows" => s.start_with_windows = parse_bool(),
                "explorer_context_menu" => s.explorer_context_menu = parse_bool(),
                "acrylic_backdrop" => s.acrylic_backdrop = parse_bool(),
                "show_search_border" => s.show_search_border = parse_bool(),
                "window_opacity" => {
                    if let Ok(op) = val.parse::<u8>() {
                        s.window_opacity = op.clamp(178, 255);
                    }
                }
                "theme_mode" => {
                    if let Ok(tm) = val.parse::<u8>() {
                        s.theme_mode = tm.min(2);
                    }
                }
                "language" => {
                    if let Ok(lang) = val.parse::<u8>() {
                        s.language = lang.min(1);
                    }
                }
                "accent_preset" => {
                    if let Ok(ap) = val.parse::<u8>() {
                        s.accent_preset = ap.min(4);
                    }
                }
                "custom_accent" => s.custom_accent = val.parse::<u32>().ok(),
                "hotkey_mods" => {
                    if let Ok(m) = val.parse::<u32>() {
                        s.hotkey_mods = m & 0x000F;
                    }
                }
                "hotkey_vk" => {
                    if let Ok(vk) = val.parse::<u32>() {
                        if (0x08..=0xFE).contains(&vk) {
                            s.hotkey_vk = vk;
                        }
                    }
                }
                "hotkey_preset" => {
                    if let Ok(p) = val.parse::<u8>() {
                        let (m, vk) = match p {
                            1 => (0x0001, b'Q' as u32),
                            2 => (0x0002 | 0x0004, 0x20),
                            3 => (0x0002 | 0x0001, 0x20),
                            _ => (0x0001, 0x20),
                        };
                        s.hotkey_mods = m;
                        s.hotkey_vk = vk;
                    }
                }
                "font_delta" => {
                    if let Ok(d) = val.parse::<i32>() {
                        s.font_delta = d.clamp(-2, 6);
                    }
                }
                "icon_size" => {
                    if let Ok(sz) = val.parse::<i32>() {
                        s.icon_size = sz.clamp(16, 44);
                    }
                }
                "search_width" => {
                    if let Ok(sw) = val.parse::<i32>() {
                        s.search_width = sw.clamp(480, 1440);
                    }
                }
                "preview_width" => {
                    if let Ok(pw) = val.parse::<i32>() {
                        s.preview_width = pw.clamp(0, 720);
                    }
                }
                "max_visible_rows" => {
                    if let Ok(mr) = val.parse::<usize>() {
                        s.max_visible_rows = mr.clamp(4, 20);
                    }
                }
                "match_case" => s.match_case = parse_bool(),
                "match_whole_word" => s.match_whole_word = parse_bool(),
                "match_path" => s.match_path = parse_bool(),
                "match_diacritics" => s.match_diacritics = parse_bool(),
                "use_regex" => s.use_regex = parse_bool(),
                "excludes" => s.excludes = val.to_owned(),
                "ext_document" => s.ext_document = val.to_owned(),
                "ext_picture" => s.ext_picture = val.to_owned(),
                "ext_video" => s.ext_video = val.to_owned(),
                "ext_audio" => s.ext_audio = val.to_owned(),
                "ext_compressed" => s.ext_compressed = val.to_owned(),
                "ext_executable" => s.ext_executable = val.to_owned(),
                "window_x" => s.window_x = val.parse::<i32>().ok(),
                "window_y" => s.window_y = val.parse::<i32>().ok(),
                "window_w" => {
                    if let Ok(w) = val.parse::<i32>() {
                        s.window_w = w.clamp(640, 3840);
                    }
                }
                "window_h" => {
                    if let Ok(h) = val.parse::<i32>() {
                        s.window_h = h.clamp(420, 2160);
                    }
                }
                "col_weights" => {
                    let parts: Vec<u16> = val
                        .split(',')
                        .filter_map(|p| p.trim().parse::<u16>().ok())
                        .collect();
                    if parts.len() == 4 && parts.iter().all(|&w| w >= 40) {
                        s.col_weights = [parts[0], parts[1], parts[2], parts[3]];
                    }
                }
                k if k.starts_with("history_") => {
                    if !val.is_empty() && s.history.len() < MAX_SEARCH_HISTORY {
                        s.history.push(val.to_owned());
                    }
                }
                k if k.starts_with("bookmark_") => {
                    if s.bookmarks.len() < MAX_BOOKMARKS {
                        if let Some((label, query)) = val.split_once('|') {
                            let l = label.trim();
                            let q = query.trim();
                            if !l.is_empty() && !q.is_empty() {
                                s.bookmarks.push((l.to_owned(), q.to_owned()));
                            }
                        }
                    }
                }
                k if k.starts_with("pin_") => {
                    if s.pinned_items.len() < MAX_PINNED_ITEMS {
                        let mut parts = val.splitn(3, '|');
                        if let (Some(kind_s), Some(title), Some(target)) =
                            (parts.next(), parts.next(), parts.next())
                        {
                            let kind = kind_s.trim().parse::<u8>().unwrap_or(0).min(2);
                            let t = title.trim();
                            let p = target.trim();
                            if !t.is_empty() && !p.is_empty() {
                                s.pinned_items.push((t.to_owned(), p.to_owned(), kind));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        s
    }

    /// Returns `true` if `target` is currently pinned to the top of RSearch.
    pub fn is_pinned(&self, target: &str) -> bool {
        self.pinned_items
            .iter()
            .any(|(_, p, _)| p.eq_ignore_ascii_case(target))
    }

    /// Toggles pin status for `(title, target, kind)`. Returns `true` if now pinned, `false` if unpinned.
    pub fn toggle_pin(&mut self, title: &str, target: &str, kind: u8) -> bool {
        if let Some(pos) = self
            .pinned_items
            .iter()
            .position(|(_, p, _)| p.eq_ignore_ascii_case(target))
        {
            self.pinned_items.remove(pos);
            false
        } else {
            self.pinned_items
                .insert(0, (title.trim().to_owned(), target.trim().to_owned(), kind.min(2)));
            self.pinned_items.truncate(MAX_PINNED_ITEMS);
            true
        }
    }

    /// Moves pinned item at `idx` one slot up (`up = true`) or down (`up = false`).
    /// Returns the new index if moved.
    pub fn move_pinned(&mut self, idx: usize, up: bool) -> Option<usize> {
        let len = self.pinned_items.len();
        if idx >= len || len < 2 {
            return None;
        }
        let target = if up {
            idx.checked_sub(1)?
        } else if idx + 1 < len {
            idx + 1
        } else {
            return None;
        };
        self.pinned_items.swap(idx, target);
        Some(target)
    }

    /// Removes the bookmark at `idx`.
    pub fn remove_bookmark(&mut self, idx: usize) -> bool {
        if idx < self.bookmarks.len() {
            self.bookmarks.remove(idx);
            true
        } else {
            false
        }
    }

    /// Inserts a query at the top of MRU search history (max 15 items, case-insensitive dedup).
    pub fn record_history(&mut self, query: &str) -> bool {
        let trimmed = query.trim();
        if trimmed.len() < 2 {
            return false;
        }
        if self
            .history
            .first()
            .is_some_and(|head| head.eq_ignore_ascii_case(trimmed))
        {
            return false;
        }
        self.history.retain(|q| !q.eq_ignore_ascii_case(trimmed));
        self.history.insert(0, trimmed.to_owned());
        self.history.truncate(MAX_SEARCH_HISTORY);
        true
    }

    /// Adds or updates a search bookmark (max 12 items).
    pub fn add_bookmark(&mut self, label: &str, query: &str) -> bool {
        let l = label.trim();
        let q = query.trim();
        if l.is_empty() || q.is_empty() {
            return false;
        }
        self.bookmarks.retain(|(name, _)| !name.eq_ignore_ascii_case(l));
        self.bookmarks.insert(0, (l.to_owned(), q.to_owned()));
        self.bookmarks.truncate(MAX_BOOKMARKS);
        true
    }

    /// Parses semicolon-separated exclusion substrings (lowercase).
    pub fn exclude_patterns(&self) -> Vec<String> {
        self.excludes
            .split(';')
            .map(|p| p.trim().to_lowercase())
            .filter(|p| !p.is_empty())
            .collect()
    }
}

fn with_appended_suffix(path: &std::path::Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Resolves `settings.ini` path:
/// - **Portable mode**: if `portable.txt`, `settings.ini`, or `settings.ini.bak` exists next to
///   `RSearch.exe`, stores settings right alongside the executable (safe across OS reinstalls / cloud sync).
/// - **Standard mode**: `%APPDATA%\RSearch\settings.ini`.
fn settings_file_path() -> Option<PathBuf> {
    if let Ok(exe) = env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let portable_ini = exe_dir.join("settings.ini");
            let portable_bak = exe_dir.join("settings.ini.bak");
            let portable_flag = exe_dir.join("portable.txt");
            if portable_flag.exists() || portable_ini.exists() || portable_bak.exists() {
                return Some(portable_ini);
            }
        }
    }
    let appdata = env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join("RSearch").join("settings.ini"))
}

/// Registers or removes `RSearch` from `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn apply_start_with_windows(enable: bool) {
    let subkey = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let value_name = to_wide_null("RSearch");
    let mut hkey: HKEY = ptr::null_mut();

    // SAFETY: Opening HKCU Run key with `KEY_SET_VALUE` permission.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status != 0 || hkey.is_null() {
        return;
    }

    if enable {
        if let Ok(exe) = env::current_exe() {
            let cmd = format!("\"{}\" --background", exe.display());
            let wide = to_wide_null(&cmd);
            let byte_len = (wide.len() * std::mem::size_of::<u16>()) as u32;
            // SAFETY: `hkey` is open; `wide` is null-terminated UTF-16 matching `byte_len`.
            unsafe {
                RegSetValueExW(
                    hkey,
                    value_name.as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr().cast::<u8>(),
                    byte_len,
                );
            }
        }
    } else {
        // SAFETY: `hkey` is open; deletes the `"RSearch"` value if present.
        unsafe {
            RegDeleteValueW(hkey, value_name.as_ptr());
        }
    }

    // SAFETY: Closing registry key opened above.
    unsafe {
        RegCloseKey(hkey);
    }
}

/// Registers or removes *"Tìm trong thư mục này bằng RSearch"* from Windows Explorer folder
/// context menus under `HKCU\Software\Classes\Directory\...` (works without Administrator).
pub fn apply_explorer_context_menu(enable: bool) {
    const ROOTS: [&str; 3] = [
        r"Software\Classes\Directory\shell\RSearch",
        r"Software\Classes\Directory\Background\shell\RSearch",
        r"Software\Classes\Drive\shell\RSearch",
    ];
    let set_sz = |hkey: HKEY, name: Option<&str>, value: &str| {
        let name_w = name.map(to_wide_null);
        let val_w = to_wide_null(value);
        let bytes = (val_w.len() * std::mem::size_of::<u16>()) as u32;
        // SAFETY: `hkey` is an open registry key; UTF-16 buffers are null-terminated.
        unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
                0,
                REG_SZ,
                val_w.as_ptr().cast::<u8>(),
                bytes,
            );
        }
    };

    if !enable {
        for root in ROOTS {
            let root_w = to_wide_null(root);
            // SAFETY: Deleting our own HKCU shell subkey tree if present.
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, root_w.as_ptr());
            }
        }
        return;
    }

    let Ok(exe) = env::current_exe() else {
        return;
    };
    let exe_str = exe.to_string_lossy().into_owned();
    let icon_val = format!("\"{exe_str}\",0");
    let cmd_val = format!("\"{exe_str}\" --folder \"%V\"");

    for root in ROOTS {
        let root_w = to_wide_null(root);
        let mut hkey: HKEY = ptr::null_mut();
        // SAFETY: Creating/opening our HKCU Explorer context menu key.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                root_w.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                ptr::null(),
                &mut hkey,
                ptr::null_mut(),
            )
        };
        if status == 0 && !hkey.is_null() {
            set_sz(hkey, None, "Tìm trong thư mục này bằng RSearch");
            set_sz(hkey, Some("Icon"), &icon_val);

            let cmd_sub = to_wide_null("command");
            let mut hcmd: HKEY = ptr::null_mut();
            // SAFETY: Creating `command` subkey under `hkey`.
            let cs = unsafe {
                RegCreateKeyExW(
                    hkey,
                    cmd_sub.as_ptr(),
                    0,
                    ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE,
                    ptr::null(),
                    &mut hcmd,
                    ptr::null_mut(),
                )
            };
            if cs == 0 && !hcmd.is_null() {
                set_sz(hcmd, None, &cmd_val);
                // SAFETY: Closing `command` subkey.
                unsafe {
                    RegCloseKey(hcmd);
                }
            }
            // SAFETY: Closing parent key.
            unsafe {
                RegCloseKey(hkey);
            }
        }
    }
}

/// Formats a Win32 `(mods, vk)` global hotkey into a readable label (e.g. `"Ctrl + Alt + F"`).
pub fn format_hotkey(mods: u32, vk: u32) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if (mods & 0x0002) != 0 {
        parts.push("Ctrl".to_owned());
    }
    if (mods & 0x0001) != 0 {
        parts.push("Alt".to_owned());
    }
    if (mods & 0x0004) != 0 {
        parts.push("Shift".to_owned());
    }
    if (mods & 0x0008) != 0 {
        parts.push("Win".to_owned());
    }
    let key = match vk {
        0x20 => "Space".to_owned(),
        0x09 => "Tab".to_owned(),
        0x0D => "Enter".to_owned(),
        0x08 => "Backspace".to_owned(),
        0x2D => "Insert".to_owned(),
        0x2E => "Delete".to_owned(),
        0x24 => "Home".to_owned(),
        0x23 => "End".to_owned(),
        0x21 => "PgUp".to_owned(),
        0x22 => "PgDn".to_owned(),
        0x25 => "Left".to_owned(),
        0x26 => "Up".to_owned(),
        0x27 => "Right".to_owned(),
        0x28 => "Down".to_owned(),
        0xC0 => "`".to_owned(),
        0xBD => "-".to_owned(),
        0xBB => "=".to_owned(),
        0xDB => "[".to_owned(),
        0xDD => "]".to_owned(),
        0xDC => "\\".to_owned(),
        0xBA => ";".to_owned(),
        0xDE => "'".to_owned(),
        0xBC => ",".to_owned(),
        0xBE => ".".to_owned(),
        0xBF => "/".to_owned(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        other => format!("Key(0x{other:02X})"),
    };
    parts.push(key);
    parts.join(" + ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_settings_ini_roundtrip() {
        let mut s = AppSettings::default();
        s.always_on_top = true;
        s.show_preview = true;
        s.show_recent_items = false;
        s.theme_mode = 2;
        s.toggle_pin("App B", "b.exe", 1);
        s.toggle_pin("App A", "a.exe", 1);
        assert_eq!(s.move_pinned(0, false), Some(1));
        assert_eq!(s.pinned_items[0].0, "App B");
        assert_eq!(s.move_pinned(1, true), Some(0));
        assert_eq!(s.pinned_items[0].0, "App A");
        s.hotkey_mods = 0x0002 | 0x0001; // Ctrl + Alt
        s.hotkey_vk = b'F' as u32;
        s.font_delta = 3;
        s.match_diacritics = true;
        s.excludes = "$Recycle.Bin;node_modules".to_owned();
        s.ext_picture.push_str(";myfmt");
        s.window_x = Some(120);
        s.window_y = Some(80);
        s.window_w = 1280;
        s.window_h = 800;
        s.col_weights = [300, 480, 100, 120];
        s.record_history("bao cao");
        s.record_history("ext:pdf invoice");
        s.record_history("BAO CAO");
        s.add_bookmark("Video lớn", "video: size:>50mb");

        let encoded = s.to_ini();
        let decoded = AppSettings::from_ini(&encoded);
        assert_eq!(s, decoded);
        assert_eq!(format_hotkey(decoded.hotkey_mods, decoded.hotkey_vk), "Ctrl + Alt + F");
        assert_eq!(format_hotkey(0x0001, 0x20), "Alt + Space");
        assert_eq!(decoded.history, vec!["BAO CAO", "ext:pdf invoice"]);
        assert_eq!(
            decoded.bookmarks,
            vec![("Video lớn".to_owned(), "video: size:>50mb".to_owned())]
        );
        assert!(decoded
            .to_category_extensions()
            .picture
            .contains(&"myfmt".to_owned()));
        assert_eq!(
            decoded.exclude_patterns(),
            vec!["$recycle.bin", "node_modules"]
        );
    }

    #[test]
    fn test_atomic_save_backup_and_recovery() {
        let dir = env::temp_dir().join(format!("rsearch_settings_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let ini = dir.join("settings.ini");
        let bak = dir.join("settings.ini.bak");

        let mut s1 = AppSettings::default();
        s1.theme_mode = 1;
        s1.excludes = "node_modules".to_owned();
        s1.save_to_path(&ini);
        assert!(ini.exists());

        let mut s2 = s1.clone();
        s2.font_delta = 2;
        s2.save_to_path(&ini);
        assert!(bak.exists(), "second save should create .bak backup");

        // Simulate accidental deletion of settings.ini -> recovers automatically from .bak!
        let _ = fs::remove_file(&ini);
        let recovered = AppSettings::load_from_path(&ini);
        assert_eq!(recovered.theme_mode, 1);
        assert_eq!(recovered.excludes, "node_modules");
        assert!(ini.exists(), "recovery should restore settings.ini from .bak");

        let _ = fs::remove_dir_all(&dir);
    }
}
