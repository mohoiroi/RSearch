use std::env;
use std::ffi::c_void;
use std::mem;
use std::path::PathBuf;
use std::ptr;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, UnregisterHotKey,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, GetCursorPos, GetSystemMetrics, LoadIconW, LoadImageW,
    IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, MSGFLT_ALLOW, SM_CXICON, SM_CXSCREEN,
    SM_CXSMICON, SM_CYICON, SM_CYSCREEN, SM_CYSMICON, WM_CHAR, WM_COPYDATA, WM_IME_CHAR,
    WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP,
    WM_PASTE, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_UNICHAR,
};

use crate::layout::BoxRect;
use crate::shell;

pub fn format_count(n: usize) -> String {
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

pub fn point_in_rect(x: i32, y: i32, r: BoxRect) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

pub fn is_key_down(vk: u16) -> bool {
    // SAFETY: `GetKeyState` has no memory preconditions.
    unsafe { (GetKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

pub fn load_app_icon(hinstance: HINSTANCE, small: bool) -> *mut c_void {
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

pub fn allow_uipi_ime_messages(hwnd: HWND) {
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

pub fn add_tray_icon(hwnd: HWND, hinstance: HINSTANCE, tray_uid: u32, wm_app_tray: u32) {
    // SAFETY: `NOTIFYICONDATAW` is a POD C struct.
    let mut nid: NOTIFYICONDATAW = unsafe { mem::zeroed() };
    nid.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = tray_uid;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = wm_app_tray;
    nid.hIcon = load_app_icon(hinstance, true);
    let tip = shell::to_wide_null("RSearch (Alt+Space)");
    let copy_len = tip.len().min(nid.szTip.len());
    nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
    // SAFETY: `nid` is initialized with `cbSize`.
    unsafe {
        Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

pub fn remove_tray_icon(hwnd: HWND, tray_uid: u32) {
    // SAFETY: `NOTIFYICONDATAW` is a POD C struct.
    let mut nid: NOTIFYICONDATAW = unsafe { mem::zeroed() };
    nid.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = tray_uid;
    // SAFETY: Removing registered tray icon.
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

/// Returns `(left, top, width, height)` of the monitor work area containing the mouse cursor.
pub fn active_cursor_monitor_work_area() -> (i32, i32, i32, i32) {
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
                    return (
                        w.left,
                        w.top,
                        (w.right - w.left).max(640),
                        (w.bottom - w.top).max(480),
                    );
                }
            }
        }
        (
            0,
            0,
            GetSystemMetrics(SM_CXSCREEN).max(640),
            GetSystemMetrics(SM_CYSCREEN).max(480),
        )
    }
}

pub fn index_cache_path() -> Option<PathBuf> {
    let local = env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("RSearch").join("index.bin"))
}

pub fn register_app_hotkey(hwnd: HWND, hotkey_id: i32, mods: u32, vk: u32) -> bool {
    const MOD_NOREPEAT: u32 = 0x4000;
    // SAFETY: Re-registering our single global hotkey ID on valid `hwnd`.
    unsafe {
        UnregisterHotKey(hwnd, hotkey_id);
        RegisterHotKey(hwnd, hotkey_id, mods | MOD_NOREPEAT, vk) != 0
    }
}

pub fn format_folder_scope_query(folder: &str) -> String {
    let trimmed = folder.trim().trim_matches('"');
    if trimmed.ends_with('\\') {
        format!("path:\"{trimmed}\" ")
    } else {
        format!("path:\"{trimmed}\\\" ")
    }
}

pub fn extract_folder_arg() -> Option<String> {
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--folder" {
            return args.next();
        }
    }
    None
}
