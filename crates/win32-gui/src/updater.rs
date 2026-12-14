use std::ffi::c_void;
use std::fs;
use std::mem;
use std::path::PathBuf;
use std::process::Command;
use std::ptr;
use std::sync::OnceLock;

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::shell::to_wide_null;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_API_HOST: &str = "api.github.com";
const GITHUB_LATEST_PATH: &str = "/repos/mohoiroi/RSearch/releases/latest";

/// Metadata about an available GitHub Release update.
#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub tag_name: String,
    pub exe_url: Option<String>,
    pub html_url: String,
}

#[derive(Debug, Clone)]
pub enum UpdateCheckResult {
    UpToDate,
    Available(UpdateInfo),
    Error(String),
}

// ── Minimal WinHTTP Dynamic Loader (zero extra crates, lazy-loaded only on update check) ──────────
type HInternet = *mut c_void;
type WinHttpOpenFn =
    unsafe extern "system" fn(*const u16, u32, *const u16, *const u16, u32) -> HInternet;
type WinHttpConnectFn = unsafe extern "system" fn(HInternet, *const u16, u16, u32) -> HInternet;
type WinHttpOpenRequestFn = unsafe extern "system" fn(
    HInternet,
    *const u16,
    *const u16,
    *const u16,
    *const u16,
    *const *const u16,
    u32,
) -> HInternet;
type WinHttpAddRequestHeadersFn =
    unsafe extern "system" fn(HInternet, *const u16, u32, u32) -> i32;
type WinHttpSendRequestFn =
    unsafe extern "system" fn(HInternet, *const u16, u32, *const c_void, u32, u32, usize) -> i32;
type WinHttpReceiveResponseFn = unsafe extern "system" fn(HInternet, *mut c_void) -> i32;
type WinHttpQueryHeadersFn = unsafe extern "system" fn(
    HInternet,
    u32,
    *const u16,
    *mut c_void,
    *mut u32,
    *mut u32,
) -> i32;
type WinHttpQueryDataAvailableFn = unsafe extern "system" fn(HInternet, *mut u32) -> i32;
type WinHttpReadDataFn = unsafe extern "system" fn(HInternet, *mut c_void, u32, *mut u32) -> i32;
type WinHttpSetTimeoutsFn = unsafe extern "system" fn(HInternet, i32, i32, i32, i32) -> i32;
type WinHttpCloseHandleFn = unsafe extern "system" fn(HInternet) -> i32;

struct WinHttpApi {
    open: WinHttpOpenFn,
    connect: WinHttpConnectFn,
    open_request: WinHttpOpenRequestFn,
    add_headers: WinHttpAddRequestHeadersFn,
    send_request: WinHttpSendRequestFn,
    receive_response: WinHttpReceiveResponseFn,
    query_headers: WinHttpQueryHeadersFn,
    query_available: WinHttpQueryDataAvailableFn,
    read_data: WinHttpReadDataFn,
    set_timeouts: WinHttpSetTimeoutsFn,
    close_handle: WinHttpCloseHandleFn,
}

static WINHTTP: OnceLock<Option<WinHttpApi>> = OnceLock::new();

fn winhttp() -> Option<&'static WinHttpApi> {
    WINHTTP
        .get_or_init(|| {
            let dll = to_wide_null("winhttp.dll");
            // SAFETY: Loading standard Windows `winhttp.dll` once lazily when update check runs.
            let m = unsafe { LoadLibraryW(dll.as_ptr()) };
            if m.is_null() {
                return None;
            }
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    // SAFETY: Resolving documented WinHTTP export from `winhttp.dll`.
                    let p = unsafe { GetProcAddress(m, concat!($name, "\0").as_ptr()) }?;
                    // SAFETY: Function pointer matches official WinHTTP ABI.
                    unsafe { mem::transmute::<_, $ty>(p) }
                }};
            }
            Some(WinHttpApi {
                open: sym!("WinHttpOpen", WinHttpOpenFn),
                connect: sym!("WinHttpConnect", WinHttpConnectFn),
                open_request: sym!("WinHttpOpenRequest", WinHttpOpenRequestFn),
                add_headers: sym!("WinHttpAddRequestHeaders", WinHttpAddRequestHeadersFn),
                send_request: sym!("WinHttpSendRequest", WinHttpSendRequestFn),
                receive_response: sym!("WinHttpReceiveResponse", WinHttpReceiveResponseFn),
                query_headers: sym!("WinHttpQueryHeaders", WinHttpQueryHeadersFn),
                query_available: sym!("WinHttpQueryDataAvailable", WinHttpQueryDataAvailableFn),
                read_data: sym!("WinHttpReadData", WinHttpReadDataFn),
                set_timeouts: sym!("WinHttpSetTimeouts", WinHttpSetTimeoutsFn),
                close_handle: sym!("WinHttpCloseHandle", WinHttpCloseHandleFn),
            })
        })
        .as_ref()
}

/// Performs an HTTPS GET request to `(host, path)` with optional extra headers and a hard byte cap.
fn https_get(host: &str, path: &str, extra_headers: Option<&str>, max_bytes: usize) -> Result<Vec<u8>, String> {
    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

    let api = winhttp().ok_or_else(|| "Không thể nạp WinHTTP".to_owned())?;
    let ua = to_wide_null("RSearch-Updater/0.1");
    let host_w = to_wide_null(host);
    let path_w = to_wide_null(path);
    let verb_w = to_wide_null("GET");

    // SAFETY: Standard WinHTTP session/connect/request lifecycle; every opened handle is closed.
    unsafe {
        let session = (api.open)(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
        if session.is_null() {
            return Err("Không thể khởi tạo phiên kết nối mạng".to_owned());
        }
        (api.set_timeouts)(session, 8_000, 8_000, 10_000, 20_000);

        let conn = (api.connect)(session, host_w.as_ptr(), 443, 0);
        if conn.is_null() {
            (api.close_handle)(session);
            return Err("Không thể kết nối tới GitHub".to_owned());
        }

        let req = (api.open_request)(
            conn,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            (api.close_handle)(conn);
            (api.close_handle)(session);
            return Err("Không thể tạo yêu cầu HTTPS".to_owned());
        }

        if let Some(hdr) = extra_headers {
            let hdr_w = to_wide_null(hdr);
            (api.add_headers)(req, hdr_w.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD);
        }

        let sent = (api.send_request)(req, ptr::null(), 0, ptr::null(), 0, 0, 0);
        let recv = if sent != 0 {
            (api.receive_response)(req, ptr::null_mut())
        } else {
            0
        };
        if recv == 0 {
            (api.close_handle)(req);
            (api.close_handle)(conn);
            (api.close_handle)(session);
            return Err("Không thể kết nối máy chủ cập nhật (kiểm tra mạng)".to_owned());
        }

        let mut status_code: u32 = 0;
        let mut status_len = mem::size_of::<u32>() as u32;
        (api.query_headers)(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            ptr::addr_of_mut!(status_code).cast::<c_void>(),
            &mut status_len,
            ptr::null_mut(),
        );
        if status_code != 200 {
            (api.close_handle)(req);
            (api.close_handle)(conn);
            (api.close_handle)(session);
            return Err(format!("Máy chủ trả về mã lỗi HTTP {status_code}"));
        }

        let mut out = Vec::with_capacity(8192);
        loop {
            let mut avail: u32 = 0;
            if (api.query_available)(req, &mut avail) == 0 || avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(65_536);
            if out.len() + to_read > max_bytes {
                (api.close_handle)(req);
                (api.close_handle)(conn);
                (api.close_handle)(session);
                return Err("Tệp tải về vượt quá giới hạn an toàn".to_owned());
            }
            let start = out.len();
            out.resize(start + to_read, 0);
            let mut read_now: u32 = 0;
            let ok = (api.read_data)(
                req,
                out[start..].as_mut_ptr().cast::<c_void>(),
                to_read as u32,
                &mut read_now,
            );
            out.truncate(start + read_now as usize);
            if ok == 0 || read_now == 0 {
                break;
            }
        }

        (api.close_handle)(req);
        (api.close_handle)(conn);
        (api.close_handle)(session);
        Ok(out)
    }
}

/// Parses `"v0.1.2"` / `"0.2"` into `(major, minor, patch)`.
pub fn parse_version(raw: &str) -> (u32, u32, u32) {
    let clean = raw
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or("");
    let mut parts = clean.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

pub fn is_newer_version(remote_tag: &str, current: &str) -> bool {
    parse_version(remote_tag) > parse_version(current)
}

/// Extracts the first JSON string value for `"key"` in `json` (zero-crate lightweight parser).
fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut search = json;
    while let Some(pos) = search.find(&needle) {
        let rest = search[pos + needle.len()..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val = after_colon.trim_start();
            if let Some(s) = val.strip_prefix('"') {
                return read_json_quoted(s);
            }
        }
        search = &search[pos + needle.len()..];
    }
    None
}

/// Finds a `"browser_download_url"` pointing to `RSearch.exe` inside GitHub Release JSON.
fn extract_exe_download_url(json: &str) -> Option<String> {
    let needle = "\"browser_download_url\"";
    let mut search = json;
    while let Some(pos) = search.find(needle) {
        let rest = search[pos + needle.len()..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val = after_colon.trim_start();
            if let Some(s) = val.strip_prefix('"') {
                if let Some(url) = read_json_quoted(s) {
                    if url.to_ascii_lowercase().ends_with("rsearch.exe") {
                        return Some(url);
                    }
                }
            }
        }
        search = &search[pos + needle.len()..];
    }
    None
}

fn read_json_quoted(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => {
                if let Some(esc) = chars.next() {
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        other => out.push(other),
                    }
                }
            }
            other => out.push(other),
        }
    }
    None
}

fn split_https_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    match rest.find('/') {
        Some(idx) => Some((&rest[..idx], &rest[idx..])),
        None => Some((rest, "/")),
    }
}

/// Checks GitHub Releases API (`mohoiroi/RSearch`) for a newer version than [`CURRENT_VERSION`].
pub fn check_latest_release() -> UpdateCheckResult {
    let bytes = match https_get(
        GITHUB_API_HOST,
        GITHUB_LATEST_PATH,
        Some("Accept: application/vnd.github+json\r\n"),
        512 * 1024,
    ) {
        Ok(b) => b,
        Err(e) => return UpdateCheckResult::Error(e),
    };
    let text = String::from_utf8_lossy(&bytes);
    let Some(tag_name) = extract_json_string(&text, "tag_name") else {
        return UpdateCheckResult::Error("Không đọc được thông tin phiên bản từ GitHub".to_owned());
    };
    if !is_newer_version(&tag_name, CURRENT_VERSION) {
        return UpdateCheckResult::UpToDate;
    }
    let html_url = extract_json_string(&text, "html_url")
        .unwrap_or_else(|| "https://github.com/mohoiroi/RSearch/releases/latest".to_owned());
    let exe_url = extract_exe_download_url(&text);
    UpdateCheckResult::Available(UpdateInfo {
        tag_name,
        exe_url,
        html_url,
    })
}

/// Downloads the new `RSearch.exe`, validates PE magic (`MZ`), atomically swaps the running
/// executable (`RSearch.exe -> RSearch.exe.old`, `RSearch.exe.new -> RSearch.exe`), and launches
/// the updated instance. Caller should exit cleanly on `Ok(())`.
pub fn download_and_install_update(exe_url: &str) -> Result<(), String> {
    let (host, path) =
        split_https_url(exe_url).ok_or_else(|| "Đường dẫn tải bản cập nhật không hợp lệ".to_owned())?;
    let bytes = https_get(host, path, None, 32 * 1024 * 1024)?;
    if bytes.len() < 100_000 || &bytes[0..2] != b"MZ" {
        return Err("Tệp tải về không phải tệp thực thi Windows hợp lệ".to_owned());
    }

    let cur_exe = std::env::current_exe()
        .map_err(|_| "Không xác định được đường dẫn RSearch.exe hiện tại".to_owned())?;
    let new_exe = with_appended_ext(&cur_exe, "new");
    let old_exe = with_appended_ext(&cur_exe, "old");

    fs::write(&new_exe, &bytes)
        .map_err(|_| "Không thể ghi tệp cập nhật (thử chạy quyền Admin hoặc tải thủ công)".to_owned())?;
    let _ = fs::remove_file(&old_exe);
    if fs::rename(&cur_exe, &old_exe).is_err() {
        let _ = fs::remove_file(&new_exe);
        return Err("Không thể thay thế tệp đang chạy (thư mục bị hạn chế quyền ghi)".to_owned());
    }
    if fs::rename(&new_exe, &cur_exe).is_err() {
        let _ = fs::rename(&old_exe, &cur_exe);
        let _ = fs::remove_file(&new_exe);
        return Err("Không thể hoàn tất thay thế tệp cập nhật".to_owned());
    }

    let _ = Command::new(&cur_exe).spawn();
    Ok(())
}

/// Removes leftover `RSearch.exe.old` after a previous in-place self-update.
pub fn cleanup_old_binary() {
    if let Ok(cur_exe) = std::env::current_exe() {
        let old_exe = with_appended_ext(&cur_exe, "old");
        let _ = fs::remove_file(old_exe);
    }
}

fn with_appended_ext(path: &PathBuf, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".");
    os.push(suffix);
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version_compare_and_json_extract() {
        assert_eq!(parse_version("v0.1"), (0, 1, 0));
        assert_eq!(parse_version("0.1.0"), (0, 1, 0));
        assert!(!is_newer_version("v0.1", "0.1.0"));
        assert!(is_newer_version("v0.1.1", "0.1.0"));
        assert!(is_newer_version("v0.2", "0.1.0"));
        assert!(is_newer_version("v1.0.0", "0.9.9"));

        let sample = r#"{"tag_name":"v0.2","html_url":"https://github.com/mohoiroi/RSearch/releases/tag/v0.2","assets":[{"browser_download_url":"https://github.com/mohoiroi/RSearch/releases/download/v0.2/RSearch-win64.zip"},{"browser_download_url":"https://github.com/mohoiroi/RSearch/releases/download/v0.2/RSearch.exe"}]}"#;
        assert_eq!(extract_json_string(sample, "tag_name").as_deref(), Some("v0.2"));
        assert_eq!(
            extract_exe_download_url(sample).as_deref(),
            Some("https://github.com/mohoiroi/RSearch/releases/download/v0.2/RSearch.exe")
        );
    }
}
