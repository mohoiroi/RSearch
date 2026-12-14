use std::ffi::c_void;
use std::mem;
use std::ptr;

use rustc_hash::FxHashMap;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Controls::{ImageList_Draw, ImageList_GetIcon, ILD_TRANSPARENT};
use windows_sys::Win32::UI::Shell::{
    SHGetFileInfoW, SHFILEINFOW, SHGFI_LARGEICON, SHGFI_SMALLICON, SHGFI_SYSICONINDEX,
    SHGFI_USEFILEATTRIBUTES,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, DI_NORMAL};

use crate::shell::to_wide_null;

/// Cache mapping file extensions, directories, and `.lnk`/`.exe` app paths to Windows System
/// Small (16×16) and Large (32×32) ImageList icon indices, plus bounded cached `HICON`s for
/// razor-sharp arbitrary-size rendering without per-frame kernel handle churn.
pub struct SystemIconCache {
    himl_small: isize,
    himl_large: isize,
    himl_xlarge: isize,
    folder_icon: i32,
    generic_file_icon: i32,
    ext_to_icon: FxHashMap<String, i32>,
    path_to_icon: FxHashMap<String, i32>,
    hicon_cache: FxHashMap<(isize, i32), *mut c_void>,
}

impl SystemIconCache {
    pub fn new() -> Self {
        let (himl_small, _) = query_sys_icon("folder", FILE_ATTRIBUTE_DIRECTORY, false, true);
        let (himl_large, folder_icon) =
            query_sys_icon("folder", FILE_ATTRIBUTE_DIRECTORY, true, true);
        let himl_xlarge = query_extra_large_imagelist();
        let (_, generic_file_icon) = query_sys_icon("file", FILE_ATTRIBUTE_NORMAL, true, true);

        Self {
            himl_small,
            himl_large,
            himl_xlarge,
            folder_icon,
            generic_file_icon,
            ext_to_icon: FxHashMap::default(),
            path_to_icon: FxHashMap::default(),
            hicon_cache: FxHashMap::default(),
        }
    }

    fn destroy_cached_hicons(&mut self) {
        // SAFETY: Every cached `HICON` was returned by `ImageList_GetIcon` and owned by `self`.
        unsafe {
            for (_, hicon) in self.hicon_cache.drain() {
                if !hicon.is_null() {
                    DestroyIcon(hicon);
                }
            }
        }
        self.hicon_cache.shrink_to_fit();
    }

    /// Draws system icon `idx` at `(x, y)` scaled cleanly to `target_px × target_px`.
    /// Uses native 16px / 32px / 48px (`SHIL_EXTRALARGE`) system image lists and caches extracted
    /// `HICON`s (bounded to 64 entries) so hover/scroll frames incur zero GDI/USER handle churn.
    pub fn draw_icon(&mut self, hdc: *mut c_void, idx: i32, x: i32, y: i32, target_px: i32) {
        if idx < 0 {
            return;
        }
        // SAFETY: `hdc` is a valid paint DC; system image lists are process-shared; cached `HICON`s
        // are destroyed on `trim_cache` and `Drop`.
        unsafe {
            if target_px == 16 && self.himl_small != 0 {
                ImageList_Draw(self.himl_small, idx, hdc, x, y, ILD_TRANSPARENT);
            } else if target_px == 32 && self.himl_large != 0 {
                ImageList_Draw(self.himl_large, idx, hdc, x, y, ILD_TRANSPARENT);
            } else {
                // Always downsample from 48×48 (`SHIL_EXTRALARGE`) when available for razor-sharp edges.
                let src = if self.himl_xlarge != 0 && target_px > 20 {
                    self.himl_xlarge
                } else if self.himl_large != 0 {
                    self.himl_large
                } else {
                    self.himl_small
                };
                if src != 0 {
                    let key = (src, idx);
                    let hicon = if let Some(&cached) = self.hicon_cache.get(&key) {
                        cached
                    } else {
                        let created = ImageList_GetIcon(src, idx, ILD_TRANSPARENT);
                        if !created.is_null() {
                            if self.hicon_cache.len() >= 64 {
                                self.destroy_cached_hicons();
                            }
                            self.hicon_cache.insert(key, created);
                        }
                        created
                    };
                    if !hicon.is_null() {
                        DrawIconEx(
                            hdc,
                            x,
                            y,
                            hicon,
                            target_px,
                            target_px,
                            0,
                            ptr::null_mut(),
                            DI_NORMAL,
                        );
                    }
                }
            }
        }
    }

    /// Returns the system icon index for a file/folder by name (zero disk I/O, zero heap
    /// allocation on cache hit via 16-byte stack lowercase buffer).
    pub fn icon_for(&mut self, name: &str, is_dir: bool) -> i32 {
        if is_dir {
            return self.folder_icon;
        }
        let Some((_, ext)) = name.rsplit_once('.') else {
            return self.generic_file_icon;
        };
        if ext.is_empty() || ext.len() > 16 || !ext.is_ascii() {
            return self.generic_file_icon;
        }
        let mut stack_buf = [0u8; 16];
        for (dst, &b) in stack_buf.iter_mut().zip(ext.as_bytes()) {
            *dst = b.to_ascii_lowercase();
        }
        // SAFETY: All bytes are ASCII lowercase, therefore guaranteed valid UTF-8.
        let key_str = unsafe { std::str::from_utf8_unchecked(&stack_buf[..ext.len()]) };
        if let Some(&idx) = self.ext_to_icon.get(key_str) {
            return idx;
        }
        let mut probe_buf = [0u8; 18];
        probe_buf[0] = b'a';
        probe_buf[1] = b'.';
        probe_buf[2..2 + ext.len()].copy_from_slice(&stack_buf[..ext.len()]);
        // SAFETY: `"a."` + ASCII lowercase bytes is valid UTF-8.
        let probe = unsafe { std::str::from_utf8_unchecked(&probe_buf[..2 + ext.len()]) };
        let (_, idx) = query_sys_icon(probe, FILE_ATTRIBUTE_NORMAL, true, true);
        if self.ext_to_icon.len() >= 128 {
            self.ext_to_icon.clear();
        }
        self.ext_to_icon.insert(key_str.to_owned(), idx);
        idx
    }

    /// Resolves the real application icon for an existing `.lnk` or `.exe` path (bounded cache).
    pub fn icon_for_app_path(&mut self, path: &str) -> i32 {
        if let Some(&idx) = self.path_to_icon.get(path) {
            return idx;
        }
        let (_, idx) = if path.contains('\\') {
            query_sys_icon(path, 0, true, false)
        } else {
            query_sys_icon(path, FILE_ATTRIBUTE_NORMAL, true, true)
        };
        let resolved = if idx >= 0 { idx } else { self.generic_file_icon };
        if self.path_to_icon.len() >= 64 {
            self.path_to_icon.clear();
        }
        self.path_to_icon.insert(path.to_owned(), resolved);
        resolved
    }

    /// Releases cached `HICON` handles and oversized extension/app icon maps when hiding to background.
    pub fn trim_cache(&mut self) {
        self.destroy_cached_hicons();
        if self.ext_to_icon.len() > 64 {
            self.ext_to_icon.clear();
            self.ext_to_icon.shrink_to_fit();
        }
        if self.path_to_icon.len() > 32 {
            self.path_to_icon.clear();
            self.path_to_icon.shrink_to_fit();
        }
    }
}

impl Drop for SystemIconCache {
    fn drop(&mut self) {
        self.destroy_cached_hicons();
        if self.himl_xlarge != 0 {
            // SAFETY: `himl_xlarge` is an `IImageList*` COM pointer returned by `SHGetImageList`;
            // vtable slot 2 is `IUnknown::Release`.
            unsafe {
                let obj = self.himl_xlarge as *mut c_void;
                let vtbl = *(obj as *const *const usize);
                let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    mem::transmute(*vtbl.add(2));
                release(obj);
            }
            self.himl_xlarge = 0;
        }
    }
}

fn query_extra_large_imagelist() -> isize {
    #[repr(C)]
    struct Guid {
        d1: u32,
        d2: u16,
        d3: u16,
        d4: [u8; 8],
    }
    // IID_IImageList = {46EB5926-582E-4017-9FDF-E8998DAA0950}
    const IID_IIMAGELIST: Guid = Guid {
        d1: 0x46EB_5926,
        d2: 0x582E,
        d3: 0x4017,
        d4: [0x9F, 0xDF, 0xE8, 0x99, 0x8D, 0xAA, 0x09, 0x50],
    };
    const SHIL_EXTRALARGE: i32 = 2; // 48×48 native icons

    let dll = to_wide_null("shell32.dll");
    // SAFETY: Dynamically loading `SHGetImageList` from standard `shell32.dll` to get the 48×48 system image list.
    unsafe {
        let hmod = LoadLibraryW(dll.as_ptr());
        if hmod.is_null() {
            return 0;
        }
        let Some(proc) = GetProcAddress(hmod, b"SHGetImageList\0".as_ptr()) else {
            return 0;
        };
        let get_list: extern "system" fn(i32, *const Guid, *mut *mut c_void) -> i32 =
            mem::transmute(proc);
        let mut out: *mut c_void = ptr::null_mut();
        if get_list(SHIL_EXTRALARGE, &IID_IIMAGELIST, &mut out) == 0 && !out.is_null() {
            out as isize
        } else {
            0
        }
    }
}

fn query_sys_icon(path_or_dummy: &str, attrs: u32, large: bool, use_attrs: bool) -> (isize, i32) {
    let wide = to_wide_null(path_or_dummy);
    // SAFETY: `SHFILEINFOW` is a POD C struct; zero-initialization is valid.
    let mut sfi: SHFILEINFOW = unsafe { mem::zeroed() };
    let mut flags = SHGFI_SYSICONINDEX | if large { SHGFI_LARGEICON } else { SHGFI_SMALLICON };
    if use_attrs {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }
    // SAFETY: `wide` is null-terminated; `sfi` is writable.
    let himl = unsafe {
        SHGetFileInfoW(
            wide.as_ptr(),
            attrs,
            &mut sfi,
            mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    (himl as isize, sfi.iIcon)
}
