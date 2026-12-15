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
    pub sha256_url: Option<String>,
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
    let ua = to_wide_null(concat!("RSearch-Updater/", env!("CARGO_PKG_VERSION")));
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
    extract_asset_url_matching(json, |u| u.ends_with("rsearch.exe"))
}

/// Finds a `"browser_download_url"` pointing to `SHA256SUMS.txt` or `RSearch.exe.sha256`.
fn extract_sha256_download_url(json: &str) -> Option<String> {
    extract_asset_url_matching(json, |u| {
        u.ends_with("sha256sums.txt") || u.ends_with("rsearch.exe.sha256")
    })
}

fn extract_asset_url_matching(json: &str, pred: impl Fn(&str) -> bool) -> Option<String> {
    let needle = "\"browser_download_url\"";
    let mut search = json;
    while let Some(pos) = search.find(needle) {
        let rest = search[pos + needle.len()..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val = after_colon.trim_start();
            if let Some(s) = val.strip_prefix('"') {
                if let Some(url) = read_json_quoted(s) {
                    let lower = url.to_ascii_lowercase();
                    if pred(&lower) {
                        return Some(url);
                    }
                }
            }
        }
        search = &search[pos + needle.len()..];
    }
    None
}

/// Pure-Rust FIPS 180-4 SHA-256 digest (zero external crates), returning lowercase 64-char hex.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.chunks_exact(64) {
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(out, "{word:08x}");
    }
    out
}

/// Parses an expected 64-hex-char SHA-256 hash for `RSearch.exe` from a `SHA256SUMS.txt` file.
pub fn parse_expected_sha256(sums_text: &str, filename: &str) -> Option<String> {
    let target = filename.to_ascii_lowercase();
    let mut single_hash: Option<String> = None;
    let mut line_count = 0usize;
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        line_count += 1;
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let lower_hash = hash.to_ascii_lowercase();
        if let Some(name) = parts.next() {
            let clean_name = name.trim_start_matches('*').to_ascii_lowercase();
            if clean_name == target || clean_name.ends_with(&format!("/{target}")) || clean_name.ends_with(&format!("\\{target}")) {
                return Some(lower_hash);
            }
        } else {
            single_hash = Some(lower_hash);
        }
    }
    if line_count == 1 {
        single_hash
    } else {
        None
    }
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
    let sha256_url = extract_sha256_download_url(&text);
    UpdateCheckResult::Available(UpdateInfo {
        tag_name,
        exe_url,
        sha256_url,
        html_url,
    })
}

/// Downloads the new `RSearch.exe`, validates PE magic (`MZ`) and optional SHA-256 digest,
/// atomically swaps the running executable (`RSearch.exe -> RSearch.exe.old`, `RSearch.exe.new -> RSearch.exe`),
/// restarts `RSearchService` if running, and launches the updated instance.
pub fn download_and_install_update(exe_url: &str, sha256_url: Option<&str>) -> Result<(), String> {
    let (host, path) =
        split_https_url(exe_url).ok_or_else(|| "Đường dẫn tải bản cập nhật không hợp lệ".to_owned())?;
    let bytes = https_get(host, path, None, 32 * 1024 * 1024)?;
    if bytes.len() < 100_000 || &bytes[0..2] != b"MZ" {
        return Err("Tệp tải về không phải tệp thực thi Windows hợp lệ".to_owned());
    }

    if let Some(surl) = sha256_url {
        if let Some((shost, spath)) = split_https_url(surl) {
            let sums_bytes = https_get(shost, spath, None, 64 * 1024)
                .map_err(|_| "Không thể tải tệp xác thực SHA-256 cho bản cập nhật".to_owned())?;
            let sums_text = String::from_utf8_lossy(&sums_bytes);
            if let Some(expected) = parse_expected_sha256(&sums_text, "RSearch.exe") {
                let actual = sha256_hex(&bytes);
                if actual != expected {
                    return Err("Kiểm tra toàn vẹn SHA-256 thất bại — đã hủy cập nhật để đảm bảo an toàn".to_owned());
                }
            }
        }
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

    // If `RSearchService` is running from the old binary, restart it so it picks up the new `.exe`.
    if crate::service::query_service_status() == crate::service::ServiceStatusKind::Running {
        let _ = crate::service::launch_elevated_service_action("--restart-service");
    }

    // Pass `--post-update` so the new instance waits for this process to release the single-instance mutex.
    let _ = Command::new(&cur_exe).arg("--post-update").spawn();
    Ok(())
}

/// Returns `true` if a leftover `RSearch.exe.old` exists next to the running binary (indicating a fresh self-update).
pub fn has_old_binary() -> bool {
    std::env::current_exe()
        .map(|cur| with_appended_ext(&cur, "old").exists())
        .unwrap_or(false)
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

    #[test]
    fn test_sha256_nist_vectors_and_sums_parser() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let sums = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  RSearch.exe\n\
                    e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  RSearch-win64.zip\n";
        assert_eq!(
            parse_expected_sha256(sums, "RSearch.exe").as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
    }
}
