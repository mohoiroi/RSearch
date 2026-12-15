use std::collections::VecDeque;
use std::ffi::c_void;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::mem;
use std::ptr;
use std::sync::OnceLock;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{HANDLE, HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, DrawTextW, FillRect,
    GetDC, GetObjectW, LineTo, MoveToEx, ReleaseDC, SelectObject, SetBkMode, SetStretchBltMode,
    SetTextColor, StretchBlt, BITMAP, DT_CALCRECT, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HALFTONE, HBITMAP, HDC, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows_sys::Win32::UI::WindowsAndMessaging::{CopyImage, IMAGE_BITMAP, LR_CREATEDIBSECTION};

use crate::i18n::{is_en, tr};
use crate::layout::{scale_px, BoxRect};
use crate::shell::{query_detailed_metadata, to_wide_null};
use crate::theme::{to_win_rect, Palette, ThemeResources};

const MAX_PREVIEW_BYTES: usize = 6144;
const MAX_THUMB_SIDE: u32 = 384;

const TEXT_PREVIEW_EXTS: &[&str] = &[
    "txt", "md", "rs", "ts", "tsx", "js", "jsx", "json", "toml", "ini", "cfg", "conf", "log",
    "csv", "xml", "html", "htm", "css", "scss", "py", "c", "cpp", "h", "hpp", "java", "go", "sh",
    "ps1", "bat", "cmd", "sql", "yaml", "yml", "env", "gitignore", "manifest", "rc",
];

const IMAGE_PREVIEW_EXTS: &[&str] = &["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "ico"];
const SHELL_THUMB_EXTS: &[&str] = &[
    "webp", "heic", "heif", "avif", "svg", "jxl", "psd", "raw", "cr2", "nef", "dng", "mp4", "mkv",
    "mov", "webm", "avi", "pdf",
];

/// `IID_IShellItemImageFactory` = `{BCC18B79-BA16-442F-80C4-8A59C30C463B}`.
const IID_ISHELLITEMIMAGEFACTORY: GUID = GUID {
    data1: 0xBCC1_8B79,
    data2: 0xBA16,
    data3: 0x442F,
    data4: [0x80, 0xC4, 0x8A, 0x59, 0xC3, 0x0C, 0x46, 0x3B],
};

#[repr(C)]
struct WinSize {
    cx: i32,
    cy: i32,
}

type ShCreateItemFromParsingNameFn =
    unsafe extern "system" fn(*const u16, *mut c_void, *const GUID, *mut *mut c_void) -> i32;

#[repr(C)]
struct GdiplusStartupInput {
    gdiplus_version: u32,
    debug_event_callback: *const c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

type GdiplusStartupFn =
    unsafe extern "system" fn(*mut usize, *const GdiplusStartupInput, *mut c_void) -> i32;
type GdipCreateBitmapFromFileFn = unsafe extern "system" fn(*const u16, *mut *mut c_void) -> i32;
type GdipGetImageDimFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
type GdipCreateFromHdcFn = unsafe extern "system" fn(HDC, *mut *mut c_void) -> i32;
type GdipSetInterpolationModeFn = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type GdipDrawImageRectIFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, i32, i32, i32, i32) -> i32;
type GdipDeleteGraphicsFn = unsafe extern "system" fn(*mut c_void) -> i32;
type GdipDisposeImageFn = unsafe extern "system" fn(*mut c_void) -> i32;

struct GdiPlusApi {
    _token: usize,
    create_bitmap_from_file: GdipCreateBitmapFromFileFn,
    get_width: GdipGetImageDimFn,
    get_height: GdipGetImageDimFn,
    create_from_hdc: GdipCreateFromHdcFn,
    set_interp_mode: GdipSetInterpolationModeFn,
    draw_image_rect_i: GdipDrawImageRectIFn,
    delete_graphics: GdipDeleteGraphicsFn,
    dispose_image: GdipDisposeImageFn,
}

static GDIPLUS: OnceLock<Option<GdiPlusApi>> = OnceLock::new();

fn gdiplus() -> Option<&'static GdiPlusApi> {
    GDIPLUS
        .get_or_init(|| {
            let dll = to_wide_null("gdiplus.dll");
            // SAFETY: Loading built-in Windows `gdiplus.dll` once for process lifetime.
            let module = unsafe { LoadLibraryW(dll.as_ptr()) };
            if module.is_null() {
                return None;
            }
            macro_rules! load_sym {
                ($name:literal, $ty:ty) => {{
                    // SAFETY: `module` is valid and symbol name is null-terminated ASCII.
                    let raw = unsafe { GetProcAddress(module, $name.as_ptr()) }?;
                    // SAFETY: Function pointer signature matches official GDI+ flat API.
                    unsafe { mem::transmute::<_, $ty>(raw) }
                }};
            }

            let startup = load_sym!(b"GdiplusStartup\0", GdiplusStartupFn);
            let create_bitmap_from_file =
                load_sym!(b"GdipCreateBitmapFromFile\0", GdipCreateBitmapFromFileFn);
            let get_width = load_sym!(b"GdipGetImageWidth\0", GdipGetImageDimFn);
            let get_height = load_sym!(b"GdipGetImageHeight\0", GdipGetImageDimFn);
            let create_from_hdc = load_sym!(b"GdipCreateFromHDC\0", GdipCreateFromHdcFn);
            let set_interp_mode =
                load_sym!(b"GdipSetInterpolationMode\0", GdipSetInterpolationModeFn);
            let draw_image_rect_i = load_sym!(b"GdipDrawImageRectI\0", GdipDrawImageRectIFn);
            let delete_graphics = load_sym!(b"GdipDeleteGraphics\0", GdipDeleteGraphicsFn);
            let dispose_image = load_sym!(b"GdipDisposeImage\0", GdipDisposeImageFn);

            let input = GdiplusStartupInput {
                gdiplus_version: 1,
                debug_event_callback: ptr::null(),
                suppress_background_thread: 0,
                suppress_external_codecs: 0,
            };
            let mut token = 0usize;
            // SAFETY: Valid startup input struct and output token pointer.
            let status = unsafe { startup(&mut token, &input, ptr::null_mut()) };
            if status != 0 {
                return None;
            }
            Some(GdiPlusApi {
                _token: token,
                create_bitmap_from_file,
                get_width,
                get_height,
                create_from_hdc,
                set_interp_mode,
                draw_image_rect_i,
                delete_graphics,
                dispose_image,
            })
        })
        .as_ref()
}

/// Copies a previewed `PreviewBitmap` directly onto the Windows Clipboard (`CF_BITMAP`).
pub fn copy_preview_image_to_clipboard(hwnd: HWND, bmp: &PreviewBitmap) -> bool {
    const CF_BITMAP: u32 = 2;
    if bmp.hbitmap.is_null() {
        return false;
    }
    // SAFETY: Cloning `HBITMAP` via `CopyImage` so the clipboard takes exclusive ownership of the copy.
    unsafe {
        let cloned = CopyImage(
            bmp.hbitmap as HANDLE,
            IMAGE_BITMAP,
            0,
            0,
            LR_CREATEDIBSECTION,
        );
        if cloned.is_null() {
            return false;
        }
        if OpenClipboard(hwnd) == 0 {
            DeleteObject(cloned);
            return false;
        }
        EmptyClipboard();
        let ok = !SetClipboardData(CF_BITMAP, cloned).is_null();
        CloseClipboard();
        if !ok {
            DeleteObject(cloned);
        }
        ok
    }
}

/// Owned GDI bitmap handle for cached image thumbnail preview (auto-freed on drop).
pub struct PreviewBitmap {
    pub hbitmap: HBITMAP,
    pub thumb_w: i32,
    pub thumb_h: i32,
    pub orig_w: u32,
    pub orig_h: u32,
}

// SAFETY: Win32 GDI `HBITMAP` handles are process-global objects created on a worker thread
// and transferred exclusively to the UI thread for `BitBlt` and `DeleteObject` on drop.
unsafe impl Send for PreviewBitmap {}

impl Drop for PreviewBitmap {
    fn drop(&mut self) {
        if !self.hbitmap.is_null() {
            // SAFETY: `self.hbitmap` is an owned GDI bitmap created by `CreateCompatibleBitmap`.
            unsafe {
                DeleteObject(self.hbitmap);
            }
        }
    }
}

/// Cached preview payload for the currently selected item (loaded lazily on selection change).
pub struct PreviewData {
    pub path: String,
    pub name: String,
    pub kind_label: String,
    pub size_label: String,
    pub modified_label: String,
    pub created_label: String,
    pub attrs_label: String,
    pub snippet: Option<String>,
    pub highlight_term: Option<String>,
    pub match_line: Option<usize>,
    pub image: Option<PreviewBitmap>,
}

impl PreviewData {
    pub fn load(
        name: String,
        full_path: String,
        is_dir: bool,
        content_term: Option<String>,
    ) -> Self {
        let meta = query_detailed_metadata(&full_path, is_dir);
        let image = if !is_dir && is_image_previewable(&name) {
            load_image_thumbnail(&full_path).or_else(|| load_shell_thumbnail(&full_path))
        } else if !is_dir && is_shell_thumb_previewable(&name) {
            load_shell_thumbnail(&full_path)
        } else {
            None
        };

        let kind_label = if is_dir {
            tr("Thư mục", "Folder").to_owned()
        } else {
            let base = name
                .rsplit_once('.')
                .map(|(_, ext)| {
                    if is_en() {
                        format!(".{} File", ext.to_ascii_uppercase())
                    } else {
                        format!("Tệp .{}", ext.to_ascii_uppercase())
                    }
                })
                .unwrap_or_else(|| tr("Tệp", "File").to_owned());
            if let Some(ref img) = image {
                if img.orig_w > 0 && img.orig_h > 0 {
                    format!("{base} · {} × {}", img.orig_w, img.orig_h)
                } else {
                    base
                }
            } else {
                base
            }
        };

        let active_term = content_term
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        let (snippet, match_line) = if is_dir {
            (read_folder_snippet(&full_path), None)
        } else if image.is_none() && is_zip_previewable(&name) {
            (read_zip_snippet(&full_path), None)
        } else if image.is_none() && is_text_previewable(&name) {
            match read_text_snippet(&full_path, active_term.as_deref()) {
                Some((s, ln)) => (Some(s), ln),
                None => (None, None),
            }
        } else {
            (None, None)
        };

        Self {
            path: full_path,
            name,
            kind_label,
            size_label: if is_dir {
                "—".to_owned()
            } else {
                meta.size_text
            },
            modified_label: meta.modified_text,
            created_label: meta.created_text,
            attrs_label: meta.attrs_text,
            snippet,
            highlight_term: active_term,
            match_line,
            image,
        }
    }
}

fn is_zip_previewable(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("zip") || ext.eq_ignore_ascii_case("jar"))
}

/// Pure-Rust ZIP Central Directory listing (zero extra crates, O(1) seek from EOF even on GB archives).
fn read_zip_snippet(path: &str) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < 22 {
        return None;
    }
    let tail_len = file_len.min(65_557) as usize;
    file.seek(SeekFrom::Start(file_len - tail_len as u64)).ok()?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail).ok()?;

    // Locate End of Central Directory signature `PK\x05\x06` scanning backwards.
    let eocd_pos = (0..=tail_len.saturating_sub(22))
        .rev()
        .find(|&i| &tail[i..i + 4] == b"PK\x05\x06")?;
    let total_entries = u16::from_le_bytes([tail[eocd_pos + 10], tail[eocd_pos + 11]]) as usize;
    let cd_size = u32::from_le_bytes(tail[eocd_pos + 12..eocd_pos + 16].try_into().ok()?) as usize;
    let cd_offset = u32::from_le_bytes(tail[eocd_pos + 16..eocd_pos + 20].try_into().ok()?) as u64;

    if cd_offset >= file_len {
        return None;
    }
    let read_cap = cd_size.min(64 * 1024);
    file.seek(SeekFrom::Start(cd_offset)).ok()?;
    let mut cd = vec![0u8; read_cap];
    let n = file.read(&mut cd).ok()?;
    cd.truncate(n);

    let mut out = if is_en() {
        format!("ZIP Archive ({total_entries} entries):\n")
    } else {
        format!("Kho nén ZIP ({total_entries} mục):\n")
    };
    const MAX_SHOWN: usize = 20;
    let mut pos = 0usize;
    let mut shown = 0usize;
    while pos + 46 <= cd.len() && shown < MAX_SHOWN {
        if &cd[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        let uncomp_size = u32::from_le_bytes(cd[pos + 24..pos + 28].try_into().ok()?) as u64;
        let name_len = u16::from_le_bytes([cd[pos + 28], cd[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd[pos + 30], cd[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd[pos + 32], cd[pos + 33]]) as usize;
        let next = pos + 46 + name_len + extra_len + comment_len;
        if pos + 46 + name_len > cd.len() {
            break;
        }
        let name = String::from_utf8_lossy(&cd[pos + 46..pos + 46 + name_len]);
        if name.ends_with('/') {
            out.push_str(&format!("▸ [{name}]\n"));
        } else if uncomp_size >= 1024 * 1024 {
            out.push_str(&format!("  {name} ({:.1} MB)\n", uncomp_size as f64 / 1_048_576.0));
        } else if uncomp_size >= 1024 {
            out.push_str(&format!("  {name} ({} KB)\n", uncomp_size / 1024));
        } else {
            out.push_str(&format!("  {name} ({uncomp_size} B)\n"));
        }
        shown += 1;
        pos = next;
    }
    if total_entries > shown {
        out.push_str(&format!("  … (+{} more)", total_entries - shown));
    }
    Some(out)
}

fn read_folder_snippet(path: &str) -> Option<String> {
    let entries = std::fs::read_dir(path).ok()?;
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut total = 0usize;
    let mut truncated = false;
    const CAP: usize = 16;
    const SCAN_CAP: usize = 200;

    for entry in entries.flatten() {
        total += 1;
        if total > SCAN_CAP {
            truncated = true;
            break;
        }
        if dirs.len() + files.len() < CAP * 2 {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_d = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_d {
                dirs.push(name);
            } else {
                files.push(name);
            }
        }
    }
    if total == 0 {
        return Some(tr("Thư mục trống", "Empty folder").to_owned());
    }
    dirs.sort_unstable_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    files.sort_unstable_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));

    let mut out = String::new();
    if truncated {
        if is_en() {
            out.push_str(&format!("Folder contents ({SCAN_CAP}+ items):\n"));
        } else {
            out.push_str(&format!("Nội dung thư mục ({SCAN_CAP}+ mục):\n"));
        }
    } else if is_en() {
        out.push_str(&format!("Folder contents ({total} items):\n"));
    } else {
        out.push_str(&format!("Nội dung thư mục ({total} mục):\n"));
    }
    let mut shown = 0usize;
    for d in &dirs {
        if shown >= CAP {
            break;
        }
        out.push_str("▸ [");
        out.push_str(d);
        out.push_str("]\n");
        shown += 1;
    }
    for f in &files {
        if shown >= CAP {
            break;
        }
        out.push_str("  ");
        out.push_str(f);
        out.push('\n');
        shown += 1;
    }
    if total > shown {
        out.push_str("  …");
    }
    Some(out)
}

fn is_shell_thumb_previewable(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    SHELL_THUMB_EXTS
        .iter()
        .any(|&allowed| ext.eq_ignore_ascii_case(allowed))
}

/// Decodes modern formats (`.webp`, `.heic`, `.avif`, `.svg`, `.mp4`, `.pdf`...) via Windows
/// Shell `IShellItemImageFactory::GetImage` using installed WIC / Shell thumbnail codecs.
fn load_shell_thumbnail(path: &str) -> Option<PreviewBitmap> {
    static SH_CREATE_ITEM: OnceLock<Option<ShCreateItemFromParsingNameFn>> = OnceLock::new();
    let create_item = *SH_CREATE_ITEM
        .get_or_init(|| {
            let dll = to_wide_null("shell32.dll");
            // SAFETY: Loading standard `shell32.dll` and resolving `SHCreateItemFromParsingName`.
            unsafe {
                let m = LoadLibraryW(dll.as_ptr());
                if m.is_null() {
                    return None;
                }
                let raw = GetProcAddress(m, b"SHCreateItemFromParsingName\0".as_ptr())?;
                Some(mem::transmute::<_, ShCreateItemFromParsingNameFn>(raw))
            }
        })
        .as_ref()?;

    let wide = to_wide_null(path);
    // SAFETY: Initializing STA OLE on this worker thread, requesting a 384×384 Shell thumbnail
    // `HBITMAP`, releasing the COM factory, and uninitializing OLE before returning.
    unsafe {
        let ole_ok = OleInitialize(ptr::null()) >= 0;
        let mut factory: *mut c_void = ptr::null_mut();
        let hr = create_item(
            wide.as_ptr(),
            ptr::null_mut(),
            &IID_ISHELLITEMIMAGEFACTORY,
            &mut factory,
        );
        let mut hbmp: HBITMAP = ptr::null_mut();
        if hr >= 0 && !factory.is_null() {
            let vtbl = *(factory as *const *const usize);
            // `IShellItemImageFactory::GetImage` is vtable slot 3 (after IUnknown 0..2).
            let get_image: unsafe extern "system" fn(
                *mut c_void,
                WinSize,
                u32,
                *mut HBITMAP,
            ) -> i32 = mem::transmute(*vtbl.add(3));
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                mem::transmute(*vtbl.add(2));
            // SIIGBF_THUMBNAILONLY (0x08) | SIIGBF_BIGGERSIZEOK (0x01)
            let _ = get_image(
                factory,
                WinSize {
                    cx: MAX_THUMB_SIDE as i32,
                    cy: MAX_THUMB_SIDE as i32,
                },
                0x09,
                &mut hbmp,
            );
            release(factory);
        }
        if ole_ok {
            OleUninitialize();
        }
        if hbmp.is_null() {
            return None;
        }
        let mut bm: BITMAP = mem::zeroed();
        if GetObjectW(hbmp, mem::size_of::<BITMAP>() as i32, ptr::addr_of_mut!(bm).cast()) == 0
            || bm.bmWidth <= 0
            || bm.bmHeight <= 0
        {
            DeleteObject(hbmp);
            return None;
        }
        Some(PreviewBitmap {
            hbitmap: hbmp,
            thumb_w: bm.bmWidth,
            thumb_h: bm.bmHeight,
            orig_w: 0,
            orig_h: 0,
        })
    }
}

fn is_image_previewable(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    IMAGE_PREVIEW_EXTS
        .iter()
        .any(|&allowed| ext.eq_ignore_ascii_case(allowed))
}

/// Decodes an image via built-in `gdiplus.dll` into a bounded `HBITMAP` thumbnail and immediately
/// disposes the GDI+ image so no file handle remains locked on disk.
fn load_image_thumbnail(path: &str) -> Option<PreviewBitmap> {
    let api = gdiplus()?;
    let wide = to_wide_null(path);
    let mut gp_img: *mut c_void = ptr::null_mut();

    // SAFETY: `wide` is null-terminated UTF-16; `gp_img` receives the allocated GDI+ bitmap.
    if unsafe { (api.create_bitmap_from_file)(wide.as_ptr(), &mut gp_img) } != 0 || gp_img.is_null()
    {
        return None;
    }

    let (mut orig_w, mut orig_h) = (0u32, 0u32);
    // SAFETY: `gp_img` is a valid GDI+ image handle.
    unsafe {
        (api.get_width)(gp_img, &mut orig_w);
        (api.get_height)(gp_img, &mut orig_h);
    }
    if orig_w == 0 || orig_h == 0 {
        // SAFETY: Disposing invalid-dimension image before returning.
        unsafe {
            (api.dispose_image)(gp_img);
        }
        return None;
    }

    let max_side = orig_w.max(orig_h);
    let (thumb_w, thumb_h) = if max_side > MAX_THUMB_SIDE {
        let scale = MAX_THUMB_SIDE as f64 / max_side as f64;
        (
            ((orig_w as f64 * scale).round() as i32).max(1),
            ((orig_h as f64 * scale).round() as i32).max(1),
        )
    } else {
        (orig_w as i32, orig_h as i32)
    };

    // SAFETY: Creating a screen-compatible memory DC and `HBITMAP`, drawing the scaled GDI+ image
    // onto it, then releasing the DC and disposing `gp_img` so the disk file is unlocked immediately.
    let hbitmap = unsafe {
        let screen_dc = GetDC(ptr::null_mut());
        if screen_dc.is_null() {
            (api.dispose_image)(gp_img);
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmp = CreateCompatibleBitmap(screen_dc, thumb_w, thumb_h);
        ReleaseDC(ptr::null_mut(), screen_dc);

        if mem_dc.is_null() || bmp.is_null() {
            if !bmp.is_null() {
                DeleteObject(bmp);
            }
            if !mem_dc.is_null() {
                DeleteDC(mem_dc);
            }
            (api.dispose_image)(gp_img);
            return None;
        }

        let old_bmp = SelectObject(mem_dc, bmp);
        let fill_rc = RECT {
            left: 0,
            top: 0,
            right: thumb_w,
            bottom: thumb_h,
        };
        let bg_brush = windows_sys::Win32::Graphics::Gdi::CreateSolidBrush(Palette::CANVAS);
        FillRect(mem_dc, &fill_rc, bg_brush);
        DeleteObject(bg_brush);

        let mut gp_gfx: *mut c_void = ptr::null_mut();
        if (api.create_from_hdc)(mem_dc, &mut gp_gfx) == 0 && !gp_gfx.is_null() {
            // InterpolationModeHighQualityBicubic = 7
            (api.set_interp_mode)(gp_gfx, 7);
            (api.draw_image_rect_i)(gp_gfx, gp_img, 0, 0, thumb_w, thumb_h);
            (api.delete_graphics)(gp_gfx);
        }

        SelectObject(mem_dc, old_bmp);
        DeleteDC(mem_dc);
        (api.dispose_image)(gp_img);
        bmp
    };

    Some(PreviewBitmap {
        hbitmap,
        thumb_w,
        thumb_h,
        orig_w,
        orig_h,
    })
}

fn is_text_previewable(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    TEXT_PREVIEW_EXTS
        .iter()
        .any(|&allowed| ext.eq_ignore_ascii_case(allowed))
}

/// Bounded byte limit when streaming a file to locate a `content:` match line.
const MAX_CONTENT_SCAN_BYTES: usize = 1024 * 1024;

fn find_ci_ranges(haystack: &str, needle_lower: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    if needle_lower.is_empty() || haystack.is_empty() {
        return ranges;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle_lower.as_bytes();
        let nlen = nb.len();
        if nlen > hb.len() {
            return ranges;
        }
        let mut i = 0;
        while i + nlen <= hb.len() {
            if hb[i..i + nlen].eq_ignore_ascii_case(nb) {
                ranges.push((i, i + nlen));
                i += nlen;
            } else {
                i += 1;
            }
        }
        return ranges;
    }
    let hay_chars: Vec<(usize, char)> = haystack.char_indices().collect();
    let lower_chars: Vec<char> = hay_chars
        .iter()
        .map(|(_, c)| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    let nlen = needle_chars.len();
    if nlen == 0 || nlen > lower_chars.len() {
        return ranges;
    }
    let mut i = 0;
    while i + nlen <= lower_chars.len() {
        if lower_chars[i..i + nlen] == needle_chars[..] {
            let start_b = hay_chars[i].0;
            let end_b = if i + nlen < hay_chars.len() {
                hay_chars[i + nlen].0
            } else {
                haystack.len()
            };
            ranges.push((start_b, end_b));
            i += nlen;
        } else {
            i += 1;
        }
    }
    ranges
}

fn read_text_snippet(path: &str, content_term: Option<&str>) -> Option<(String, Option<usize>)> {
    if let Some(term) = content_term.filter(|t| !t.is_empty()) {
        if let Some(found) = read_matching_snippet(path, term) {
            return Some(found);
        }
    }
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; MAX_PREVIEW_BYTES];
    let n = file.read(&mut buf).ok()?;
    buf.truncate(n);
    // Reject binary files containing NUL bytes.
    if buf.contains(&0) {
        return None;
    }
    let text = String::from_utf8_lossy(&buf)
        .replace("\r\n", "\n")
        .replace('\t', "  ");
    Some((text, None))
}

fn read_matching_snippet(path: &str, term: &str) -> Option<(String, Option<usize>)> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::with_capacity(16 * 1024, file);
    let needle_lower = term.to_lowercase();
    let mut prev_lines: VecDeque<(usize, String)> = VecDeque::with_capacity(3);
    let mut raw_buf: Vec<u8> = Vec::with_capacity(256);
    let mut scanned = 0usize;
    let mut line_no = 0usize;
    let mut out = String::with_capacity(1024);
    let mut matched_line: Option<usize> = None;
    let mut after_remaining = 0usize;

    while scanned < MAX_CONTENT_SCAN_BYTES {
        raw_buf.clear();
        let n = reader.read_until(b'\n', &mut raw_buf).ok()?;
        if n == 0 {
            break;
        }
        scanned += n;
        if raw_buf.contains(&0) {
            return None;
        }
        line_no += 1;
        let clean = String::from_utf8_lossy(&raw_buf)
            .trim_end_matches(['\r', '\n'])
            .replace('\t', "  ");
        if matched_line.is_none() {
            if !find_ci_ranges(&clean, &needle_lower).is_empty() {
                matched_line = Some(line_no);
                for (ln, prev) in prev_lines.drain(..) {
                    out.push_str(&format!("{ln:>4} | {prev}\n"));
                }
                out.push_str(&format!("{line_no:>4} | {clean}\n"));
                after_remaining = 20;
            } else {
                if prev_lines.len() >= 2 {
                    prev_lines.pop_front();
                }
                prev_lines.push_back((line_no, clean));
            }
        } else {
            out.push_str(&format!("{line_no:>4} | {clean}\n"));
            after_remaining = after_remaining.saturating_sub(1);
            if after_remaining == 0 || out.len() >= MAX_PREVIEW_BYTES {
                break;
            }
        }
    }

    matched_line.map(|ln| (out, Some(ln)))
}

/// Paints the dark right-hand Preview Pane (metadata card + UTF-8 text preview).
pub fn draw_preview_pane(
    hdc: HDC,
    pane: BoxRect,
    data: Option<&PreviewData>,
    dpi: u32,
    theme: &ThemeResources,
) {
    if pane.w < 40 || pane.h < 40 {
        return;
    }

    let wr = to_win_rect(pane);
    let pad = scale_px(14, dpi);
    let inner_x = pane.x + pad;
    let inner_r = pane.right() - pad;

    // SAFETY: `hdc` is a valid paint DC; all GDI objects are restored before returning.
    unsafe {
        FillRect(hdc, &wr, theme.brush_filter);

        // Crisp 1px left vertical divider separating ListView and Preview Pane.
        let old_pen = SelectObject(hdc, theme.pen_border);
        MoveToEx(hdc, pane.x, pane.y, std::ptr::null_mut());
        LineTo(hdc, pane.x, pane.bottom());
        SelectObject(hdc, old_pen);

        SetBkMode(hdc, TRANSPARENT as i32);

        let Some(info) = data else {
            let old_font = SelectObject(hdc, theme.font_small);
            SetTextColor(hdc, theme.col_text_muted);
            let mut rc = RECT {
                left: inner_x,
                top: pane.y + pad,
                right: inner_r,
                bottom: pane.bottom() - pad,
            };
            let msg = to_wide_null(tr(
                "Chọn một mục để xem thông tin & nội dung xem trước (Alt+P)",
                "Select an item to view details & preview (Alt+P)",
            ));
            DrawTextW(
                hdc,
                msg.as_ptr(),
                (msg.len().saturating_sub(1)) as i32,
                &mut rc,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
            SelectObject(hdc, old_font);
            return;
        };

        let mut y = pane.y + pad;

        // Title (filename)
        let old_font = SelectObject(hdc, theme.font_ui_semibold);
        SetTextColor(hdc, theme.col_text_primary);
        let title_h = scale_px(22, dpi);
        let mut title_rc = RECT {
            left: inner_x,
            top: y,
            right: inner_r,
            bottom: y + title_h,
        };
        let title_w = to_wide_null(&info.name);
        DrawTextW(
            hdc,
            title_w.as_ptr(),
            (title_w.len().saturating_sub(1)) as i32,
            &mut title_rc,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        y += title_h + scale_px(4, dpi);

        // Kind badge
        SelectObject(hdc, theme.font_small);
        SetTextColor(hdc, theme.accent_color);
        let meta_row_h = scale_px(18, dpi);
        let mut kind_rc = RECT {
            left: inner_x,
            top: y,
            right: inner_r,
            bottom: y + meta_row_h,
        };
        let kind_w = to_wide_null(&info.kind_label);
        DrawTextW(
            hdc,
            kind_w.as_ptr(),
            (kind_w.len().saturating_sub(1)) as i32,
            &mut kind_rc,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        y += meta_row_h + scale_px(10, dpi);

        // Metadata rows
        let rows: [(&str, &str); 5] = [
            (tr("Kích thước:", "Size:"), &info.size_label),
            (tr("Ngày sửa:", "Modified:"), &info.modified_label),
            (tr("Ngày tạo:", "Created:"), &info.created_label),
            (tr("Thuộc tính:", "Attributes:"), &info.attrs_label),
            (tr("Đường dẫn:", "Path:"), &info.path),
        ];

        for (label, value) in rows {
            if y + meta_row_h > pane.bottom() - pad {
                break;
            }
            let label_w = scale_px(76, dpi);
            let mut lrc = RECT {
                left: inner_x,
                top: y,
                right: (inner_x + label_w).min(inner_r),
                bottom: y + meta_row_h,
            };
            SetTextColor(hdc, theme.col_text_muted);
            let lw = to_wide_null(label);
            DrawTextW(
                hdc,
                lw.as_ptr(),
                (lw.len().saturating_sub(1)) as i32,
                &mut lrc,
                DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
            );

            let mut vrc = RECT {
                left: (inner_x + label_w).min(inner_r),
                top: y,
                right: inner_r,
                bottom: y + meta_row_h,
            };
            SetTextColor(hdc, theme.col_text_secondary);
            let vw = to_wide_null(value);
            DrawTextW(
                hdc,
                vw.as_ptr(),
                (vw.len().saturating_sub(1)) as i32,
                &mut vrc,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            y += meta_row_h + scale_px(2, dpi);
        }

        // Divider + Text snippet box
        y += scale_px(8, dpi);
        if y + scale_px(40, dpi) < pane.bottom() - pad {
            let old_p = SelectObject(hdc, theme.pen_border);
            MoveToEx(hdc, inner_x, y, std::ptr::null_mut());
            LineTo(hdc, inner_r, y);
            SelectObject(hdc, old_p);
            y += scale_px(10, dpi);

            if let Some(ref img) = info.image {
                let box_rc = RECT {
                    left: inner_x,
                    top: y,
                    right: inner_r,
                    bottom: pane.bottom() - pad,
                };
                FillRect(hdc, &box_rc, theme.brush_canvas);
                let avail_w = (box_rc.right - box_rc.left - scale_px(12, dpi)).max(1);
                let avail_h = (box_rc.bottom - box_rc.top - scale_px(12, dpi)).max(1);
                let scale = (avail_w as f64 / img.thumb_w as f64)
                    .min(avail_h as f64 / img.thumb_h as f64)
                    .min(1.0);
                let draw_w = ((img.thumb_w as f64 * scale).round() as i32).max(1);
                let draw_h = ((img.thumb_h as f64 * scale).round() as i32).max(1);
                let draw_x = box_rc.left + (box_rc.right - box_rc.left - draw_w) / 2;
                let draw_y = box_rc.top + (box_rc.bottom - box_rc.top - draw_h) / 2;

                let src_dc = CreateCompatibleDC(hdc);
                if !src_dc.is_null() {
                    let old_bmp = SelectObject(src_dc, img.hbitmap);
                    SetStretchBltMode(hdc, HALFTONE as i32);
                    StretchBlt(
                        hdc,
                        draw_x,
                        draw_y,
                        draw_w,
                        draw_h,
                        src_dc,
                        0,
                        0,
                        img.thumb_w,
                        img.thumb_h,
                        SRCCOPY,
                    );
                    SelectObject(src_dc, old_bmp);
                    DeleteDC(src_dc);
                }
                // Crisp 1px border around previewed image thumbnail
                let old_ip = SelectObject(hdc, theme.pen_border);
                MoveToEx(hdc, draw_x, draw_y, ptr::null_mut());
                LineTo(hdc, draw_x + draw_w, draw_y);
                LineTo(hdc, draw_x + draw_w, draw_y + draw_h);
                LineTo(hdc, draw_x, draw_y + draw_h);
                LineTo(hdc, draw_x, draw_y);
                SelectObject(hdc, old_ip);
            } else if let Some(ref snippet) = info.snippet {
                let code_rc = RECT {
                    left: inner_x,
                    top: y,
                    right: inner_r,
                    bottom: pane.bottom() - pad,
                };
                FillRect(hdc, &code_rc, theme.brush_canvas);
                let mut top_y = code_rc.top + scale_px(6, dpi);
                let pad_x = scale_px(8, dpi);
                let text_l = code_rc.left + pad_x;
                let text_r = code_rc.right - pad_x;
                let text_b = code_rc.bottom - scale_px(6, dpi);

                if let Some(ref term) = info.highlight_term {
                    if let Some(ln) = info.match_line {
                        let hdr_h = scale_px(18, dpi);
                        let mut hrc = RECT {
                            left: text_l,
                            top: top_y,
                            right: text_r,
                            bottom: (top_y + hdr_h).min(text_b),
                        };
                        SelectObject(hdc, theme.font_small);
                        SetTextColor(hdc, theme.accent_color);
                        let hw = to_wide_null(&format!("Khớp tại dòng {ln} · \"{term}\""));
                        DrawTextW(
                            hdc,
                            hw.as_ptr(),
                            (hw.len().saturating_sub(1)) as i32,
                            &mut hrc,
                            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                        top_y += hdr_h + scale_px(4, dpi);
                    }
                    SelectObject(hdc, theme.font_mono);
                    let needle_lower = term.to_lowercase();
                    let line_h = scale_px(17, dpi).max(14);
                    let mut ly = top_y;
                    for line in snippet.lines() {
                        if ly + line_h > text_b {
                            break;
                        }
                        let ranges = find_ci_ranges(line, &needle_lower);
                        if ranges.is_empty() {
                            let mut lrc = RECT {
                                left: text_l,
                                top: ly,
                                right: text_r,
                                bottom: ly + line_h,
                            };
                            SetTextColor(hdc, theme.col_text_secondary);
                            let lw = to_wide_null(line);
                            DrawTextW(
                                hdc,
                                lw.as_ptr(),
                                (lw.len().saturating_sub(1)) as i32,
                                &mut lrc,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                            );
                        } else {
                            let mut cur_x = text_l;
                            let mut last = 0usize;
                            let mut draw_seg = |seg: &str, is_hit: bool| {
                                if seg.is_empty() || cur_x >= text_r {
                                    return;
                                }
                                let sw = to_wide_null(seg);
                                let slen = sw.len().saturating_sub(1) as i32;
                                let mut mrc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                                DrawTextW(
                                    hdc,
                                    sw.as_ptr(),
                                    slen,
                                    &mut mrc,
                                    DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
                                );
                                let seg_w = (mrc.right - mrc.left).max(0);
                                let mut drc = RECT {
                                    left: cur_x,
                                    top: ly,
                                    right: (cur_x + seg_w).min(text_r),
                                    bottom: ly + line_h,
                                };
                                if is_hit {
                                    FillRect(hdc, &drc, theme.brush_pill_active);
                                    SetTextColor(hdc, theme.accent_color);
                                } else {
                                    SetTextColor(hdc, theme.col_text_secondary);
                                }
                                DrawTextW(
                                    hdc,
                                    sw.as_ptr(),
                                    slen,
                                    &mut drc,
                                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                                );
                                cur_x = drc.right;
                            };
                            for (s, e) in ranges {
                                if s > last {
                                    draw_seg(&line[last..s], false);
                                }
                                draw_seg(&line[s..e], true);
                                last = e;
                            }
                            if last < line.len() {
                                draw_seg(&line[last..], false);
                            }
                        }
                        ly += line_h;
                    }
                } else {
                    SelectObject(hdc, theme.font_mono);
                    let line_h = scale_px(16, dpi).max(12);
                    let mut ly = top_y;
                    for line in snippet.lines() {
                        if ly + line_h > text_b {
                            break;
                        }
                        let trimmed = line.trim_start();
                        let line_col = if trimmed.starts_with("//")
                            || trimmed.starts_with('#')
                            || trimmed.starts_with("--")
                            || trimmed.starts_with("/*")
                            || trimmed.starts_with('*')
                        {
                            theme.col_text_muted
                        } else if trimmed.starts_with("pub ")
                            || trimmed.starts_with("fn ")
                            || trimmed.starts_with("struct ")
                            || trimmed.starts_with("enum ")
                            || trimmed.starts_with("impl ")
                            || trimmed.starts_with("def ")
                            || trimmed.starts_with("class ")
                            || trimmed.starts_with("function ")
                            || trimmed.starts_with("export ")
                            || trimmed.starts_with("▸ [")
                        {
                            theme.accent_color
                        } else {
                            theme.col_text_secondary
                        };
                        let mut lrc = RECT {
                            left: text_l,
                            top: ly,
                            right: text_r,
                            bottom: ly + line_h,
                        };
                        SetTextColor(hdc, line_col);
                        let lw = to_wide_null(line);
                        DrawTextW(
                            hdc,
                            lw.as_ptr(),
                            (lw.len().saturating_sub(1)) as i32,
                            &mut lrc,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                        ly += line_h;
                    }
                }
            } else {
                let mut hint_rc = RECT {
                    left: inner_x,
                    top: y,
                    right: inner_r,
                    bottom: pane.bottom() - pad,
                };
                SetTextColor(hdc, theme.col_text_muted);
                let hw = to_wide_null(
                    tr(
                        "Nhấn Enter để mở tệp, Ctrl+Enter để mở thư mục chứa, Alt+Enter để xem Properties.",
                        "Press Enter to open, Ctrl+Enter to reveal in Explorer, Alt+Enter for Properties.",
                    ),
                );
                DrawTextW(
                    hdc,
                    hw.as_ptr(),
                    (hw.len().saturating_sub(1)) as i32,
                    &mut hint_rc,
                    DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
                );
            }
        }

        SelectObject(hdc, old_font);
    }
}
