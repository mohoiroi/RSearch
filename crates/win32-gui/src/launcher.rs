use std::cell::Cell;
use std::env;
use std::ffi::c_void;
use std::fs;
use std::mem;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

use fastfind_core::fold_diacritics;
use rustc_hash::FxHashSet;
use windows_sys::core::GUID;
use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
};

use crate::i18n::{is_en, tr};
use crate::shell::to_wide_null;

/// Built-in quick Windows system commands invoked from `/` menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemCommand {
    Lock,
    Sleep,
    MonitorOff,
    EmptyRecycleBin,
    OpenTerminal,
}

/// Kind of non-file quick-launch item surfaced alongside NTFS file results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LauncherAction {
    /// Launch a Windows application (`.lnk`, `.exe`, or `shell:AppsFolder\...`).
    OpenApp(String),
    /// Open a Windows Settings page (`ms-settings:...`) or system tool (`taskmgr`, `control`, ...).
    OpenSetting(String),
    /// Open a URL or web search query in the user's default browser.
    OpenUrl(String),
    /// Copy a computed math result directly to the clipboard.
    CopyCalc(String),
    /// Fill the search input with a filter prefix (from `/` quick command menu).
    FillQuery(String),
    /// Open the RSearch Options dialog (`Ctrl+P`).
    OpenOptions,
    /// Open a frequently/recently used NTFS file directly.
    OpenFile(String),
    /// Execute a quick Windows system action (Lock, Sleep, Monitor Off, Recycle Bin, Terminal).
    RunSystem(SystemCommand),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherItem {
    pub title: String,
    pub subtitle: String,
    pub kind_tag: &'static str,
    pub icon_hint: String,
    pub action: LauncherAction,
    pub score: i32,
}

#[derive(Debug, Clone)]
struct IndexedApp {
    name: String,
    folded_lower: String,
    acronym: String,
    target: String,
}

/// Lightweight in-memory catalog of installed Windows applications & Start Menu shortcuts.
/// Typical memory footprint: < 64 KiB for ~150 apps.
#[derive(Debug, Default)]
pub struct AppCatalog {
    apps: Vec<IndexedApp>,
}

impl AppCatalog {
    /// Scans Start Menu shortcut directories (depth <= 3) and adds essential built-in Windows apps.
    pub fn load() -> Self {
        let mut apps: Vec<IndexedApp> = Vec::with_capacity(160);
        let mut seen_lower: FxHashSet<String> = FxHashSet::with_capacity_and_hasher(256, Default::default());

        let mut push_app = |name: String, target: String| {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return;
            }
            let lower_key = trimmed.to_lowercase();
            // Skip uninstallers / help shortcuts that clutter launcher results.
            if lower_key.contains("uninstall")
                || lower_key.contains("gỡ cài đặt")
                || lower_key.starts_with("readme")
                || lower_key.contains("release notes")
            {
                return;
            }
            if !seen_lower.insert(lower_key) {
                return;
            }
            let folded_lower = fold_diacritics(trimmed).to_lowercase();
            let acronym = build_acronym(&folded_lower);
            apps.push(IndexedApp {
                name: trimmed.to_owned(),
                folded_lower,
                acronym,
                target,
            });
        };

        // 1. Start Menu (All Users + Current User, including top-level & Programs) + Desktop shortcuts
        let mut roots: Vec<(PathBuf, u8)> = Vec::new();
        if let Some(pd) = env::var_os("PROGRAMDATA") {
            roots.push((
                PathBuf::from(pd).join("Microsoft").join("Windows").join("Start Menu"),
                4,
            ));
        }
        if let Some(ad) = env::var_os("APPDATA") {
            roots.push((
                PathBuf::from(ad).join("Microsoft").join("Windows").join("Start Menu"),
                4,
            ));
        }
        if let Some(up) = env::var_os("USERPROFILE") {
            roots.push((PathBuf::from(up).join("Desktop"), 1));
        }
        if let Some(pub_dir) = env::var_os("PUBLIC") {
            roots.push((PathBuf::from(pub_dir).join("Desktop"), 1));
        }

        for (root, max_depth) in roots {
            collect_shortcuts(&root, 0, max_depth, &mut push_app);
        }

        // 1b. Windows `shell:AppsFolder` (discovers ALL Microsoft Store / UWP / MSIX & Start apps!)
        collect_apps_folder(&mut push_app);

        // 1c. Registered Win32 `App Paths` in HKLM + HKCU (apps without Start Menu shortcuts)
        collect_registry_app_paths(HKEY_LOCAL_MACHINE, &mut push_app);
        collect_registry_app_paths(HKEY_CURRENT_USER, &mut push_app);

        // 2. Built-in Windows apps & utilities (guaranteed available on Win10/11)
        const BUILTIN_APPS: &[(&str, &str)] = &[
            ("Settings (Cài đặt Windows)", "ms-settings:"),
            ("Task Manager (Trình quản lý tác vụ)", "taskmgr.exe"),
            ("Control Panel (Bảng điều khiển)", "control.exe"),
            ("Command Prompt (CMD)", "cmd.exe"),
            ("Windows PowerShell", "powershell.exe"),
            ("Windows Terminal", "wt.exe"),
            ("Calculator (Máy tính)", "calc.exe"),
            ("Notepad", "notepad.exe"),
            ("Paint", "mspaint.exe"),
            ("Snipping Tool (Chụp màn hình)", "ms-screenclip:"),
            ("File Explorer", "explorer.exe"),
            ("Registry Editor (Regedit)", "regedit.exe"),
            ("Device Manager (Quản lý thiết bị)", "devmgmt.msc"),
            ("Disk Management (Quản lý ổ đĩa)", "diskmgmt.msc"),
            ("Services (Dịch vụ Windows)", "services.msc"),
            ("Resource Monitor", "resmon.exe"),
            ("System Information", "msinfo32.exe"),
            ("Remote Desktop (MSTSC)", "mstsc.exe"),
            ("Microsoft Store", "ms-windows-store:"),
            ("Photos (Ảnh)", "ms-photos:"),
            ("Clock & Alarms (Đồng hồ)", "ms-clock:"),
            ("Camera (Máy ảnh)", "microsoft.windows.camera:"),
        ];
        for &(name, target) in BUILTIN_APPS {
            push_app(name.to_owned(), target.to_owned());
        }

        apps.sort_unstable_by(|a, b| a.folded_lower.cmp(&b.folded_lower));
        apps.shrink_to_fit();
        Self { apps }
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<LauncherItem> {
        let q = fold_diacritics(query.trim()).to_lowercase();
        if q.len() < 2 {
            return Vec::new();
        }
        let mut hits: Vec<LauncherItem> = Vec::new();
        for app in &self.apps {
            if let Some(score) = score_match(&app.folded_lower, &app.acronym, &q) {
                hits.push(LauncherItem {
                    title: app.name.clone(),
                    subtitle: app.target.clone(),
                    kind_tag: "Ứng dụng",
                    icon_hint: app.target.clone(),
                    action: LauncherAction::OpenApp(app.target.clone()),
                    score: score + 20,
                });
            }
        }
        hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.len().cmp(&b.title.len())));
        hits.truncate(limit);
        hits
    }
}

/// Enumerates `shell:AppsFolder` via COM `IShellItem` + `IEnumShellItems` so every Microsoft Store,
/// UWP, MSIX, and Win32 Start app that Windows Search sees is also indexed by RSearch.
fn collect_apps_folder(push: &mut impl FnMut(String, String)) {
    const IID_ISHELLITEM: GUID = GUID {
        data1: 0x4382_6D1E,
        data2: 0xE718,
        data3: 0x42EE,
        data4: [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE],
    };
    const BHID_ENUMITEMS: GUID = GUID {
        data1: 0x94F6_0519,
        data2: 0x2850,
        data3: 0x4924,
        data4: [0xAA, 0x5A, 0xD1, 0x5E, 0x84, 0x86, 0x87, 0x39],
    };
    const IID_IENUMSHELLITEMS: GUID = GUID {
        data1: 0x7062_9033,
        data2: 0xE363,
        data3: 0x4A28,
        data4: [0xA5, 0x67, 0x0D, 0xB7, 0x80, 0x06, 0xE6, 0xD7],
    };
    const SIGDN_NORMALDISPLAY: u32 = 0;
    const SIGDN_PARENTRELATIVEPARSING: u32 = 0x8001_8001;

    type ShCreateItemFn =
        unsafe extern "system" fn(*const u16, *mut c_void, *const GUID, *mut *mut c_void) -> i32;
    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
    type BindToHandlerFn = unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const GUID,
        *const GUID,
        *mut *mut c_void,
    ) -> i32;
    type GetDisplayNameFn = unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16) -> i32;
    type EnumNextFn =
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut u32) -> i32;

    let dll = to_wide_null("shell32.dll");
    // SAFETY: Loading `SHCreateItemFromParsingName` from standard `shell32.dll` and enumerating `shell:AppsFolder`.
    unsafe {
        let m = LoadLibraryW(dll.as_ptr());
        if m.is_null() {
            return;
        }
        let Some(p) = GetProcAddress(m, b"SHCreateItemFromParsingName\0".as_ptr()) else {
            return;
        };
        let create_item: ShCreateItemFn = mem::transmute(p);

        let hr_co = CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let folder_w = to_wide_null("shell:AppsFolder");
        let mut folder: *mut c_void = ptr::null_mut();
        if create_item(folder_w.as_ptr(), ptr::null_mut(), &IID_ISHELLITEM, &mut folder) == 0
            && !folder.is_null()
        {
            let f_vtbl = *(folder as *const *const usize);
            let bind_fn: BindToHandlerFn = mem::transmute(*f_vtbl.add(3));
            let f_release: ReleaseFn = mem::transmute(*f_vtbl.add(2));

            let mut enumerator: *mut c_void = ptr::null_mut();
            if bind_fn(
                folder,
                ptr::null_mut(),
                &BHID_ENUMITEMS,
                &IID_IENUMSHELLITEMS,
                &mut enumerator,
            ) == 0
                && !enumerator.is_null()
            {
                let e_vtbl = *(enumerator as *const *const usize);
                let next_fn: EnumNextFn = mem::transmute(*e_vtbl.add(3));
                let e_release: ReleaseFn = mem::transmute(*e_vtbl.add(2));

                loop {
                    let mut item: *mut c_void = ptr::null_mut();
                    let mut fetched: u32 = 0;
                    if next_fn(enumerator, 1, &mut item, &mut fetched) != 0
                        || fetched == 0
                        || item.is_null()
                    {
                        break;
                    }
                    let i_vtbl = *(item as *const *const usize);
                    let get_name: GetDisplayNameFn = mem::transmute(*i_vtbl.add(5));
                    let i_release: ReleaseFn = mem::transmute(*i_vtbl.add(2));

                    let mut name_ptr: *mut u16 = ptr::null_mut();
                    let mut aumid_ptr: *mut u16 = ptr::null_mut();
                    let ok1 = get_name(item, SIGDN_NORMALDISPLAY, &mut name_ptr) == 0
                        && !name_ptr.is_null();
                    let ok2 = get_name(item, SIGDN_PARENTRELATIVEPARSING, &mut aumid_ptr) == 0
                        && !aumid_ptr.is_null();
                    if ok1 && ok2 {
                        let name = read_wide_z(name_ptr);
                        let aumid = read_wide_z(aumid_ptr);
                        if !name.is_empty() && !aumid.is_empty() {
                            push(name, format!("shell:AppsFolder\\{aumid}"));
                        }
                    }
                    if !name_ptr.is_null() {
                        CoTaskMemFree(name_ptr.cast::<c_void>());
                    }
                    if !aumid_ptr.is_null() {
                        CoTaskMemFree(aumid_ptr.cast::<c_void>());
                    }
                    i_release(item);
                }
                e_release(enumerator);
            }
            f_release(folder);
        }
        if hr_co == 0 || hr_co == 1 {
            CoUninitialize();
        }
    }
}

unsafe fn read_wide_z(ptr: *const u16) -> String {
    let mut len = 0usize;
    // SAFETY: Caller passes a valid NUL-terminated UTF-16 string from COM.
    unsafe {
        while *ptr.add(len) != 0 && len < 512 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

/// Reads installed Win32 executables from `SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths`.
fn collect_registry_app_paths(root: HKEY, push: &mut impl FnMut(String, String)) {
    let sub = to_wide_null(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths");
    let mut hkey: HKEY = ptr::null_mut();
    // SAFETY: Opening read-only registry key for App Paths enumeration.
    if unsafe { RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_READ, &mut hkey) } != 0 || hkey.is_null() {
        return;
    }
    let mut idx = 0u32;
    let mut name_buf = [0u16; 260];
    loop {
        let mut name_len = name_buf.len() as u32;
        // SAFETY: Enumerating subkey names under `hkey`.
        let st = unsafe {
            RegEnumKeyExW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut name_len,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if st != 0 {
            break;
        }
        idx += 1;
        let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let sub_w = to_wide_null(&sub_name);
        let mut hsub: HKEY = ptr::null_mut();
        // SAFETY: Opening subkey to read its default `(Default)` executable path.
        if unsafe { RegOpenKeyExW(hkey, sub_w.as_ptr(), 0, KEY_READ, &mut hsub) } == 0
            && !hsub.is_null()
        {
            let mut val_type = 0u32;
            let mut val_buf = [0u16; 520];
            let mut val_bytes = (val_buf.len() * 2) as u32;
            // SAFETY: Querying default string value.
            let q = unsafe {
                RegQueryValueExW(
                    hsub,
                    ptr::null(),
                    ptr::null_mut(),
                    &mut val_type,
                    val_buf.as_mut_ptr().cast::<u8>(),
                    &mut val_bytes,
                )
            };
            // SAFETY: Closing subkey handle.
            unsafe {
                RegCloseKey(hsub);
            }
            if q == 0 && (val_type == REG_SZ || val_type == 2) && val_bytes >= 2 {
                let wlen = (val_bytes as usize / 2).saturating_sub(1);
                let exe_path = String::from_utf16_lossy(&val_buf[..wlen])
                    .trim_matches('"')
                    .trim()
                    .to_owned();
                if !exe_path.is_empty() && Path::new(&exe_path).exists() {
                    let stem = sub_name
                        .strip_suffix(".exe")
                        .or_else(|| sub_name.strip_suffix(".EXE"))
                        .unwrap_or(&sub_name)
                        .to_owned();
                    push(stem, exe_path);
                }
            }
        }
    }
    // SAFETY: Closing App Paths parent key.
    unsafe {
        RegCloseKey(hkey);
    }
}

fn collect_shortcuts(dir: &Path, depth: u8, max_depth: u8, push: &mut impl FnMut(String, String)) {
    if depth > max_depth {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_shortcuts(&path, depth + 1, max_depth, push);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
        {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                push(stem.to_owned(), path.to_string_lossy().into_owned());
            }
        }
    }
}

struct SettingEntry {
    title: &'static str,
    keywords: &'static str,
    uri: &'static str,
}

/// Curated Windows 10/11 Settings catalog with bilingual Vietnamese + English search keywords.
const WINDOWS_SETTINGS: &[SettingEntry] = &[
    SettingEntry { title: "Wi-Fi", keywords: "wifi mang khong day network wireless", uri: "ms-settings:network-wifi" },
    SettingEntry { title: "Bluetooth & thiết bị", keywords: "bluetooth devices tai nghe chuot ban phim loa", uri: "ms-settings:bluetooth" },
    SettingEntry { title: "Màn hình (Display)", keywords: "display screen man hinh do phan giai hz scale brightness do sang", uri: "ms-settings:display" },
    SettingEntry { title: "Ánh sáng đêm (Night Light)", keywords: "night light anh sang dem loc anh sang xanh", uri: "ms-settings:nightlight" },
    SettingEntry { title: "Âm thanh (Sound)", keywords: "sound audio volume am thanh loa mic microphone", uri: "ms-settings:sound" },
    SettingEntry { title: "Thông báo (Notifications)", keywords: "notifications thong bao do not disturb", uri: "ms-settings:notifications" },
    SettingEntry { title: "Pin & Nguồn điện (Power & Battery)", keywords: "power battery sleep pin nguon dien tiet kiem", uri: "ms-settings:powersleep" },
    SettingEntry { title: "Lưu trữ (Storage)", keywords: "storage disk luu tru don rac o cung", uri: "ms-settings:storagesense" },
    SettingEntry { title: "Windows Update (Cập nhật)", keywords: "windows update cap nhat he thong", uri: "ms-settings:windowsupdate" },
    SettingEntry { title: "Ứng dụng đã cài (Installed Apps)", keywords: "apps features uninstall go cai dat ung dung phan mem", uri: "ms-settings:appsfeatures" },
    SettingEntry { title: "Ứng dụng mặc định (Default Apps)", keywords: "default apps ung dung mac dinh trinh duyet", uri: "ms-settings:defaultapps" },
    SettingEntry { title: "Ứng dụng khởi động (Startup Apps)", keywords: "startup apps khoi dong cung windows", uri: "ms-settings:startupapps" },
    SettingEntry { title: "Mạng & Internet (Network)", keywords: "network internet ethernet lan mang", uri: "ms-settings:network-status" },
    SettingEntry { title: "VPN", keywords: "vpn mang ao", uri: "ms-settings:network-vpn" },
    SettingEntry { title: "Proxy", keywords: "proxy mang", uri: "ms-settings:network-proxy" },
    SettingEntry { title: "Cá nhân hóa & Hình nền", keywords: "personalization background wallpaper hinh nen giao dien", uri: "ms-settings:personalization-background" },
    SettingEntry { title: "Màu sắc & Chế độ tối (Colors / Dark Mode)", keywords: "colors dark mode light mode mau sac che do toi", uri: "ms-settings:colors" },
    SettingEntry { title: "Thanh tác vụ (Taskbar)", keywords: "taskbar thanh tac vu", uri: "ms-settings:taskbar" },
    SettingEntry { title: "Phông chữ (Fonts)", keywords: "fonts phong chu font", uri: "ms-settings:fonts" },
    SettingEntry { title: "Ngày & Giờ (Date & Time)", keywords: "date time clock ngay gio mui gio", uri: "ms-settings:dateandtime" },
    SettingEntry { title: "Ngôn ngữ & Bàn phím", keywords: "language keyboard ngon ngu ban phim tieng viet", uri: "ms-settings:regionlanguage" },
    SettingEntry { title: "Tài khoản & Đăng nhập (Accounts / PIN)", keywords: "accounts sign in password pin tai khoan mat khau", uri: "ms-settings:signinoptions" },
    SettingEntry { title: "Bảo mật Windows (Windows Security)", keywords: "windows security defender antivirus virus bao mat diet virus", uri: "ms-settings:windowsdefender" },
    SettingEntry { title: "Quyền riêng tư (Privacy)", keywords: "privacy quyen rieng tu", uri: "ms-settings:privacy" },
    SettingEntry { title: "Máy in & Máy quét (Printers)", keywords: "printers scanners may in", uri: "ms-settings:printers" },
    SettingEntry { title: "Chuột (Mouse)", keywords: "mouse pointer chuot toc do chuot", uri: "ms-settings:mousetouchpad" },
    SettingEntry { title: "Bàn di chuột (Touchpad)", keywords: "touchpad ban di chuot", uri: "ms-settings:devices-touchpad" },
    SettingEntry { title: "Chế độ trò chơi (Game Mode)", keywords: "gaming game mode choi game", uri: "ms-settings:gaming-gamemode" },
    SettingEntry { title: "Giới thiệu máy tính (About PC)", keywords: "about system specs cau hinh ram cpu thong tin may", uri: "ms-settings:about" },
    SettingEntry { title: "Khôi phục hệ thống (Recovery / Reset)", keywords: "recovery reset khoi phuc cai lai win", uri: "ms-settings:recovery" },
    SettingEntry { title: "Chế độ nhà phát triển (Developer Mode)", keywords: "developer mode lap trinh phat trien", uri: "ms-settings:developers" },
    SettingEntry { title: "Clipboard (Lịch sử sao chép)", keywords: "clipboard lich su copy sao chep", uri: "ms-settings:clipboard" },
    SettingEntry { title: "Biến môi trường (Environment Variables)", keywords: "environment variables path bien moi truong", uri: "rundll32.exe sysdm.cpl,EditEnvironmentVariables" },
];

fn search_windows_settings(query: &str, limit: usize) -> Vec<LauncherItem> {
    let q = fold_diacritics(query.trim()).to_lowercase();
    if q.len() < 2 {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for s in WINDOWS_SETTINGS {
        let title_folded = fold_diacritics(s.title).to_lowercase();
        let acronym = build_acronym(&title_folded);
        let best = score_match(&title_folded, &acronym, &q)
            .into_iter()
            .chain(
                s.keywords
                    .split_whitespace()
                    .filter_map(|kw| score_match(kw, "", &q).map(|sc| sc - 10)),
            )
            .max();
        if let Some(score) = best {
            hits.push(LauncherItem {
                title: s.title.to_owned(),
                subtitle: s.uri.to_owned(),
                kind_tag: tr("Cài đặt", "Settings"),
                icon_hint: "shell32.dll".to_owned(),
                action: LauncherAction::OpenSetting(s.uri.to_owned()),
                score,
            });
        }
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.len().cmp(&b.title.len())));
    hits.truncate(limit);
    hits
}

/// Evaluates explicit web prefixes (`g:`, `yt:`, `wiki:`, `ddg:`), direct URLs (`youtube.com`),
/// or returns a fallback Google search action.
pub fn build_web_items(query: &str) -> (Vec<LauncherItem>, Option<LauncherItem>) {
    let trimmed = query.trim();
    if trimmed.len() < 2 {
        return (Vec::new(), None);
    }

    let lower = trimmed.to_ascii_lowercase();
    // 1. Explicit web search prefixes
    let prefix_targets: &[(&str, &str, &str)] = &[
        ("g:", tr("Tìm trên Google", "Search Google"), "https://www.google.com/search?q="),
        ("gg:", tr("Tìm trên Google", "Search Google"), "https://www.google.com/search?q="),
        ("yt:", tr("Tìm trên YouTube", "Search YouTube"), "https://www.youtube.com/results?search_query="),
        ("wiki:", tr("Tìm trên Wikipedia", "Search Wikipedia"), tr("https://vi.wikipedia.org/w/index.php?search=", "https://en.wikipedia.org/w/index.php?search=")),
        ("ddg:", tr("Tìm trên DuckDuckGo", "Search DuckDuckGo"), "https://duckduckgo.com/?q="),
    ];
    for &(pfx, label, base_url) in prefix_targets {
        if let Some(rest) = lower.strip_prefix(pfx) {
            let term = trimmed[pfx.len()..].trim();
            if !term.is_empty() && !rest.trim().is_empty() {
                let url = format!("{base_url}{}", url_encode(term));
                return (
                    vec![LauncherItem {
                        title: format!("{label}: {term}"),
                        subtitle: url.clone(),
                        kind_tag: "Web",
                        icon_hint: ".html".to_owned(),
                        action: LauncherAction::OpenUrl(url),
                        score: 200,
                    }],
                    None,
                );
            }
        }
    }

    // 2. Direct URL or domain (e.g. `https://...`, `github.com`, `vnexpress.net`)
    if is_direct_url(trimmed) {
        let url = if lower.starts_with("http://") || lower.starts_with("https://") {
            trimmed.to_owned()
        } else {
            format!("https://{trimmed}")
        };
        return (
            vec![LauncherItem {
                title: format!("{}: {trimmed}", tr("Mở trang web", "Open website")),
                subtitle: url.clone(),
                kind_tag: "Web",
                icon_hint: ".html".to_owned(),
                action: LauncherAction::OpenUrl(url),
                score: 190,
            }],
            None,
        );
    }

    // 3. Fallback Google search item (only when query has no file-specific operator syntax)
    let has_file_syntax = lower.contains("ext:")
        || lower.contains("size:")
        || lower.contains("dm:")
        || lower.contains("content:")
        || lower.contains("folder:")
        || lower.contains("file:")
        || lower.contains("path:")
        || lower.contains("regex:")
        || trimmed.contains('\\')
        || trimmed.contains('*');
    if !has_file_syntax {
        let url = google_search_url(trimmed);
        let fallback = LauncherItem {
            title: format!("{}: {trimmed}", tr("Tìm trên Google", "Search Google")),
            subtitle: tr("Nhấn Enter hoặc Shift+Enter để mở trình duyệt", "Press Enter or Shift+Enter to open in browser").to_owned(),
            kind_tag: "Web",
            icon_hint: ".html".to_owned(),
            action: LauncherAction::OpenUrl(url),
            score: 1,
        };
        return (Vec::new(), Some(fallback));
    }

    (Vec::new(), None)
}

pub fn google_search_url(query: &str) -> String {
    format!("https://www.google.com/search?q={}", url_encode(query.trim()))
}

fn is_direct_url(s: &str) -> bool {
    if s.contains(char::is_whitespace) {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return true;
    }
    const TLDS: &[&str] = &[
        ".com", ".net", ".org", ".vn", ".io", ".dev", ".ai", ".edu", ".gov", ".app", ".co",
    ];
    if let Some((host, _)) = lower.split_once('/').or(Some((lower.as_str(), ""))) {
        if host.len() >= 4 && !host.starts_with('.') && TLDS.iter().any(|t| host.ends_with(t)) {
            return true;
        }
    }
    false
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Combined query across Slash Commands (`/`), Calculator, Direct Web/URL, Frecency Files,
/// Windows Apps, and Windows Settings. Runs in < 0.2ms on the UI thread with zero disk I/O.
pub fn search_launcher(
    catalog: &AppCatalog,
    frecency: &FrecencyStore,
    query: &str,
    include_web_fallback: bool,
) -> Vec<LauncherItem> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // 0. Interactive `/` quick command & filter menu (zero memorization!)
    if trimmed.starts_with('/') {
        return search_slash_commands(trimmed);
    }

    let mut top: Vec<LauncherItem> = Vec::new();

    // 1. Instant Calculator & Unit/Color Converter (highest priority)
    if let Some(val) = eval_math_expression(trimmed) {
        let formatted = format_calc_number(val);
        top.push(LauncherItem {
            title: format!("= {formatted}"),
            subtitle: format!("{trimmed}  ({})", tr("Enter để sao chép kết quả", "Press Enter to copy result")),
            kind_tag: "Tính toán",
            icon_hint: "calc.exe".to_owned(),
            action: LauncherAction::CopyCalc(formatted),
            score: 300,
        });
    } else if let Some((display, copy_val, detail)) = eval_unit_or_color_conversion(trimmed) {
        top.push(LauncherItem {
            title: display,
            subtitle: format!("{detail}  (Enter để sao chép)"),
            kind_tag: "Quy đổi",
            icon_hint: "calc.exe".to_owned(),
            action: LauncherAction::CopyCalc(copy_val),
            score: 300,
        });
    }

    // 2. Explicit Web / Direct URL
    let (mut web_top, web_fallback) = build_web_items(trimmed);
    top.append(&mut web_top);

    // 3. Windows Apps + Windows Settings + Learned Frequent Files (boosted by Frecency)
    let lower = trimmed.to_ascii_lowercase();
    let skip_apps_settings = lower.starts_with("g:")
        || lower.starts_with("gg:")
        || lower.starts_with("yt:")
        || lower.starts_with("wiki:")
        || lower.starts_with("ddg:")
        || lower.contains("ext:")
        || lower.contains("size:")
        || lower.contains("dm:")
        || lower.contains("content:")
        || lower.contains("folder:")
        || lower.contains("file:")
        || lower.contains("regex:")
        || lower.contains("sort:")
        || trimmed.contains('\\');

    if !skip_apps_settings {
        let mut mixed = catalog.search(trimmed, 6);
        mixed.extend(search_windows_settings(trimmed, 4));
        for item in &mut mixed {
            let target = match &item.action {
                LauncherAction::OpenApp(t) | LauncherAction::OpenSetting(t) => t.as_str(),
                _ => "",
            };
            item.score += frecency.boost_for_query(target, trimmed);
        }
        mixed.extend(frecency.search_files(trimmed, 3));
        mixed.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.len().cmp(&b.title.len())));
        mixed.truncate(6);
        top.extend(mixed);
    }

    if include_web_fallback {
        if let Some(fb) = web_fallback {
            top.push(fb);
        }
    }

    top
}

enum SlashAction {
    Fill(&'static str),
    Options,
    System(SystemCommand),
}

struct SlashCmd {
    cmd: &'static str,
    title: &'static str,
    subtitle: &'static str,
    keywords: &'static str,
    action: SlashAction,
}

const SLASH_COMMANDS: &[SlashCmd] = &[
    SlashCmd { cmd: "/cài đặt", title: "/cài đặt — Mở Cài đặt RSearch", subtitle: "Tùy chỉnh phím tắt, giao diện, mở một chạm & Service (Ctrl+P)", keywords: "cai dat cd setting settings options tuy chon", action: SlashAction::Options },
    SlashCmd { cmd: "/nội dung", title: "/nội dung — Tìm chữ bên trong file", subtitle: "Tìm văn bản trong file .txt, .md, .rs, .js, .json, .csv, .log...", keywords: "noi dung content ben trong chu van ban text code", action: SlashAction::Fill("content:") },
    SlashCmd { cmd: "/tài liệu", title: "/tài liệu — Lọc Tài liệu", subtitle: "PDF, Word, Excel, PowerPoint, Markdown, TXT...", keywords: "tai lieu doc pdf word excel ppt van ban", action: SlashAction::Fill("doc: ") },
    SlashCmd { cmd: "/ảnh", title: "/ảnh — Lọc Hình ảnh", subtitle: "JPG, PNG, WEBP, SVG, HEIC, PSD...", keywords: "anh hinh anh pic image photo jpg png", action: SlashAction::Fill("pic: ") },
    SlashCmd { cmd: "/video", title: "/video — Lọc Video", subtitle: "MP4, MKV, MOV, AVI, WEBM...", keywords: "video phim clip mp4 mkv", action: SlashAction::Fill("video: ") },
    SlashCmd { cmd: "/âm thanh", title: "/âm thanh — Lọc Nhạc & Âm thanh", subtitle: "MP3, FLAC, WAV, M4A, OGG...", keywords: "am thanh nhac audio music mp3", action: SlashAction::Fill("audio: ") },
    SlashCmd { cmd: "/file nén", title: "/file nén — Lọc Tệp nén", subtitle: "ZIP, RAR, 7Z, TAR, GZ...", keywords: "file nen tep nen zip rar 7z archive", action: SlashAction::Fill("zip: ") },
    SlashCmd { cmd: "/thư mục", title: "/thư mục — Chỉ tìm Thư mục", subtitle: "Chỉ hiển thị các thư mục (Folder)", keywords: "thu muc folder dir directory", action: SlashAction::Fill("folder: ") },
    SlashCmd { cmd: "/ứng dụng", title: "/ứng dụng — Chỉ tìm File chạy", subtitle: "EXE, MSI, BAT, LNK, CMD...", keywords: "ung dung phan mem exe app", action: SlashAction::Fill("exe: ") },
    SlashCmd { cmd: "/hôm nay", title: "/hôm nay — File sửa hôm nay", subtitle: "Tìm các tệp vừa tạo hoặc sửa trong hôm nay", keywords: "hom nay today moi nhat gan day", action: SlashAction::Fill("dm:today ") },
    SlashCmd { cmd: "/tuần này", title: "/tuần này — File sửa tuần này", subtitle: "Tìm các tệp sửa trong 7 ngày gần nhất", keywords: "tuan nay thisweek 7 ngay", action: SlashAction::Fill("dm:thisweek ") },
    SlashCmd { cmd: "/file lớn", title: "/file lớn — File nặng > 50 MB", subtitle: "Tìm nhanh file dung lượng lớn hơn 50 MB", keywords: "file lon nang dung luong size 50mb", action: SlashAction::Fill("size:>50mb ") },
    SlashCmd { cmd: "/rất lớn", title: "/rất lớn — File rất nặng > 500 MB", subtitle: "Tìm nhanh file dung lượng lớn hơn 500 MB", keywords: "rat lon sieu nang 500mb gb", action: SlashAction::Fill("size:>500mb ") },
    SlashCmd { cmd: "/mới", title: "/mới — Sắp xếp mới sửa nhất", subtitle: "Xếp kết quả theo thời gian chỉnh sửa mới nhất (sort:dm)", keywords: "moi sort dm date newest sap xep", action: SlashAction::Fill("sort:dm ") },
    SlashCmd { cmd: "/nặng", title: "/nặng — Sắp xếp dung lượng lớn nhất", subtitle: "Xếp kết quả theo kích thước giảm dần (sort:size)", keywords: "nang lon nhat sort size largest sap xep", action: SlashAction::Fill("sort:size ") },
    SlashCmd { cmd: "/a-z", title: "/a-z — Sắp xếp theo tên A–Z", subtitle: "Xếp kết quả theo thứ tự bảng chữ cái (sort:name)", keywords: "az a-z ten sort name sap xep", action: SlashAction::Fill("sort:name ") },
    SlashCmd { cmd: "/khóa máy", title: "/khóa máy — Khóa màn hình Windows", subtitle: "Khóa phiên làm việc ngay lập tức (Lock)", keywords: "khoa may lock man hinh screen", action: SlashAction::System(SystemCommand::Lock) },
    SlashCmd { cmd: "/ngủ", title: "/ngủ — Đưa máy vào chế độ Ngủ (Sleep)", subtitle: "Tạm dừng máy tiết kiệm điện", keywords: "ngu sleep tam dung", action: SlashAction::System(SystemCommand::Sleep) },
    SlashCmd { cmd: "/tắt màn hình", title: "/tắt màn hình — Tắt đèn màn hình ngay", subtitle: "Tắt màn hình nhưng máy vẫn chạy (di chuột để bật lại)", keywords: "tat man hinh monitor off screen", action: SlashAction::System(SystemCommand::MonitorOff) },
    SlashCmd { cmd: "/dọn thùng rác", title: "/dọn thùng rác — Làm trống Recycle Bin", subtitle: "Hiện xác nhận của Windows trước khi xóa sạch thùng rác", keywords: "don thung rac recycle bin xoa rac empty", action: SlashAction::System(SystemCommand::EmptyRecycleBin) },
    SlashCmd { cmd: "/mở terminal", title: "/mở terminal — Mở Windows Terminal / PowerShell", subtitle: "Khởi chạy nhanh cửa sổ dòng lệnh", keywords: "mo terminal powershell cmd wt", action: SlashAction::System(SystemCommand::OpenTerminal) },
    SlashCmd { cmd: "/google", title: "/google — Tìm trên Google", subtitle: "Mở tìm kiếm Google với từ khóa bạn gõ", keywords: "google web tim kiem gg", action: SlashAction::Fill("g: ") },
    SlashCmd { cmd: "/youtube", title: "/youtube — Tìm trên YouTube", subtitle: "Mở tìm kiếm video trên YouTube", keywords: "youtube yt video xem", action: SlashAction::Fill("yt: ") },
    SlashCmd { cmd: "/wikipedia", title: "/wikipedia — Tra cứu Wikipedia", subtitle: "Tìm bài viết trên Wikipedia tiếng Việt", keywords: "wikipedia wiki tra cuu", action: SlashAction::Fill("wiki: ") },
];

const SLASH_COMMANDS_EN: &[SlashCmd] = &[
    SlashCmd { cmd: "/settings", title: "/settings — Open RSearch Settings", subtitle: "Customize hotkey, theme, single-click & background Service (Ctrl+P)", keywords: "cai dat cd setting settings options preferences", action: SlashAction::Options },
    SlashCmd { cmd: "/content", title: "/content — Search text inside files", subtitle: "Find text inside .txt, .md, .rs, .js, .json, .csv, .log...", keywords: "noi dung content inside text code grep", action: SlashAction::Fill("content:") },
    SlashCmd { cmd: "/docs", title: "/docs — Filter Documents", subtitle: "PDF, Word, Excel, PowerPoint, Markdown, TXT...", keywords: "tai lieu doc docs document pdf word excel ppt", action: SlashAction::Fill("doc: ") },
    SlashCmd { cmd: "/images", title: "/images — Filter Images", subtitle: "JPG, PNG, WEBP, SVG, HEIC, PSD...", keywords: "anh hinh anh pic image images photo jpg png", action: SlashAction::Fill("pic: ") },
    SlashCmd { cmd: "/videos", title: "/videos — Filter Videos", subtitle: "MP4, MKV, MOV, AVI, WEBM...", keywords: "video videos movie clip mp4 mkv", action: SlashAction::Fill("video: ") },
    SlashCmd { cmd: "/audio", title: "/audio — Filter Music & Audio", subtitle: "MP3, FLAC, WAV, M4A, OGG...", keywords: "am thanh nhac audio music mp3", action: SlashAction::Fill("audio: ") },
    SlashCmd { cmd: "/archives", title: "/archives — Filter Archives", subtitle: "ZIP, RAR, 7Z, TAR, GZ...", keywords: "file nen archive archives zip rar 7z", action: SlashAction::Fill("zip: ") },
    SlashCmd { cmd: "/folders", title: "/folders — Folders only", subtitle: "Show folders / directories only", keywords: "thu muc folder folders dir directory", action: SlashAction::Fill("folder: ") },
    SlashCmd { cmd: "/apps", title: "/apps — Executables only", subtitle: "EXE, MSI, BAT, LNK, CMD...", keywords: "ung dung phan mem exe app apps", action: SlashAction::Fill("exe: ") },
    SlashCmd { cmd: "/today", title: "/today — Modified today", subtitle: "Find files created or modified today", keywords: "hom nay today recent latest", action: SlashAction::Fill("dm:today ") },
    SlashCmd { cmd: "/week", title: "/week — Modified this week", subtitle: "Find files modified in the last 7 days", keywords: "tuan nay week thisweek 7 days", action: SlashAction::Fill("dm:thisweek ") },
    SlashCmd { cmd: "/large", title: "/large — Large files > 50 MB", subtitle: "Quickly find files larger than 50 MB", keywords: "file lon large big size 50mb", action: SlashAction::Fill("size:>50mb ") },
    SlashCmd { cmd: "/huge", title: "/huge — Huge files > 500 MB", subtitle: "Quickly find files larger than 500 MB", keywords: "rat lon huge giant 500mb gb", action: SlashAction::Fill("size:>500mb ") },
    SlashCmd { cmd: "/newest", title: "/newest — Sort by newest modified", subtitle: "Sort results by most recently modified (sort:dm)", keywords: "moi sort dm date newest recent", action: SlashAction::Fill("sort:dm ") },
    SlashCmd { cmd: "/largest", title: "/largest — Sort by largest size", subtitle: "Sort results by descending file size (sort:size)", keywords: "nang largest biggest sort size", action: SlashAction::Fill("sort:size ") },
    SlashCmd { cmd: "/a-z", title: "/a-z — Sort alphabetically A–Z", subtitle: "Sort results alphabetically by name (sort:name)", keywords: "az a-z name sort alpha", action: SlashAction::Fill("sort:name ") },
    SlashCmd { cmd: "/lock", title: "/lock — Lock Windows", subtitle: "Lock your Windows session immediately", keywords: "khoa may lock screen", action: SlashAction::System(SystemCommand::Lock) },
    SlashCmd { cmd: "/sleep", title: "/sleep — Sleep PC", subtitle: "Put your computer into Sleep mode", keywords: "ngu sleep suspend", action: SlashAction::System(SystemCommand::Sleep) },
    SlashCmd { cmd: "/screenoff", title: "/screenoff — Turn off display", subtitle: "Turn off monitor immediately (move mouse to wake)", keywords: "tat man hinh monitor screen off", action: SlashAction::System(SystemCommand::MonitorOff) },
    SlashCmd { cmd: "/emptybin", title: "/emptybin — Empty Recycle Bin", subtitle: "Show Windows confirmation to empty the Recycle Bin", keywords: "don thung rac recycle bin empty trash", action: SlashAction::System(SystemCommand::EmptyRecycleBin) },
    SlashCmd { cmd: "/terminal", title: "/terminal — Open Terminal", subtitle: "Launch Windows Terminal / PowerShell", keywords: "mo terminal powershell cmd wt", action: SlashAction::System(SystemCommand::OpenTerminal) },
    SlashCmd { cmd: "/google", title: "/google — Search Google", subtitle: "Open a Google search in your browser", keywords: "google web search gg", action: SlashAction::Fill("g: ") },
    SlashCmd { cmd: "/youtube", title: "/youtube — Search YouTube", subtitle: "Search videos on YouTube", keywords: "youtube yt video", action: SlashAction::Fill("yt: ") },
    SlashCmd { cmd: "/wiki", title: "/wiki — Search Wikipedia", subtitle: "Look up articles on Wikipedia", keywords: "wikipedia wiki lookup", action: SlashAction::Fill("wiki: ") },
];

/// Returns `/` quick commands filtered by diacritic-insensitive match (Vietnamese or English).
pub fn search_slash_commands(query: &str) -> Vec<LauncherItem> {
    let raw = query.trim().trim_start_matches('/');
    let q = fold_diacritics(raw).to_lowercase();
    let mut out = Vec::new();
    let list = if is_en() { SLASH_COMMANDS_EN } else { SLASH_COMMANDS };

    for (idx, c) in list.iter().enumerate() {
        let score = if q.is_empty() {
            200 - (idx as i32)
        } else {
            let cmd_f = fold_diacritics(c.cmd.trim_start_matches('/')).to_lowercase();
            let title_f = fold_diacritics(c.title).to_lowercase();
            score_match(&cmd_f, "", &q)
                .or_else(|| score_match(&title_f, "", &q).map(|s| s - 5))
                .or_else(|| {
                    c.keywords
                        .split_whitespace()
                        .filter_map(|kw| score_match(kw, "", &q).map(|s| s - 12))
                        .max()
                })
                .unwrap_or(0)
        };
        if score <= 0 {
            continue;
        }
        let (kind_tag, action) = match c.action {
            SlashAction::Fill(pfx) => (tr("Lệnh nhanh", "Command"), LauncherAction::FillQuery(pfx.to_owned())),
            SlashAction::Options => (tr("Lệnh nhanh", "Command"), LauncherAction::OpenOptions),
            SlashAction::System(cmd) => (tr("Hệ thống", "System"), LauncherAction::RunSystem(cmd)),
        };
        out.push(LauncherItem {
            title: c.title.to_owned(),
            subtitle: c.subtitle.to_owned(),
            kind_tag,
            icon_hint: "shell32.dll".to_owned(),
            action,
            score,
        });
    }
    out.sort_by(|a, b| b.score.cmp(&a.score));
    out
}

pub const FRECENCY_KIND_FILE: u8 = 0;
pub const FRECENCY_KIND_APP: u8 = 1;
pub const FRECENCY_KIND_SETTING: u8 = 2;

const MAX_FRECENCY_ENTRIES: usize = 120;
/// TTL (seconds) for cached `fs::metadata` checks on `FRECENCY_KIND_FILE` entries to avoid
/// synchronous disk I/O on the UI thread during rapid clicks or keystrokes.
const FS_META_CACHE_TTL_SECS: u64 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrecencyEntry {
    pub kind: u8,
    pub target: String,
    pub title: String,
    folded_lower: String,
    acronym: String,
    last_query: String,
    pub count: u32,
    pub last_used: u64,
    cached_fs: Cell<Option<(bool, bool, u64)>>,
}

/// Lightweight persistent frequency + recency store (`%LOCALAPPDATA%\RSearch\frecency.tsv`, ~5 KB).
#[derive(Debug, Default, Clone)]
pub struct FrecencyStore {
    entries: Vec<FrecencyEntry>,
}

impl FrecencyStore {
    pub fn load() -> Self {
        let Some(path) = frecency_file_path() else {
            return Self::default();
        };
        match fs::read_to_string(path) {
            Ok(text) => Self::from_tsv(&text),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let Some(path) = frecency_file_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let tmp_path = PathBuf::from(tmp_os);
        if fs::write(&tmp_path, self.to_tsv()).is_ok() {
            let _ = fs::remove_file(&path);
            if fs::rename(&tmp_path, &path).is_err() {
                let _ = fs::remove_file(&tmp_path);
            }
        }
    }

    #[allow(dead_code)]
    pub fn record(&mut self, kind: u8, target: &str, title: &str) {
        self.record_with_query(kind, target, title, "");
    }

    /// Records a launch along with the search query prefix that led to it, enabling query-affinity boosting.
    pub fn record_with_query(&mut self, kind: u8, target: &str, title: &str, query: &str) {
        let target_clean = target.replace(['\t', '\r', '\n'], "");
        let title_clean = title.replace(['\t', '\r', '\n'], "");
        if target_clean.is_empty() || title_clean.is_empty() {
            return;
        }
        let q_clean = fold_diacritics(query.trim())
            .to_lowercase()
            .replace(['\t', '\r', '\n'], "");
        let q_clean: String = q_clean.chars().take(32).collect();
        let now = unix_now_secs();
        let folded_lower = fold_diacritics(&title_clean).to_lowercase();
        let acronym = build_acronym(&folded_lower);
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| e.kind == kind && e.target.eq_ignore_ascii_case(&target_clean))
        {
            existing.count = existing.count.saturating_add(1);
            existing.last_used = now;
            existing.title = title_clean;
            existing.folded_lower = folded_lower;
            existing.acronym = acronym;
            if q_clean.len() >= 2 {
                existing.last_query = q_clean;
            }
            existing.cached_fs.set(None);
        } else {
            self.entries.push(FrecencyEntry {
                kind,
                target: target_clean,
                title: title_clean,
                folded_lower,
                acronym,
                last_query: if q_clean.len() >= 2 { q_clean } else { String::new() },
                count: 1,
                last_used: now,
                cached_fs: Cell::new(None),
            });
        }
        if self.entries.len() > MAX_FRECENCY_ENTRIES {
            self.entries
                .sort_by(|a, b| raw_frecency(b, now).cmp(&raw_frecency(a, now)));
            self.entries.truncate(MAX_FRECENCY_ENTRIES);
        }
    }

    /// Removes a specific target from frecency / recent items. Returns `true` if removed.
    pub fn remove_target(&mut self, target: &str) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|e| !e.target.eq_ignore_ascii_case(target));
        self.entries.len() < before
    }

    /// Clears all frecency / recent access entries.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
    }

    /// Returns a ranking bonus (`0..=220`) for a previously launched target, including query-prefix affinity.
    pub fn boost_for_query(&self, target: &str, query: &str) -> i32 {
        if target.is_empty() {
            return 0;
        }
        let Some(e) = self
            .entries
            .iter()
            .find(|e| e.target.eq_ignore_ascii_case(target))
        else {
            return 0;
        };
        let now = unix_now_secs();
        let base = (raw_frecency(e, now).min(140)) as i32;
        let q = fold_diacritics(query.trim()).to_lowercase();
        let affinity = if q.len() >= 2
            && !e.last_query.is_empty()
            && (e.last_query.starts_with(&q) || q.starts_with(&e.last_query))
        {
            80
        } else {
            0
        };
        base + affinity
    }

    /// Returns a ranking bonus (`0..=140`) for a previously launched app/setting target.
    #[allow(dead_code)]
    pub fn boost_for(&self, target: &str) -> i32 {
        self.boost_for_query(target, "")
    }

    /// Searches learned files (`kind == 0`) so frequently opened files jump straight to #1.
    /// Uses pre-computed folded titles/acronyms and hits disk ONLY for the top `limit` candidates.
    pub fn search_files(&self, query: &str, limit: usize) -> Vec<LauncherItem> {
        let q = fold_diacritics(query.trim()).to_lowercase();
        if q.len() < 2 {
            return Vec::new();
        }
        let now = unix_now_secs();
        let mut ranked: Vec<(i32, &FrecencyEntry)> = Vec::new();
        for e in &self.entries {
            if e.kind != FRECENCY_KIND_FILE {
                continue;
            }
            let affinity = if !e.last_query.is_empty()
                && (e.last_query.starts_with(&q) || q.starts_with(&e.last_query))
            {
                80
            } else {
                0
            };
            if let Some(base) = score_match(&e.folded_lower, &e.acronym, &q) {
                let bonus = (raw_frecency(e, now).min(140)) as i32;
                ranked.push((base + bonus + affinity + 15, e));
            } else if affinity > 0 {
                let bonus = (raw_frecency(e, now).min(140)) as i32;
                ranked.push((60 + bonus + affinity, e));
            }
        }
        ranked.sort_by(|a, b| b.0.cmp(&a.0));

        let mut hits: Vec<LauncherItem> = Vec::with_capacity(limit.min(ranked.len()));
        for (score, e) in ranked {
            if hits.len() >= limit {
                break;
            }
            let (exists, is_dir) = cached_file_status(e, now);
            if !exists {
                continue;
            }
            hits.push(LauncherItem {
                title: e.title.clone(),
                subtitle: e.target.clone(),
                kind_tag: "Hay dùng",
                icon_hint: if is_dir { "dir" } else { "file" }.to_owned(),
                action: LauncherAction::OpenFile(e.target.clone()),
                score,
            });
        }
        hits
    }

    /// Returns top recent & frequently used items for empty-box `↓` quick launch.
    pub fn top_recent(&self, limit: usize) -> Vec<LauncherItem> {
        let now = unix_now_secs();
        let mut ranked: Vec<&FrecencyEntry> = self.entries.iter().collect();
        ranked.sort_by(|a, b| {
            raw_frecency(b, now)
                .cmp(&raw_frecency(a, now))
                .then_with(|| b.last_used.cmp(&a.last_used))
        });

        let mut out = Vec::with_capacity(limit.min(ranked.len()));
        for e in ranked {
            if out.len() >= limit {
                break;
            }
            let mut file_is_dir = false;
            if e.kind == FRECENCY_KIND_FILE {
                let (exists, is_dir) = cached_file_status(e, now);
                if !exists {
                    continue;
                }
                file_is_dir = is_dir;
            }
            let recent_tag = tr("Gần đây", "Recent");
            let (kind_tag, icon_hint, action) = match e.kind {
                FRECENCY_KIND_APP => (
                    recent_tag,
                    e.target.clone(),
                    LauncherAction::OpenApp(e.target.clone()),
                ),
                FRECENCY_KIND_SETTING => (
                    recent_tag,
                    "shell32.dll".to_owned(),
                    LauncherAction::OpenSetting(e.target.clone()),
                ),
                _ => (
                    recent_tag,
                    if file_is_dir { "dir" } else { "file" }.to_owned(),
                    LauncherAction::OpenFile(e.target.clone()),
                ),
            };
            out.push(LauncherItem {
                title: e.title.clone(),
                subtitle: e.target.clone(),
                kind_tag,
                icon_hint,
                action,
                score: (raw_frecency(e, now).min(200)) as i32,
            });
        }
        out
    }

    pub fn to_tsv(&self) -> String {
        let mut out = String::with_capacity(self.entries.len() * 64);
        for e in &self.entries {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\n",
                e.kind, e.count, e.last_used, e.title, e.target, e.last_query
            ));
        }
        out
    }

    pub fn from_tsv(text: &str) -> Self {
        let mut entries = Vec::new();
        for line in text.lines() {
            let mut parts = line.splitn(6, '\t');
            let (Some(k), Some(c), Some(lu), Some(t), Some(tgt)) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            ) else {
                continue;
            };
            let last_query = parts.next().unwrap_or("").to_owned();
            if let (Ok(kind), Ok(count), Ok(last_used)) =
                (k.parse::<u8>(), c.parse::<u32>(), lu.parse::<u64>())
            {
                if !t.is_empty() && !tgt.is_empty() && entries.len() < MAX_FRECENCY_ENTRIES {
                    let folded_lower = fold_diacritics(t).to_lowercase();
                    let acronym = build_acronym(&folded_lower);
                    entries.push(FrecencyEntry {
                        kind,
                        target: tgt.to_owned(),
                        title: t.to_owned(),
                        folded_lower,
                        acronym,
                        last_query,
                        count: count.max(1),
                        last_used,
                        cached_fs: Cell::new(None),
                    });
                }
            }
        }
        Self { entries }
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Returns cached `(exists, is_dir)` for a `FRECENCY_KIND_FILE` entry, refreshing from disk
/// at most once every `FS_META_CACHE_TTL_SECS` seconds.
fn cached_file_status(e: &FrecencyEntry, now: u64) -> (bool, bool) {
    if let Some((exists, is_dir, checked_at)) = e.cached_fs.get() {
        if now.saturating_sub(checked_at) < FS_META_CACHE_TTL_SECS {
            return (exists, is_dir);
        }
    }
    let res = match fs::metadata(&e.target) {
        Ok(meta) => (true, meta.is_dir()),
        Err(_) => (false, false),
    };
    e.cached_fs.set(Some((res.0, res.1, now)));
    res
}

fn raw_frecency(e: &FrecencyEntry, now: u64) -> u64 {
    let age = now.saturating_sub(e.last_used);
    let weight = if age <= 3_600 {
        40
    } else if age <= 86_400 {
        30
    } else if age <= 7 * 86_400 {
        20
    } else if age <= 30 * 86_400 {
        14
    } else {
        10
    };
    (e.count as u64).min(50) * weight / 2
}

fn frecency_file_path() -> Option<PathBuf> {
    if let Ok(exe) = env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            if exe_dir.join("portable.txt").exists()
                || exe_dir.join("settings.ini").exists()
                || exe_dir.join("settings.ini.bak").exists()
            {
                return Some(exe_dir.join("frecency.tsv"));
            }
        }
    }
    let local = env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("RSearch").join("frecency.tsv"))
}

fn build_acronym(folded_lower: &str) -> String {
    folded_lower
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| w.chars().next())
        .collect()
}

/// Lightweight prefix + word-boundary + acronym + fuzzy subsequence scorer.
fn score_match(target: &str, acronym: &str, query: &str) -> Option<i32> {
    if target == query {
        return Some(160);
    }
    if target.starts_with(query) {
        return Some(130);
    }
    if !acronym.is_empty() && acronym.starts_with(query) && query.len() >= 2 {
        return Some(115);
    }
    if target.contains(query) {
        // Bonus if match starts at a word boundary
        if let Some(pos) = target.find(query) {
            let boundary = pos == 0
                || target[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_alphanumeric());
            return Some(if boundary { 105 } else { 85 });
        }
    }
    // Lightweight fuzzy subsequence for short abbreviations (e.g. `vsc`, `blt`, `disp`)
    if query.len() >= 3 && query.len() <= 12 && !query.contains(' ') {
        let mut ti = target.chars();
        let mut matched = 0usize;
        for qc in query.chars() {
            if ti.by_ref().any(|tc| tc == qc) {
                matched += 1;
            } else {
                return None;
            }
        }
        if matched == query.chars().count() {
            return Some(60);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Zero-dependency recursive-descent math expression evaluator
// ---------------------------------------------------------------------------

pub fn eval_math_expression(input: &str) -> Option<f64> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    // Require at least one operator so plain numbers like "2026" still search files normally.
    let has_op = s.chars().any(|c| matches!(c, '+' | '-' | '*' | '/' | '^' | '%' | '('));
    if !has_op {
        return None;
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | '*' | '/' | '^' | '%' | '(' | ')' | ' '))
    {
        return None;
    }
    let bytes = s.as_bytes();
    let mut pos = 0usize;
    let val = parse_expr(bytes, &mut pos)?;
    skip_ws(bytes, &mut pos);
    if pos != bytes.len() || !val.is_finite() {
        return None;
    }
    Some(val)
}

fn skip_ws(b: &[u8], pos: &mut usize) {
    while *pos < b.len() && b[*pos] == b' ' {
        *pos += 1;
    }
}

fn parse_expr(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut lhs = parse_term(b, pos)?;
    loop {
        skip_ws(b, pos);
        match b.get(*pos) {
            Some(b'+') => {
                *pos += 1;
                lhs += parse_term(b, pos)?;
            }
            Some(b'-') => {
                *pos += 1;
                lhs -= parse_term(b, pos)?;
            }
            _ => break,
        }
    }
    Some(lhs)
}

fn parse_term(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut lhs = parse_power(b, pos)?;
    loop {
        skip_ws(b, pos);
        match b.get(*pos) {
            Some(b'*') => {
                *pos += 1;
                lhs *= parse_power(b, pos)?;
            }
            Some(b'/') => {
                *pos += 1;
                let rhs = parse_power(b, pos)?;
                if rhs == 0.0 {
                    return None;
                }
                lhs /= rhs;
            }
            Some(b'%') => {
                *pos += 1;
                let rhs = parse_power(b, pos)?;
                if rhs == 0.0 {
                    return None;
                }
                lhs %= rhs;
            }
            _ => break,
        }
    }
    Some(lhs)
}

fn parse_power(b: &[u8], pos: &mut usize) -> Option<f64> {
    let base = parse_unary(b, pos)?;
    skip_ws(b, pos);
    if b.get(*pos) == Some(&b'^') {
        *pos += 1;
        let exp = parse_power(b, pos)?;
        Some(base.powf(exp))
    } else {
        Some(base)
    }
}

fn parse_unary(b: &[u8], pos: &mut usize) -> Option<f64> {
    skip_ws(b, pos);
    match b.get(*pos) {
        Some(b'+') => {
            *pos += 1;
            parse_unary(b, pos)
        }
        Some(b'-') => {
            *pos += 1;
            Some(-parse_unary(b, pos)?)
        }
        _ => parse_primary(b, pos),
    }
}

fn parse_primary(b: &[u8], pos: &mut usize) -> Option<f64> {
    skip_ws(b, pos);
    if b.get(*pos) == Some(&b'(') {
        *pos += 1;
        let val = parse_expr(b, pos)?;
        skip_ws(b, pos);
        if b.get(*pos) != Some(&b')') {
            return None;
        }
        *pos += 1;
        return Some(val);
    }
    let start = *pos;
    let mut dot = false;
    while *pos < b.len() {
        match b[*pos] {
            b'0'..=b'9' => *pos += 1,
            b'.' if !dot => {
                dot = true;
                *pos += 1;
            }
            _ => break,
        }
    }
    if *pos == start {
        return None;
    }
    std::str::from_utf8(&b[start..*pos]).ok()?.parse::<f64>().ok()
}

fn format_calc_number(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e15 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// Evaluates instant unit conversions (`500 mb to gb`, `10 km sang m`, `30 c to f`, `70 kg in lb`,
/// `2.5 h -> min`) and color conversions (`#60CDFF` <-> `rgb(96, 205, 255)`).
/// Returns `(display_title, copy_text, subtitle_detail)`.
pub fn eval_unit_or_color_conversion(input: &str) -> Option<(String, String, String)> {
    let s = input.trim();
    if s.is_empty() || s.len() > 64 {
        return None;
    }

    // Color conversion: `#RRGGBB` -> `rgb(r, g, b)`
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let out = format!("rgb({r}, {g}, {b})");
            return Some((
                format!("= {out}"),
                out,
                format!("Màu #{} -> RGB", hex.to_ascii_uppercase()),
            ));
        }
    }

    // Color conversion: `rgb(r, g, b)` -> `#RRGGBB`
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower.strip_prefix("rgb(").and_then(|v| v.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3 {
            let r = parts[0].parse::<u8>().ok()?;
            let g = parts[1].parse::<u8>().ok()?;
            let b = parts[2].parse::<u8>().ok()?;
            let hex = format!("#{r:02X}{g:02X}{b:02X}");
            return Some((
                format!("= {hex}"),
                hex,
                format!("RGB({r}, {g}, {b}) -> Hex"),
            ));
        }
    }

    // Split on connector (`to`, `in`, `sang`, `->`)
    let (lhs, rhs) = [" to ", " in ", " sang ", " -> ", "->"]
        .iter()
        .find_map(|&sep| lower.split_once(sep))?;
    let lhs = lhs.trim();
    let dst_u = rhs.trim();
    if lhs.is_empty() || dst_u.is_empty() || dst_u.contains(' ') {
        return None;
    }

    // Parse leading number (supports negative numbers and decimals like `-10c`, `500 mb`, `2.5h`)
    let num_end = lhs
        .bytes()
        .enumerate()
        .take_while(|&(i, b)| {
            b.is_ascii_digit() || b == b'.' || b == b',' || (i == 0 && (b == b'-' || b == b'+'))
        })
        .count();
    if num_end == 0 {
        return None;
    }
    let val = lhs[..num_end].replace(',', ".").parse::<f64>().ok()?;
    if !val.is_finite() {
        return None;
    }
    let src_u = lhs[num_end..].trim();
    if src_u.is_empty() {
        return None;
    }

    // Temperature (`c`, `f`, `k`)
    let temp_unit = |u: &str| match u {
        "c" | "°c" | "celsius" => Some(('C', "°C")),
        "f" | "°f" | "fahrenheit" => Some(('F', "°F")),
        "k" | "kelvin" => Some(('K', "K")),
        _ => None,
    };
    if let (Some((sc, sl)), Some((dc, dl))) = (temp_unit(src_u), temp_unit(dst_u)) {
        if sc == dc {
            return None;
        }
        let celsius = match sc {
            'C' => val,
            'F' => (val - 32.0) * 5.0 / 9.0,
            _ => val - 273.15,
        };
        let out_val = match dc {
            'C' => celsius,
            'F' => celsius * 9.0 / 5.0 + 32.0,
            _ => celsius + 273.15,
        };
        let num = format_calc_number(out_val);
        let full = format!("{num} {dl}");
        return Some((
            format!("= {full}"),
            full,
            format!("{} {sl} -> {dl}", format_calc_number(val)),
        ));
    }

    // Linear unit groups: `(group_id, factor_to_base, canonical_label)`
    let linear_unit = |u: &str| -> Option<(u8, f64, &'static str)> {
        match u {
            // Group 0: Data size (base = bytes, IEC binary 1024 for KB/MB/GB/TB matching Windows Explorer)
            "b" | "byte" | "bytes" => Some((0, 1.0, "B")),
            "kb" | "kib" => Some((0, 1024.0, "KB")),
            "mb" | "mib" => Some((0, 1024.0 * 1024.0, "MB")),
            "gb" | "gib" => Some((0, 1024.0 * 1024.0 * 1024.0, "GB")),
            "tb" | "tib" => Some((0, 1024.0 * 1024.0 * 1024.0 * 1024.0, "TB")),
            // Group 1: Length (base = meters)
            "mm" => Some((1, 0.001, "mm")),
            "cm" => Some((1, 0.01, "cm")),
            "m" | "meter" | "met" => Some((1, 1.0, "m")),
            "km" => Some((1, 1000.0, "km")),
            "in" | "inch" | "inches" => Some((1, 0.0254, "in")),
            "ft" | "feet" | "foot" => Some((1, 0.3048, "ft")),
            "yd" | "yard" => Some((1, 0.9144, "yd")),
            "mi" | "mile" | "miles" => Some((1, 1609.344, "mi")),
            // Group 2: Mass (base = grams)
            "mg" => Some((2, 0.001, "mg")),
            "g" | "gram" => Some((2, 1.0, "g")),
            "kg" => Some((2, 1000.0, "kg")),
            "t" | "ton" | "tan" => Some((2, 1_000_000.0, "tấn")),
            "oz" => Some((2, 28.349_523_125, "oz")),
            "lb" | "lbs" => Some((2, 453.592_37, "lb")),
            // Group 3: Time (base = seconds)
            "ms" => Some((3, 0.001, "ms")),
            "s" | "sec" | "giay" => Some((3, 1.0, "s")),
            "min" | "phut" => Some((3, 60.0, "phút")),
            "h" | "hr" | "gio" => Some((3, 3600.0, "giờ")),
            "d" | "day" | "ngay" => Some((3, 86_400.0, "ngày")),
            // Group 4: Speed (base = m/s)
            "m/s" | "mps" => Some((4, 1.0, "m/s")),
            "km/h" | "kmh" | "kph" => Some((4, 1.0 / 3.6, "km/h")),
            "mph" => Some((4, 0.44704, "mph")),
            _ => None,
        }
    };

    let (sg, sf, sl) = linear_unit(src_u)?;
    let (dg, df, dl) = linear_unit(dst_u)?;
    if sg != dg || sl == dl {
        return None;
    }
    let out_val = (val * sf) / df;
    if !out_val.is_finite() {
        return None;
    }
    let num = format_calc_number(out_val);
    let full = format!("{num} {dl}");
    Some((
        format!("= {full}"),
        full,
        format!("{} {sl} -> {dl}", format_calc_number(val)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calculator_expressions() {
        assert_eq!(eval_math_expression("125 * 48"), Some(6000.0));
        assert_eq!(eval_math_expression("(1500 + 320) / 2"), Some(910.0));
        assert_eq!(eval_math_expression("2^10"), Some(1024.0));
        assert_eq!(eval_math_expression("2026"), None); // plain year searches files
        assert_eq!(eval_math_expression("10 / 0"), None);
    }

    #[test]
    fn test_unit_and_color_converter() {
        let (_, gb, _) = eval_unit_or_color_conversion("512 mb to gb").unwrap();
        assert_eq!(gb, "0.5 GB");
        let (_, m, _) = eval_unit_or_color_conversion("10 km sang m").unwrap();
        assert_eq!(m, "10000 m");
        let (_, f, _) = eval_unit_or_color_conversion("30 c to f").unwrap();
        assert_eq!(f, "86 °F");
        let (_, rgb_str, _) = eval_unit_or_color_conversion("#60CDFF").unwrap();
        assert_eq!(rgb_str, "rgb(96, 205, 255)");
        let (_, hex_str, _) = eval_unit_or_color_conversion("rgb(96, 205, 255)").unwrap();
        assert_eq!(hex_str, "#60CDFF");
        assert!(eval_unit_or_color_conversion("5 km to kg").is_none());
    }

    #[test]
    fn test_windows_settings_bilingual_search() {
        let wifi = search_windows_settings("wifi", 3);
        assert!(wifi.iter().any(|i| i.subtitle == "ms-settings:network-wifi"));
        let disp = search_windows_settings("man hinh", 3);
        assert!(disp.iter().any(|i| i.subtitle == "ms-settings:display"));
    }

    #[test]
    fn test_web_prefix_and_url() {
        let (top, _) = build_web_items("g: rust win32");
        assert_eq!(top.len(), 1);
        assert!(top[0].subtitle.contains("google.com/search?q=rust+win32"));

        let (url_top, _) = build_web_items("github.com/Koimsurai/Arke");
        assert_eq!(url_top.len(), 1);
        assert_eq!(url_top[0].subtitle, "https://github.com/Koimsurai/Arke");
    }

    #[test]
    fn test_slash_commands_and_frecency() {
        let all = search_slash_commands("/");
        assert!(all.len() >= 10);
        let pics = search_slash_commands("/anh");
        assert!(pics
            .iter()
            .any(|i| i.action == LauncherAction::FillQuery("pic: ".to_owned())));
        let large = search_slash_commands("/lon");
        assert!(large
            .iter()
            .any(|i| i.action == LauncherAction::FillQuery("size:>50mb ".to_owned())));

        let mut store = FrecencyStore::default();
        store.record(FRECENCY_KIND_APP, "chrome.exe", "Google Chrome");
        store.record(FRECENCY_KIND_APP, "chrome.exe", "Google Chrome");
        assert!(store.boost_for("chrome.exe") > 0);
        let roundtrip = FrecencyStore::from_tsv(&store.to_tsv());
        assert_eq!(roundtrip.entries.len(), 1);
        assert_eq!(roundtrip.entries[0].count, 2);
    }
}
