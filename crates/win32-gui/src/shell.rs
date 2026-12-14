use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::mem;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::ptr;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use fastfind_core::SimpleDate;
use windows_sys::Win32::Foundation::{
    CloseHandle, GlobalFree, LocalFree, FILETIME, HANDLE, HWND, SYSTEMTIME,
};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::Storage::FileSystem::{
    FileTimeToLocalFileTime, GetFileAttributesExW, GetFileExInfoStandard, MoveFileW,
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
    WIN32_FILE_ATTRIBUTE_DATA,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::{
    GetProcessHeap, GlobalAlloc, GlobalLock, GlobalUnlock, HeapCompact, SetProcessWorkingSetSizeEx,
    GMEM_MOVEABLE,
};
use windows_sys::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::Time::FileTimeToSystemTime;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHFileOperationW, ShellExecuteExW, ShellExecuteW, DROPFILES, FOF_ALLOWUNDO,
    FOF_NOCONFIRMATION, FOF_SILENT, FO_DELETE, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW,
    SHFILEOPSTRUCTW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PostMessageW, HWND_BROADCAST, SW_SHOWNORMAL, WM_SYSCOMMAND,
};

/// Detailed metadata displayed inside the Preview Pane (`Alt+P`).
pub struct DetailedMetadata {
    pub size_text: String,
    pub modified_text: String,
    pub created_text: String,
    pub attrs_text: String,
}

/// Encodes a Rust `&str` into a null-terminated UTF-16 `Vec<u16>`.
pub fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Encodes `s` to null-terminated UTF-16 on a 128-unit stack buffer (0 heap allocations for
/// virtually all UI labels, filenames, and paths), falling back to a `Vec<u16>` only if longer.
#[inline]
pub fn with_wide_stack<R>(s: &str, f: impl FnOnce(*const u16, i32) -> R) -> R {
    let mut buf = [0u16; 128];
    let mut len = 0usize;
    for unit in s.encode_utf16() {
        if len >= 127 {
            let heap = to_wide_null(s);
            return f(heap.as_ptr(), (heap.len().saturating_sub(1)) as i32);
        }
        buf[len] = unit;
        len += 1;
    }
    buf[len] = 0;
    f(buf.as_ptr(), len as i32)
}

/// Plays the embedded user open sound (`open_sound.wav`) asynchronously directly from read-only
/// binary memory (zero heap allocation, zero runtime synthesis CPU).
pub fn play_open_sound() {
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_MEMORY: u32 = 0x0004;
    static OPEN_WAV: &[u8] = include_bytes!("../open_sound.wav");

    type PlaySoundWFn = unsafe extern "system" fn(*const u16, *mut c_void, u32) -> i32;
    static PLAY_FN: OnceLock<Option<PlaySoundWFn>> = OnceLock::new();

    let Some(play) = *PLAY_FN.get_or_init(|| {
        let dll = to_wide_null("winmm.dll");
        // SAFETY: Loading standard Windows `winmm.dll` once for process lifetime.
        let m = unsafe { LoadLibraryW(dll.as_ptr()) };
        if m.is_null() {
            return None;
        }
        // SAFETY: Resolving documented `PlaySoundW` export.
        let p = unsafe { GetProcAddress(m, b"PlaySoundW\0".as_ptr()) }?;
        // SAFETY: Matches Win32 `PlaySoundW` ABI.
        Some(unsafe { mem::transmute::<_, PlaySoundWFn>(p) })
    }) else {
        return;
    };

    // SAFETY: `OPEN_WAV` is `'static` embedded `.rdata`, so `SND_MEMORY | SND_ASYNC` is 100% safe.
    unsafe {
        play(
            OPEN_WAV.as_ptr().cast::<u16>(),
            ptr::null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

pub fn trim_working_set() {
    type EmptyWorkingSetFn = unsafe extern "system" fn(HANDLE) -> i32;
    static EMPTY_WS: OnceLock<Option<EmptyWorkingSetFn>> = OnceLock::new();

    // SAFETY: `GetProcessHeap` and `GetCurrentProcess` return valid handles; compacting heap +
    // trimming working set + cached `K32EmptyWorkingSet` pages out idle memory back to Windows.
    unsafe {
        let heap = GetProcessHeap();
        if !heap.is_null() {
            HeapCompact(heap, 0);
        }
        let proc_hdl = GetCurrentProcess();
        SetProcessWorkingSetSizeEx(proc_hdl, usize::MAX, usize::MAX, 0);
        let empty_ws = *EMPTY_WS.get_or_init(|| {
            let dll = to_wide_null("kernel32.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            GetProcAddress(hmod, b"K32EmptyWorkingSet\0".as_ptr())
                .map(|p| mem::transmute::<_, EmptyWorkingSetFn>(p))
        });
        if let Some(f) = empty_ws {
            f(proc_hdl);
        }
    }
}

/// Returns today's local calendar date for `dm:today` / `dm:thisweek` filter evaluation.
pub fn local_today() -> SimpleDate {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Windows FILETIME epoch is 1601-01-01 (11,644,473,600 seconds before 1970-01-01).
    let ft_ticks = (unix_secs + 11_644_473_600) * 10_000_000;
    let ft = FILETIME {
        dwLowDateTime: ft_ticks as u32,
        dwHighDateTime: (ft_ticks >> 32) as u32,
    };
    filetime_to_simple_date(&ft).unwrap_or(SimpleDate {
        year: 2026,
        month: 1,
        day: 1,
    })
}

/// Lazily queries `(size_bytes, mtime_raw_u64, local_date)` for `size:`/`dm:` filters and sorting.
pub fn query_size_and_mtime(path: &str, is_dir: bool) -> Option<(u64, u64, SimpleDate)> {
    let data = query_raw_attributes(path)?;
    let size = if is_dir {
        0
    } else {
        ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64)
    };
    let mtime = ((data.ftLastWriteTime.dwHighDateTime as u64) << 32)
        | (data.ftLastWriteTime.dwLowDateTime as u64);
    let date = filetime_to_simple_date(&data.ftLastWriteTime).unwrap_or(SimpleDate {
        year: 1970,
        month: 1,
        day: 1,
    });
    Some((size, mtime, date))
}

fn filetime_to_simple_date(ft: &FILETIME) -> Option<SimpleDate> {
    // SAFETY: `FILETIME` and `SYSTEMTIME` are POD C structs.
    let mut local_ft: FILETIME = unsafe { mem::zeroed() };
    let mut st: SYSTEMTIME = unsafe { mem::zeroed() };
    // SAFETY: `ft`, `local_ft`, and `st` are valid pointers.
    let ok = unsafe {
        FileTimeToLocalFileTime(ft, &mut local_ft) != 0
            && FileTimeToSystemTime(&local_ft, &mut st) != 0
    };
    if ok {
        Some(SimpleDate {
            year: st.wYear,
            month: st.wMonth,
            day: st.wDay,
        })
    } else {
        None
    }
}

/// Lazily reads `(size_text, modified_text)` via Win32 `GetFileAttributesExW` for a single visible row.
pub fn query_lazy_metadata_strings(path: &str, is_dir: bool) -> (String, String) {
    let Some(data) = query_raw_attributes(path) else {
        return (String::new(), String::new());
    };

    let size_text = if is_dir {
        String::new()
    } else {
        let bytes = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
        format_bytes(bytes)
    };
    let date_text = format_filetime_local(&data.ftLastWriteTime);
    (size_text, date_text)
}

/// Queries full size, modified time, creation time, and Windows attributes for the Preview Pane.
pub fn query_detailed_metadata(path: &str, is_dir: bool) -> DetailedMetadata {
    let Some(data) = query_raw_attributes(path) else {
        return DetailedMetadata {
            size_text: "—".to_owned(),
            modified_text: "—".to_owned(),
            created_text: "—".to_owned(),
            attrs_text: "—".to_owned(),
        };
    };

    let size_text = if is_dir {
        "—".to_owned()
    } else {
        let bytes = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
        format!("{} ({} bytes)", format_bytes(bytes), bytes)
    };

    let mut flags = Vec::new();
    let a = data.dwFileAttributes;
    if (a & FILE_ATTRIBUTE_READONLY) != 0 {
        flags.push("Chỉ đọc");
    }
    if (a & FILE_ATTRIBUTE_HIDDEN) != 0 {
        flags.push("Ẩn");
    }
    if (a & FILE_ATTRIBUTE_SYSTEM) != 0 {
        flags.push("Hệ thống");
    }
    if (a & FILE_ATTRIBUTE_ARCHIVE) != 0 {
        flags.push("Lưu trữ");
    }
    let attrs_text = if flags.is_empty() {
        "Bình thường".to_owned()
    } else {
        flags.join(", ")
    };

    DetailedMetadata {
        size_text,
        modified_text: format_filetime_local(&data.ftLastWriteTime),
        created_text: format_filetime_local(&data.ftCreationTime),
        attrs_text,
    }
}

fn query_raw_attributes(path: &str) -> Option<WIN32_FILE_ATTRIBUTE_DATA> {
    let wide = to_wide_null(path);
    // SAFETY: `WIN32_FILE_ATTRIBUTE_DATA` is a POD C struct; zero-initialization is valid.
    let mut data: WIN32_FILE_ATTRIBUTE_DATA = unsafe { mem::zeroed() };
    // SAFETY: `wide` is null-terminated and `data` is a valid writable output buffer.
    let ok = unsafe {
        GetFileAttributesExW(
            wide.as_ptr(),
            GetFileExInfoStandard,
            ptr::addr_of_mut!(data).cast::<c_void>(),
        )
    };
    if ok == 0 { None } else { Some(data) }
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn format_filetime_local(ft: &FILETIME) -> String {
    // SAFETY: `FILETIME` and `SYSTEMTIME` are POD C structs.
    let mut local_ft: FILETIME = unsafe { mem::zeroed() };
    let mut st: SYSTEMTIME = unsafe { mem::zeroed() };
    // SAFETY: `ft`, `local_ft`, and `st` are valid pointers.
    let ok = unsafe {
        FileTimeToLocalFileTime(ft, &mut local_ft) != 0
            && FileTimeToSystemTime(&local_ft, &mut st) != 0
    };
    if !ok {
        return String::new();
    }
    format!(
        "{:02}/{:02}/{:04} {:02}:{:02}",
        st.wDay, st.wMonth, st.wYear, st.wHour, st.wMinute
    )
}

pub fn split_parent_dir(full_path: &str) -> &str {
    match full_path.rfind('\\') {
        Some(idx) if idx <= 2 => &full_path[..idx + 1],
        Some(idx) => &full_path[..idx],
        None => "",
    }
}

pub fn open_file(path: &str) {
    let verb = to_wide_null("open");
    let wide_path = to_wide_null(path);
    // SAFETY: `verb` and `wide_path` are valid null-terminated UTF-16 strings.
    unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            wide_path.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn open_with_dialog(path: &str) {
    let escaped = path.replace('"', "");
    let _ = Command::new("rundll32.exe")
        .raw_arg(format!("shell32.dll,OpenAs_RunDLL {escaped}"))
        .spawn();
}

pub fn reveal_in_explorer(path: &str) {
    let escaped = path.replace('"', "");
    let _ = Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{escaped}\""))
        .spawn();
}

/// Returns the current Windows user's SID string (e.g. `"S-1-5-21-..."`) for QuickLook IPC.
fn current_user_sid() -> Option<&'static str> {
    static SID: OnceLock<Option<String>> = OnceLock::new();
    SID.get_or_init(|| {
        let mut token: HANDLE = ptr::null_mut();
        // SAFETY: Opening current process token with read-only `TOKEN_QUERY` access.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0
            || token.is_null()
        {
            return None;
        }
        let mut needed: u32 = 0;
        // SAFETY: Probing required buffer size for `TokenUser`.
        unsafe {
            GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            // SAFETY: Closing opened process token.
            unsafe {
                CloseHandle(token);
            }
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        // SAFETY: `buf` has size `needed`; `token` is valid.
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast::<c_void>(),
                needed,
                &mut needed,
            )
        };
        // SAFETY: Closing opened process token.
        unsafe {
            CloseHandle(token);
        }
        if ok == 0 {
            return None;
        }
        // SAFETY: `buf` holds a valid `TOKEN_USER` structure populated by `GetTokenInformation`.
        let sid_ptr = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let mut wide_ptr: *mut u16 = ptr::null_mut();
        // SAFETY: Converting SID to heap-allocated UTF-16 string; freed immediately with `LocalFree`.
        let conv_ok = unsafe { ConvertSidToStringSidW(sid_ptr, &mut wide_ptr) };
        if conv_ok == 0 || wide_ptr.is_null() {
            return None;
        }
        // SAFETY: `wide_ptr` is a null-terminated UTF-16 string allocated by Windows.
        let sid_str = unsafe {
            let mut len = 0usize;
            while *wide_ptr.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(wide_ptr, len));
            LocalFree(wide_ptr.cast::<c_void>());
            s
        };
        Some(sid_str)
    })
    .as_deref()
}

/// Sends a preview command (`Toggle` or `Switch`) directly to a running **QuickLook** instance
/// via its official Windows Named Pipe `\\.\pipe\QuickLook.App.Pipe.<UserSID>`.
pub fn quicklook_send(full_path: &str, switch_only: bool) -> bool {
    let Some(sid) = current_user_sid() else {
        return false;
    };
    let pipe_path = format!(r"\\.\pipe\QuickLook.App.Pipe.{sid}");
    let Ok(mut pipe) = OpenOptions::new().write(true).open(&pipe_path) else {
        return false;
    };
    let verb = if switch_only { "Switch" } else { "Toggle" };
    let msg = format!("QuickLook.App.PipeMessages.{verb}|{full_path}\r\n");
    pipe.write_all(msg.as_bytes()).is_ok() && pipe.flush().is_ok()
}

pub fn show_properties(path: &str) {
    let verb = to_wide_null("properties");
    let wide_path = to_wide_null(path);
    // SAFETY: `SHELLEXECUTEINFOW` is a POD C struct.
    let mut info: SHELLEXECUTEINFOW = unsafe { mem::zeroed() };
    info.cbSize = mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_INVOKEIDLIST;
    info.lpVerb = verb.as_ptr();
    info.lpFile = wide_path.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    // SAFETY: `info.cbSize` is initialized and string pointers outlive the call.
    unsafe {
        ShellExecuteExW(&mut info);
    }
}

pub fn delete_files(paths: &[String], recycle: bool) -> bool {
    if paths.is_empty() {
        return false;
    }
    let mut wide_double_null: Vec<u16> = Vec::new();
    for p in paths {
        wide_double_null.extend(p.encode_utf16());
        wide_double_null.push(0);
    }
    wide_double_null.push(0);

    // SAFETY: `SHFILEOPSTRUCTW` is a POD C struct.
    let mut op: SHFILEOPSTRUCTW = unsafe { mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = wide_double_null.as_ptr();
    op.fFlags = if recycle {
        (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT) as u16
    } else {
        // Show standard Windows confirmation dialog on permanent delete to prevent accidental data loss.
        0
    };

    // SAFETY: `op.pFrom` points to a valid double-null-terminated UTF-16 multi-string.
    unsafe { SHFileOperationW(&mut op) == 0 && op.fAnyOperationsAborted == 0 }
}

/// Renames a file or folder in its current directory using Win32 `MoveFileW`.
pub fn rename_in_place(old_full_path: &str, new_name: &str) -> Result<String, String> {
    let trimmed = new_name.trim();
    if trimmed.is_empty()
        || trimmed.contains('\\')
        || trimmed.contains('/')
        || trimmed.contains(':')
    {
        return Err("Tên tệp không hợp lệ".to_owned());
    }
    let parent = split_parent_dir(old_full_path);
    let new_full = if parent.ends_with('\\') {
        format!("{parent}{trimmed}")
    } else {
        format!("{parent}\\{trimmed}")
    };
    let old_w = to_wide_null(old_full_path);
    let new_w = to_wide_null(&new_full);

    // SAFETY: Both `old_w` and `new_w` are valid null-terminated UTF-16 strings.
    let ok = unsafe { MoveFileW(old_w.as_ptr(), new_w.as_ptr()) };
    if ok == 0 {
        Err("Không thể đổi tên (tệp đang mở hoặc trùng tên)".to_owned())
    } else {
        Ok(new_full)
    }
}

/// Places one or more real files/folders on the Windows Explorer clipboard (`CF_HDROP` + `Preferred DropEffect`)
/// so users can paste (`Ctrl+V`) into Explorer, Desktop, Zalo, etc.
pub fn copy_files_to_clipboard(paths: &[String], is_cut: bool) -> bool {
    if paths.is_empty() {
        return false;
    }
    let mut wide_double_null: Vec<u16> = Vec::new();
    for p in paths {
        wide_double_null.extend(p.encode_utf16());
        wide_double_null.push(0);
    }
    wide_double_null.push(0);
    let header_size = mem::size_of::<DROPFILES>();
    let path_bytes = wide_double_null.len() * mem::size_of::<u16>();
    let total_bytes = header_size + path_bytes;

    // SAFETY: Opening clipboard for current task.
    if unsafe { OpenClipboard(ptr::null_mut()) } == 0 {
        return false;
    }

    let mut success = false;
    // SAFETY: Clipboard is open by this thread; memory allocations are freed on failure or transferred on success.
    unsafe {
        if EmptyClipboard() != 0 {
            let hdrop = GlobalAlloc(GMEM_MOVEABLE, total_bytes);
            if !hdrop.is_null() {
                let ptr_mem = GlobalLock(hdrop);
                if !ptr_mem.is_null() {
                    let df = ptr_mem.cast::<DROPFILES>();
                    (*df).pFiles = header_size as u32;
                    (*df).pt.x = 0;
                    (*df).pt.y = 0;
                    (*df).fNC = 0;
                    (*df).fWide = 1;
                    ptr::copy_nonoverlapping(
                        wide_double_null.as_ptr().cast::<u8>(),
                        ptr_mem.cast::<u8>().add(header_size),
                        path_bytes,
                    );
                    GlobalUnlock(hdrop);
                    if !SetClipboardData(CF_HDROP as u32, hdrop.cast::<c_void>()).is_null() {
                        success = true;
                    } else {
                        GlobalFree(hdrop);
                    }
                } else {
                    GlobalFree(hdrop);
                }
            }

            if success {
                let fmt_name = to_wide_null("Preferred DropEffect");
                let fmt_id = RegisterClipboardFormatW(fmt_name.as_ptr());
                if fmt_id != 0 {
                    let heffect = GlobalAlloc(GMEM_MOVEABLE, mem::size_of::<u32>());
                    if !heffect.is_null() {
                        let ptr_eff = GlobalLock(heffect);
                        if !ptr_eff.is_null() {
                            let effect: u32 = if is_cut { 2 } else { 1 }; // DROPEFFECT_MOVE=2, COPY=1
                            *ptr_eff.cast::<u32>() = effect;
                            GlobalUnlock(heffect);
                            if SetClipboardData(fmt_id, heffect.cast::<c_void>()).is_null() {
                                GlobalFree(heffect);
                            }
                        } else {
                            GlobalFree(heffect);
                        }
                    }
                }
            }
        }
        CloseClipboard();
    }
    success
}

pub fn copy_to_clipboard(text: &str) {
    let wide = to_wide_null(text);
    let byte_len = wide.len() * mem::size_of::<u16>();

    // SAFETY: Opening clipboard for current task.
    if unsafe { OpenClipboard(ptr::null_mut()) } == 0 {
        return;
    }

    // SAFETY: Clipboard is open by this thread.
    unsafe {
        if EmptyClipboard() != 0 {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if !hmem.is_null() {
                let locked = GlobalLock(hmem);
                if !locked.is_null() {
                    ptr::copy_nonoverlapping(
                        wide.as_ptr().cast::<u8>(),
                        locked.cast::<u8>(),
                        byte_len,
                    );
                    GlobalUnlock(hmem);
                    if SetClipboardData(CF_UNICODETEXT as u32, hmem.cast::<c_void>()).is_null() {
                        GlobalFree(hmem);
                    }
                } else {
                    GlobalFree(hmem);
                }
            }
        }
        CloseClipboard();
    }
}

/// Opens a native Windows Save File dialog and exports result paths as CSV or TXT.
pub fn export_results_dialog(owner: HWND, paths: &[String]) -> Option<Result<usize, String>> {
    let mut file_buf = [0u16; 512];
    let default_name = "rsearch_export.csv";
    for (dst, src) in file_buf.iter_mut().zip(default_name.encode_utf16()) {
        *dst = src;
    }

    // Filter string must be double-null-terminated with embedded nulls between pairs.
    let filter: Vec<u16> = "CSV (*.csv)\0*.csv\0Text (*.txt)\0*.txt\0\0"
        .encode_utf16()
        .collect();
    let def_ext = to_wide_null("csv");

    // SAFETY: `OPENFILENAMEW` is a POD C struct.
    let mut ofn: OPENFILENAMEW = unsafe { mem::zeroed() };
    ofn.lStructSize = mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrDefExt = def_ext.as_ptr();
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST;

    // SAFETY: `ofn` buffers outlive the modal `GetSaveFileNameW` call.
    if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
        return None;
    }

    let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    let target = String::from_utf16_lossy(&file_buf[..end]);
    let is_csv = Path::new(&target)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("csv"));

    let res = (|| -> Result<usize, String> {
        let mut f = File::create(&target).map_err(|e| format!("Không thể tạo file: {e}"))?;
        if is_csv {
            writeln!(f, "\"Filename\"").map_err(|e| e.to_string())?;
            for p in paths {
                let escaped = p.replace('"', "\"\"");
                writeln!(f, "\"{escaped}\"").map_err(|e| e.to_string())?;
            }
        } else {
            for p in paths {
                writeln!(f, "{p}").map_err(|e| e.to_string())?;
            }
        }
        Ok(paths.len())
    })();

    Some(res)
}

/// Executes a built-in Windows quick system command (Lock, Sleep, Monitor Off, Empty Recycle Bin, Terminal).
pub fn run_system_command(owner: HWND, cmd: crate::launcher::SystemCommand) {
    use crate::launcher::SystemCommand;
    match cmd {
        SystemCommand::Lock => {
            type LockFn = unsafe extern "system" fn() -> i32;
            static LOCK_WS: OnceLock<Option<LockFn>> = OnceLock::new();
            // SAFETY: Loading `LockWorkStation` once from standard `user32.dll`.
            let f = *LOCK_WS.get_or_init(|| unsafe {
                let dll = to_wide_null("user32.dll");
                let m = LoadLibraryW(dll.as_ptr());
                if m.is_null() {
                    return None;
                }
                GetProcAddress(m, b"LockWorkStation\0".as_ptr())
                    .map(|p| mem::transmute::<_, LockFn>(p))
            });
            if let Some(lock_fn) = f {
                // SAFETY: `LockWorkStation` takes no arguments.
                unsafe {
                    lock_fn();
                }
            }
        }
        SystemCommand::Sleep => {
            type SuspendFn = unsafe extern "system" fn(u8, u8, u8) -> u8;
            static SUSPEND: OnceLock<Option<SuspendFn>> = OnceLock::new();
            // SAFETY: Loading `SetSuspendState` once from standard `powrprof.dll`.
            let f = *SUSPEND.get_or_init(|| unsafe {
                let dll = to_wide_null("powrprof.dll");
                let m = LoadLibraryW(dll.as_ptr());
                if m.is_null() {
                    return None;
                }
                GetProcAddress(m, b"SetSuspendState\0".as_ptr())
                    .map(|p| mem::transmute::<_, SuspendFn>(p))
            });
            if let Some(suspend_fn) = f {
                // SAFETY: `SetSuspendState(Hibernate=0, ForceCritical=0, DisableWakeEvent=0)` enters Sleep.
                unsafe {
                    suspend_fn(0, 0, 0);
                }
            }
        }
        SystemCommand::MonitorOff => {
            const SC_MONITORPOWER: usize = 0xF170;
            // SAFETY: Broadcasting `SC_MONITORPOWER` (2 = power off) turns off display without sleeping.
            unsafe {
                PostMessageW(HWND_BROADCAST, WM_SYSCOMMAND, SC_MONITORPOWER, 2);
            }
        }
        SystemCommand::EmptyRecycleBin => {
            // SAFETY: `flags = 0` shows Windows' native confirmation dialog before emptying.
            unsafe {
                SHEmptyRecycleBinW(owner, ptr::null(), 0);
            }
        }
        SystemCommand::OpenTerminal => {
            let launched = Command::new("wt.exe").spawn().is_ok();
            if !launched {
                let _ = Command::new("powershell.exe").spawn();
            }
        }
    }
}
