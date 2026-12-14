#![allow(dead_code)]

use std::ffi::c_void;
use std::mem;
use std::ptr;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{COLORREF, HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject,
    DrawTextW, Ellipse, FillRect, GetStockObject, GetTextFaceW, LineTo, MoveToEx, RoundRect,
    SelectObject, SetBkMode, SetDCBrushColor, SetDCPenColor, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DC_BRUSH, DC_PEN, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CALCRECT, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FF_SWISS,
    FW_NORMAL, FW_SEMIBOLD, HBRUSH, HDC, HFONT, HPEN, OUT_DEFAULT_PRECIS, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, SetLayeredWindowAttributes, SetWindowLongPtrW, GWL_EXSTYLE, LWA_ALPHA,
    WS_EX_LAYERED,
};

use crate::layout::{scale_px, BoxRect};
use crate::shell::to_wide_null;

/// Helper to construct Win32 `COLORREF` (`0x00BBGGRR`) from standard `(r, g, b)`.
pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

/// Cohesive Windows 11 Fluent Dark palette (warm neutral charcoal + Fluent Sky Blue `#60CDFF`).
/// Zero clash with native Windows ListView selection, scrollbars, and dark context menus.
pub struct Palette;

impl Palette {
    pub const CANVAS: COLORREF = rgb(25, 25, 25); // #191919 — main content canvas
    pub const ROW_ALT: COLORREF = rgb(29, 29, 29); // #1D1D1D — ultra-subtle zebra row
    pub const HEADER_BG: COLORREF = rgb(24, 24, 27); // #18181B — sleek obsidian command bar
    pub const FILTER_BG: COLORREF = rgb(20, 20, 23); // #141417 — subtle recessed filter strip
    pub const TABLE_HDR_BG: COLORREF = rgb(30, 30, 30); // #1E1E1E — custom table column header
    pub const STATUS_BG: COLORREF = rgb(32, 32, 32); // #202020 — status bar
    pub const INPUT_BG: COLORREF = rgb(41, 41, 41); // #292929 — search input surface
    pub const PILL_HOVER: COLORREF = rgb(52, 52, 52); // #343434 — crisp subtle hover
    pub const PILL_ACTIVE_BG: COLORREF = rgb(25, 58, 79); // #193A4F — soft Fluent blue tint
    pub const PILL_ACTIVE_BORDER: COLORREF = rgb(96, 205, 255); // #60CDFF — Fluent accent
    pub const BORDER: COLORREF = rgb(48, 48, 48); // #303030 — clean 1px hairline
    pub const BORDER_FOCUS: COLORREF = rgb(96, 205, 255); // #60CDFF — Fluent focus border
    pub const TEXT_PRIMARY: COLORREF = rgb(243, 243, 243); // #F3F3F3 — >= 15:1 contrast
    pub const TEXT_SECONDARY: COLORREF = rgb(168, 168, 168); // #A8A8A8 — >= 7.2:1 contrast
    pub const TEXT_MUTED: COLORREF = rgb(126, 126, 126); // #7E7E7E — >= 4.6:1 contrast
    pub const ACCENT_TEXT: COLORREF = rgb(96, 205, 255); // #60CDFF — Fluent Sky Blue
    pub const STATUS_OK: COLORREF = rgb(108, 203, 95); // #6CCB5F — Fluent green
    pub const STATUS_WARN: COLORREF = rgb(252, 225, 0); // #FCE100 — Fluent amber
    pub const STATUS_SCAN: COLORREF = rgb(96, 205, 255); // #60CDFF — Fluent blue
}

/// 5 flat UI accent presets `(accent, subtle_tint)` selectable in Options -> Giao diện.
pub const ACCENT_PRESETS: [(COLORREF, COLORREF); 5] = [
    (rgb(96, 205, 255), rgb(25, 58, 79)),   // 0: Sky Blue
    (rgb(45, 212, 191), rgb(19, 60, 56)),   // 1: Teal
    (rgb(74, 222, 128), rgb(23, 59, 38)),   // 2: Green
    (rgb(167, 139, 250), rgb(46, 36, 77)),  // 3: Violet
    (rgb(251, 146, 60), rgb(71, 42, 20)),   // 4: Orange
];

/// Computes a harmonious dark tint background from any accent `COLORREF`.
pub const fn accent_tint_for(accent: COLORREF) -> COLORREF {
    let r = ((accent & 0xFF) / 4) + 12;
    let g = (((accent >> 8) & 0xFF) / 4) + 12;
    let b = (((accent >> 16) & 0xFF) / 4) + 12;
    rgb(r as u8, g as u8, b as u8)
}

/// Computes a soft pastel tint background for Light mode from any accent `COLORREF`.
pub const fn accent_tint_light_for(accent: COLORREF) -> COLORREF {
    let r = 255 - ((255 - (accent & 0xFF)) / 6);
    let g = 255 - ((255 - ((accent >> 8) & 0xFF)) / 6);
    let b = 255 - ((255 - ((accent >> 16) & 0xFF)) / 6);
    rgb(r as u8, g as u8, b as u8)
}

/// Darkens bright pastel accents slightly for crisp >= 4.5:1 text contrast on Light surfaces.
pub const fn accent_for_light(accent: COLORREF) -> COLORREF {
    let r = ((accent & 0xFF) * 65) / 100;
    let g = (((accent >> 8) & 0xFF) * 65) / 100;
    let b = (((accent >> 16) & 0xFF) * 65) / 100;
    rgb(r as u8, g as u8, b as u8)
}

/// Reads Windows 10/11 `AppsUseLightTheme` registry preference (`1` = Light, `0` = Dark).
pub fn detect_windows_light_mode() -> bool {
    let subkey = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = to_wide_null("AppsUseLightTheme");
    let mut hkey: HKEY = ptr::null_mut();
    // SAFETY: Opening HKCU Personalize key read-only.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if status != 0 || hkey.is_null() {
        return false;
    }
    let mut data: u32 = 0;
    let mut data_len: u32 = mem::size_of::<u32>() as u32;
    // SAFETY: Reading 4-byte DWORD from open `hkey`, then closing `hkey`.
    let q_status = unsafe {
        let rc = RegQueryValueExW(
            hkey,
            value.as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            ptr::addr_of_mut!(data).cast::<u8>(),
            &mut data_len,
        );
        RegCloseKey(hkey);
        rc
    };
    q_status == 0 && data != 0
}

/// Resolves whether Light theme should be active for `theme_mode` (`0` = Dark, `1` = Light, `2` = Auto).
pub fn resolve_is_light(theme_mode: u8) -> bool {
    match theme_mode {
        0 => false,
        1 => true,
        _ => detect_windows_light_mode(),
    }
}

/// Owned GDI fonts, brushes, and pens for the active Fluent Dark/Light theme; freed on Drop.
pub struct ThemeResources {
    pub is_light: bool,
    pub accent_color: COLORREF,
    pub col_canvas: COLORREF,
    pub col_header: COLORREF,
    pub col_border: COLORREF,
    pub col_text_primary: COLORREF,
    pub col_text_secondary: COLORREF,
    pub col_text_muted: COLORREF,
    pub font_ui: HFONT,
    pub font_ui_semibold: HFONT,
    pub font_heading: HFONT,
    pub font_search: HFONT,
    pub font_flow_search: HFONT,
    pub font_flow_title: HFONT,
    pub font_small: HFONT,
    pub font_mono: HFONT,
    pub font_empty_title: HFONT,
    pub font_icon: HFONT,
    pub font_icon_lg: HFONT,
    pub font_icon_small: HFONT,
    pub brush_canvas: HBRUSH,
    pub brush_header: HBRUSH,
    pub brush_filter: HBRUSH,
    pub brush_table_hdr: HBRUSH,
    pub brush_status: HBRUSH,
    pub brush_input: HBRUSH,
    pub brush_pill_hover: HBRUSH,
    pub brush_pill_active: HBRUSH,
    pub brush_accent: HBRUSH,
    pub brush_row_sel: HBRUSH,
    pub brush_row_hover: HBRUSH,
    pub brush_scroll: HBRUSH,
    pub brush_scroll_hover: HBRUSH,
    pub pen_border: HPEN,
    pub pen_focus: HPEN,
    pub pen_active: HPEN,
    pub pen_icon: HPEN,
}

impl ThemeResources {
    pub fn new(
        dpi: u32,
        font_delta: i32,
        accent_preset: u8,
        custom_accent: Option<COLORREF>,
        theme_mode: u8,
    ) -> Self {
        const CLEARTYPE_NATURAL_QUALITY: u32 = 6;
        let is_light = resolve_is_light(theme_mode);
        let (preset_accent, preset_tint) =
            ACCENT_PRESETS[(accent_preset as usize).min(ACCENT_PRESETS.len() - 1)];
        let raw_accent = custom_accent.unwrap_or(preset_accent);
        let accent_color = if is_light {
            accent_for_light(raw_accent)
        } else {
            raw_accent
        };
        let accent_tint = if is_light {
            accent_tint_light_for(raw_accent)
        } else {
            custom_accent.map(accent_tint_for).unwrap_or(preset_tint)
        };
        let (
            col_canvas,
            col_header,
            col_filter,
            col_table_hdr,
            col_status,
            col_input,
            col_pill_hover,
            col_row_sel,
            col_row_hover,
            col_scroll,
            col_scroll_hover,
            col_border,
            col_text_primary,
            col_text_secondary,
            col_text_muted,
        ) = if is_light {
            (
                rgb(249, 249, 251), // canvas
                rgb(243, 244, 247), // header
                rgb(236, 238, 242), // filter
                rgb(240, 241, 245), // table hdr
                rgb(241, 242, 246), // status
                rgb(255, 255, 255), // input
                rgb(228, 230, 236), // pill hover
                rgb(228, 238, 249), // row sel
                rgb(237, 239, 244), // row hover
                rgb(184, 188, 196), // scroll
                rgb(140, 144, 154), // scroll hover
                rgb(218, 220, 226), // border
                rgb(24, 24, 28),    // text primary
                rgb(86, 88, 98),    // text secondary
                rgb(118, 120, 130), // text muted
            )
        } else {
            (
                Palette::CANVAS,
                Palette::HEADER_BG,
                Palette::FILTER_BG,
                Palette::TABLE_HDR_BG,
                Palette::STATUS_BG,
                Palette::INPUT_BG,
                Palette::PILL_HOVER,
                rgb(44, 51, 61),
                rgb(38, 38, 38),
                rgb(78, 78, 78),
                rgb(120, 120, 120),
                Palette::BORDER,
                Palette::TEXT_PRIMARY,
                Palette::TEXT_SECONDARY,
                Palette::TEXT_MUTED,
            )
        };
        let delta = font_delta.clamp(-2, 4);
        let create_font = |face: &str, px: i32, weight: u32| -> HFONT {
            let wide = to_wide_null(face);
            let final_px = (px + delta).max(11);
            // SAFETY: `wide` is null-terminated; returns a valid GDI `HFONT`.
            unsafe {
                CreateFontW(
                    -scale_px(final_px, dpi),
                    0,
                    0,
                    0,
                    weight as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    CLEARTYPE_NATURAL_QUALITY,
                    (DEFAULT_PITCH | FF_SWISS) as u32,
                    wide.as_ptr(),
                )
            }
        };

        let create_fixed_font = |face: &str, px: i32, weight: u32| -> HFONT {
            let wide = to_wide_null(face);
            // SAFETY: `wide` is null-terminated; returns a valid GDI `HFONT`.
            unsafe {
                CreateFontW(
                    -scale_px(px, dpi),
                    0,
                    0,
                    0,
                    weight as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    CLEARTYPE_QUALITY as u32,
                    (DEFAULT_PITCH | FF_SWISS) as u32,
                    wide.as_ptr(),
                )
            }
        };

        // Use native ClearType-hinted `Segoe UI` / `Segoe UI Semibold` for razor-sharp Vietnamese
        // GDI rendering (avoids variable-font GDI diacritic/weight distortion).
        let icon_face = resolve_fluent_icon_face();
        let ui_face = "Segoe UI";
        let semibold_face = resolve_font_face("Segoe UI Semibold", "Segoe UI");
        let mono_face = resolve_font_face("Cascadia Mono", "Consolas");
        let sb_weight = if semibold_face == "Segoe UI Semibold" { FW_NORMAL } else { FW_SEMIBOLD };

        // SAFETY: Creating standard GDI solid brushes and 1px pens.
        unsafe {
            Self {
                is_light,
                accent_color,
                col_canvas,
                col_header,
                col_border,
                col_text_primary,
                col_text_secondary,
                col_text_muted,
                font_ui: create_font(ui_face, 14, FW_NORMAL),
                font_ui_semibold: create_font(semibold_face, 14, sb_weight),
                font_heading: create_font(semibold_face, 16, sb_weight),
                font_search: create_font(ui_face, 15, FW_NORMAL),
                font_flow_search: create_font(ui_face, 16, FW_NORMAL),
                font_flow_title: create_font(ui_face, 14, FW_NORMAL),
                font_small: create_font(ui_face, 12, FW_NORMAL),
                font_mono: create_font(mono_face, 13, FW_NORMAL),
                font_empty_title: create_font(semibold_face, 18, sb_weight),
                font_icon: create_fixed_font(icon_face, 14, FW_NORMAL),
                font_icon_lg: create_fixed_font(icon_face, 16, FW_NORMAL),
                font_icon_small: create_fixed_font(icon_face, 9, FW_NORMAL),
                brush_canvas: CreateSolidBrush(col_canvas),
                brush_header: CreateSolidBrush(col_header),
                brush_filter: CreateSolidBrush(col_filter),
                brush_table_hdr: CreateSolidBrush(col_table_hdr),
                brush_status: CreateSolidBrush(col_status),
                brush_input: CreateSolidBrush(col_input),
                brush_pill_hover: CreateSolidBrush(col_pill_hover),
                brush_pill_active: CreateSolidBrush(accent_tint),
                brush_accent: CreateSolidBrush(accent_color),
                brush_row_sel: CreateSolidBrush(col_row_sel),
                brush_row_hover: CreateSolidBrush(col_row_hover),
                brush_scroll: CreateSolidBrush(col_scroll),
                brush_scroll_hover: CreateSolidBrush(col_scroll_hover),
                pen_border: CreatePen(PS_SOLID as i32, 1, col_border),
                pen_focus: CreatePen(PS_SOLID as i32, 1, accent_color),
                pen_active: CreatePen(PS_SOLID as i32, 1, accent_color),
                pen_icon: CreatePen(PS_SOLID as i32, 2, col_text_secondary),
            }
        }
    }
}

impl Drop for ThemeResources {
    fn drop(&mut self) {
        // SAFETY: All GDI objects were created by `ThemeResources::new` and are deleted once.
        unsafe {
            DeleteObject(self.font_ui);
            DeleteObject(self.font_ui_semibold);
            DeleteObject(self.font_heading);
            DeleteObject(self.font_search);
            DeleteObject(self.font_flow_search);
            DeleteObject(self.font_flow_title);
            DeleteObject(self.font_small);
            DeleteObject(self.font_mono);
            DeleteObject(self.font_empty_title);
            DeleteObject(self.font_icon);
            DeleteObject(self.font_icon_lg);
            DeleteObject(self.font_icon_small);
            DeleteObject(self.brush_canvas);
            DeleteObject(self.brush_header);
            DeleteObject(self.brush_filter);
            DeleteObject(self.brush_table_hdr);
            DeleteObject(self.brush_status);
            DeleteObject(self.brush_input);
            DeleteObject(self.brush_pill_hover);
            DeleteObject(self.brush_pill_active);
            DeleteObject(self.brush_accent);
            DeleteObject(self.brush_row_sel);
            DeleteObject(self.brush_row_hover);
            DeleteObject(self.brush_scroll);
            DeleteObject(self.brush_scroll_hover);
            DeleteObject(self.pen_border);
            DeleteObject(self.pen_focus);
            DeleteObject(self.pen_active);
            DeleteObject(self.pen_icon);
        }
    }
}

/// Resolves the sharpest built-in Windows Fluent vector icon font (`Segoe Fluent Icons` on Win11,
/// `Segoe MDL2 Assets` on Win10).
fn resolve_fluent_icon_face() -> &'static str {
    resolve_font_face("Segoe Fluent Icons", "Segoe MDL2 Assets")
}

/// Resolves `preferred` if installed on this Windows version, otherwise returns `fallback`.
fn resolve_font_face(preferred: &'static str, fallback: &'static str) -> &'static str {
    let probe = to_wide_null(preferred);
    // SAFETY: Creating a temporary memory DC and font solely to check the resolved typeface name.
    let ok = unsafe {
        let dc = CreateCompatibleDC(ptr::null_mut());
        if dc.is_null() {
            false
        } else {
            let f = CreateFontW(
                -14,
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_SWISS) as u32,
                probe.as_ptr(),
            );
            let old = SelectObject(dc, f);
            let mut face_buf = [0u16; 64];
            let len = GetTextFaceW(dc, face_buf.len() as i32, face_buf.as_mut_ptr());
            SelectObject(dc, old);
            DeleteObject(f);
            DeleteDC(dc);
            if len > 0 {
                let actual = String::from_utf16_lossy(&face_buf[..(len as usize).saturating_sub(1)]);
                actual.eq_ignore_ascii_case(preferred)
            } else {
                false
            }
        }
    };
    if ok { preferred } else { fallback }
}

/// Enables Per-Monitor V2 DPI awareness at process startup so fonts and icons render razor-sharp
/// at 100%, 125%, 150%, 200% DPI (even in debug builds without an embedded manifest).
pub fn enable_per_monitor_dpi() {
    let dll = to_wide_null("user32.dll");
    // SAFETY: Loading standard `user32.dll` and invoking `SetProcessDpiAwarenessContext(-4)`
    // (`DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`).
    unsafe {
        let hmod = LoadLibraryW(dll.as_ptr());
        if !hmod.is_null() {
            if let Some(proc) = GetProcAddress(hmod, b"SetProcessDpiAwarenessContext\0".as_ptr()) {
                let set_ctx: extern "system" fn(isize) -> i32 = mem::transmute(proc);
                set_ctx(-4);
            }
        }
    }
}

/// Enables Windows 10 1903+ / Windows 11 native dark scrollbars and dark popup menus via `uxtheme.dll`.
pub fn enable_app_dark_mode() {
    let dll = to_wide_null("uxtheme.dll");
    // SAFETY: Loading standard system DLL `uxtheme.dll`.
    let hmod = unsafe { LoadLibraryW(dll.as_ptr()) };
    if hmod.is_null() {
        return;
    }
    // SAFETY: Ordinals 135 (`SetPreferredAppMode`) and 136 (`FlushMenuThemes`) on Win10 1903+ / Win11.
    unsafe {
        if let Some(proc) = GetProcAddress(hmod, 135 as *const u8) {
            let set_preferred: extern "system" fn(i32) -> i32 = mem::transmute(proc);
            set_preferred(2); // ForceDark
        }
        if let Some(proc) = GetProcAddress(hmod, 136 as *const u8) {
            let flush_menus: extern "system" fn() = mem::transmute(proc);
            flush_menus();
        }
    }
}

/// Applies `SetWindowTheme(hwnd, theme_name, null)` dynamically via cached `uxtheme.dll` pointer.
pub fn apply_window_theme(hwnd: HWND, theme_name: &str) {
    type SetWindowThemeFn = unsafe extern "system" fn(HWND, *const u16, *const u16) -> i32;
    static SET_THEME: OnceLock<Option<SetWindowThemeFn>> = OnceLock::new();

    // SAFETY: `uxtheme.dll` is loaded at most once; `SetWindowTheme` matches official Win32 ABI.
    let set_theme = *SET_THEME.get_or_init(|| unsafe {
        let dll = to_wide_null("uxtheme.dll");
        let hmod = LoadLibraryW(dll.as_ptr());
        if hmod.is_null() {
            return None;
        }
        GetProcAddress(hmod, b"SetWindowTheme\0".as_ptr())
            .map(|proc| mem::transmute::<_, SetWindowThemeFn>(proc))
    });
    if let Some(f) = set_theme {
        let wide = to_wide_null(theme_name);
        // SAFETY: `hwnd` is valid and `wide` is null-terminated UTF-16.
        unsafe {
            f(hwnd, wide.as_ptr(), ptr::null());
        }
    }
}

/// Configures Windows 11 dark titlebar blended seamlessly into dark dialog surface (`#111114`).
/// Enables immersive dark/light titlebar and rounded corners on modal dialogs (`Cài đặt`, `Đổi tên`).
pub fn apply_dwm_dialog_chrome(hwnd: HWND, is_light: bool) {
    const DWMWA_CAPTION_COLOR: u32 = 35;
    let dark: i32 = if is_light { 0 } else { 1 };
    let corner: u32 = DWMWCP_ROUND as u32;
    let caption: COLORREF = if is_light { rgb(236, 238, 243) } else { rgb(17, 17, 20) };
    let border: COLORREF = if is_light { rgb(214, 218, 226) } else { rgb(44, 44, 52) };
    // SAFETY: `hwnd` is a valid top-level window; pointers point to 4-byte stack values.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            ptr::addr_of!(dark).cast::<c_void>(),
            mem::size_of::<i32>() as u32,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            ptr::addr_of!(corner).cast::<c_void>(),
            mem::size_of::<u32>() as u32,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            ptr::addr_of!(caption).cast::<c_void>(),
            mem::size_of::<COLORREF>() as u32,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            ptr::addr_of!(border).cast::<c_void>(),
            mem::size_of::<COLORREF>() as u32,
        );
    }
}

pub fn apply_dwm_dark_chrome(hwnd: HWND) {
    apply_dwm_dialog_chrome(hwnd, false);
}

/// Configures Windows 11 Flow Launcher floating rounded card chrome (`DWMWCP_ROUND` + theme border + Acrylic).
pub fn apply_dwm_flow_chrome(
    hwnd: HWND,
    acrylic: bool,
    opacity: u8,
    border_color: COLORREF,
    is_light: bool,
) {
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMSBT_NONE: i32 = 1;
    const DWMSBT_TRANSIENTWINDOW: i32 = 3; // Acrylic

    let dark: i32 = if is_light { 0 } else { 1 };
    let corner: u32 = DWMWCP_ROUND as u32;
    let backdrop: i32 = if acrylic { DWMSBT_TRANSIENTWINDOW } else { DWMSBT_NONE };
    let border: COLORREF = border_color;
    let alpha = if acrylic { opacity.clamp(178, 255) } else { 255 };
    // SAFETY: `hwnd` is a valid popup window; all DWM attribute values are 4-byte stack values.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            ptr::addr_of!(dark).cast::<c_void>(),
            mem::size_of::<i32>() as u32,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            ptr::addr_of!(corner).cast::<c_void>(),
            mem::size_of::<u32>() as u32,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            ptr::addr_of!(backdrop).cast::<c_void>(),
            mem::size_of::<i32>() as u32,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            ptr::addr_of!(border).cast::<c_void>(),
            mem::size_of::<COLORREF>() as u32,
        );
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if (ex & (WS_EX_LAYERED as isize)) == 0 {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED as isize));
        }
        SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
    }
}

pub fn to_win_rect(r: BoxRect) -> RECT {
    RECT {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}

/// Draws a clean hairline horizontal divider at `y` across `[0..width]`.
pub fn draw_divider(hdc: HDC, y: i32, width: i32, theme: &ThemeResources) {
    // SAFETY: `hdc` is a valid paint DC; pen is restored after drawing.
    unsafe {
        let old_pen = SelectObject(hdc, theme.pen_border);
        MoveToEx(hdc, 0, y, ptr::null_mut());
        LineTo(hdc, width, y);
        SelectObject(hdc, old_pen);
    }
}

/// Paints a subtle top menu-bar item (`Tệp`, `Chỉnh sửa`, `Xem`, `Tìm kiếm`, `Công cụ`).
pub fn draw_menu_item(
    hdc: HDC,
    rect: BoxRect,
    label: &str,
    hovered: bool,
    dpi: u32,
    theme: &ThemeResources,
) {
    let mut wr = to_win_rect(rect);
    let wide = to_wide_null(label);
    let radius = scale_px(4, dpi);
    // SAFETY: `hdc` is a valid paint DC; GDI objects are restored after drawing.
    unsafe {
        if hovered {
            let old_brush = SelectObject(hdc, theme.brush_pill_hover);
            let old_pen = SelectObject(hdc, theme.pen_border);
            RoundRect(hdc, wr.left, wr.top, wr.right, wr.bottom, radius, radius);
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
        }
        let old_font = SelectObject(hdc, theme.font_small);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(
            hdc,
            if hovered {
                theme.col_text_primary
            } else {
                theme.col_text_secondary
            },
        );
        DrawTextW(
            hdc,
            wide.as_ptr(),
            (wide.len().saturating_sub(1)) as i32,
            &mut wr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old_font);
    }
}

/// Paints the top-right live index summary badge (dot + total files + drives).
pub fn draw_top_index_badge(
    hdc: HDC,
    rect: BoxRect,
    dot_color: COLORREF,
    text: &str,
    dpi: u32,
    theme: &ThemeResources,
) {
    if rect.w < scale_px(120, dpi) || text.is_empty() {
        return;
    }
    let mut wr = to_win_rect(rect);
    let wide = to_wide_null(text);
    // SAFETY: `hdc` is a valid paint DC; temporary dot brush/pen deleted before returning.
    unsafe {
        let old_font = SelectObject(hdc, theme.font_small);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, theme.col_text_muted);
        DrawTextW(
            hdc,
            wide.as_ptr(),
            (wide.len().saturating_sub(1)) as i32,
            &mut wr,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(hdc, old_font);

        // Small status dot on the far right edge using stock DC_BRUSH/DC_PEN (0 GDI allocations/frame).
        let dot_size = scale_px(6, dpi);
        let dx = rect.right() + scale_px(5, dpi);
        let dy = rect.y + (rect.h - dot_size) / 2;
        let ob = SelectObject(hdc, GetStockObject(DC_BRUSH));
        let op = SelectObject(hdc, GetStockObject(DC_PEN));
        SetDCBrushColor(hdc, dot_color);
        SetDCPenColor(hdc, dot_color);
        Ellipse(hdc, dx, dy, dx + dot_size, dy + dot_size);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
    }
}

/// Paints the Drive Scope item right beside the top menu items (flat, razor-sharp, no blurry box).
pub fn draw_drive_selector(
    hdc: HDC,
    rect: BoxRect,
    label: &str,
    filtered: bool,
    hovered: bool,
    dpi: u32,
    theme: &ThemeResources,
) {
    let radius = scale_px(6, dpi);
    let pad = scale_px(6, dpi);
    let wide = to_wide_null(label);

    // SAFETY: `hdc` is a valid paint DC; all GDI handles are restored or deleted before returning.
    unsafe {
        if hovered {
            let ob = SelectObject(hdc, theme.brush_pill_hover);
            let op = SelectObject(hdc, theme.pen_border);
            RoundRect(hdc, rect.x, rect.y + 1, rect.right(), rect.bottom() - 1, radius, radius);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
        }

        // Compact Fluent ChevronDown (`\u{E70D}`) on the right
        let chev_w = scale_px(12, dpi);
        let mut chev_rc = RECT {
            left: rect.right() - chev_w - scale_px(4, dpi),
            top: rect.y + scale_px(1, dpi),
            right: rect.right() - scale_px(4, dpi),
            bottom: rect.bottom(),
        };
        let old_ifont = SelectObject(hdc, theme.font_icon_small);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(
            hdc,
            if hovered || filtered {
                theme.col_text_primary
            } else {
                theme.col_text_muted
            },
        );
        let chev_glyph = [0xE70Du16];
        DrawTextW(
            hdc,
            chev_glyph.as_ptr(),
            1,
            &mut chev_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old_ifont);

        let old_font = SelectObject(hdc, theme.font_small);
        SetTextColor(
            hdc,
            if hovered || filtered {
                theme.col_text_primary
            } else {
                theme.col_text_muted
            },
        );
        let mut trc = RECT {
            left: rect.x + pad,
            top: rect.y,
            right: (chev_rc.left - scale_px(1, dpi)).max(rect.x + pad + 8),
            bottom: rect.bottom(),
        };
        DrawTextW(
            hdc,
            wide.as_ptr(),
            (wide.len().saturating_sub(1)) as i32,
            &mut trc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(hdc, old_font);
    }
}

/// Paints the hero 40px rounded search bar with Fluent focus border and subtle magnifying glass.
pub fn draw_search_frame(hdc: HDC, frame: BoxRect, focused: bool, dpi: u32, theme: &ThemeResources) {
    let radius = scale_px(8, dpi);
    // SAFETY: `hdc` is a valid paint DC; GDI objects are restored.
    unsafe {
        let old_brush = SelectObject(hdc, theme.brush_input);
        let old_pen = SelectObject(
            hdc,
            if focused {
                theme.pen_focus
            } else {
                theme.pen_border
            },
        );
        RoundRect(
            hdc,
            frame.x,
            frame.y,
            frame.right(),
            frame.bottom(),
            radius,
            radius,
        );
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
    }

    // Razor-sharp ClearType Fluent Search glyph (`\u{E721}`)
    let mut icon_rc = RECT {
        left: frame.x + scale_px(8, dpi),
        top: frame.y,
        right: frame.x + scale_px(32, dpi),
        bottom: frame.bottom(),
    };
    // SAFETY: `hdc` is a valid paint DC; font is restored after drawing.
    unsafe {
        let old_font = SelectObject(hdc, theme.font_icon);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(
            hdc,
            if focused {
                theme.accent_color
            } else {
                theme.col_text_secondary
            },
        );
        let search_glyph = [0xE721u16];
        DrawTextW(
            hdc,
            search_glyph.as_ptr(),
            1,
            &mut icon_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old_font);
    }
}

/// Paints a sleek VS Code-style inline toggle button inside the search bar (borderless when inactive).
pub fn draw_inline_toggle(
    hdc: HDC,
    rect: BoxRect,
    label: &str,
    active: bool,
    hovered: bool,
    dpi: u32,
    theme: &ThemeResources,
) {
    let mut wr = to_win_rect(rect);
    let wide = to_wide_null(label);
    let radius = scale_px(5, dpi);

    // SAFETY: `hdc` is a valid paint DC; GDI objects are restored.
    unsafe {
        if active {
            let ob = SelectObject(hdc, theme.brush_pill_active);
            let op = SelectObject(hdc, theme.pen_active);
            RoundRect(hdc, wr.left, wr.top, wr.right, wr.bottom, radius, radius);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
        } else if hovered {
            let ob = SelectObject(hdc, theme.brush_pill_hover);
            let op = SelectObject(hdc, theme.pen_border);
            RoundRect(hdc, wr.left, wr.top, wr.right, wr.bottom, radius, radius);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
        }

        let old_font = SelectObject(hdc, theme.font_small);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(
            hdc,
            if active {
                theme.accent_color
            } else if hovered {
                theme.col_text_primary
            } else {
                theme.col_text_muted
            },
        );
        DrawTextW(
            hdc,
            wide.as_ptr(),
            (wide.len().saturating_sub(1)) as i32,
            &mut wr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old_font);
    }
}

/// Paints a clean Windows 11 / Linear-style underline tab (no heavy box borders).
#[allow(clippy::too_many_arguments)]
pub fn draw_underline_tab(
    hdc: HDC,
    rect: BoxRect,
    label: &str,
    active: bool,
    hovered: bool,
    draw_static_bar: bool,
    dpi: u32,
    theme: &ThemeResources,
) {
    let mut wr = to_win_rect(rect);
    let wide = to_wide_null(label);

    // SAFETY: `hdc` is a valid paint DC; GDI objects are restored.
    unsafe {
        let old_font = SelectObject(hdc, theme.font_small);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(
            hdc,
            if active {
                theme.col_text_primary
            } else if hovered {
                theme.col_text_primary
            } else {
                theme.col_text_muted
            },
        );
        DrawTextW(
            hdc,
            wide.as_ptr(),
            (wide.len().saturating_sub(1)) as i32,
            &mut wr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old_font);

        if active && draw_static_bar {
            let ind_h = scale_px(2, dpi).max(2);
            let inset = scale_px(8, dpi);
            let ind_rc = RECT {
                left: rect.x + inset,
                top: rect.bottom() - ind_h,
                right: rect.right() - inset,
                bottom: rect.bottom(),
            };
            FillRect(hdc, &ind_rc, theme.brush_accent);
        }
    }
}

/// Paints our custom dark table column header (replaces Win32's clunky light `SysHeader32`!).
pub fn draw_table_header(
    hdc: HDC,
    band: BoxRect,
    cols: &[BoxRect; 4],
    labels: &[&str; 4],
    right_align: &[bool; 4],
    sort_col: Option<usize>,
    sort_asc: bool,
    hover_col: Option<usize>,
    dpi: u32,
    theme: &ThemeResources,
) {
    let band_rc = to_win_rect(band);
    let pad = scale_px(10, dpi);

    // SAFETY: `hdc` is a valid paint DC; GDI objects are restored.
    unsafe {
        FillRect(hdc, &band_rc, theme.brush_table_hdr);
        let old_font = SelectObject(hdc, theme.font_small);
        SetBkMode(hdc, TRANSPARENT as i32);

        for i in 0..4 {
            let c = cols[i];
            if hover_col == Some(i) {
                let hrc = to_win_rect(c);
                FillRect(hdc, &hrc, theme.brush_pill_hover);
            }

            let text = if sort_col == Some(i) {
                let arrow = if sort_asc { " ▲" } else { " ▼" };
                format!("{}{arrow}", labels[i])
            } else {
                labels[i].to_owned()
            };
            let wide = to_wide_null(&text);
            let mut trc = RECT {
                left: c.x + pad,
                top: c.y,
                right: (c.right() - pad).max(c.x + pad),
                bottom: c.bottom(),
            };
            SetTextColor(
                hdc,
                if sort_col == Some(i) {
                    Palette::ACCENT_TEXT
                } else if hover_col == Some(i) {
                    Palette::TEXT_PRIMARY
                } else {
                    Palette::TEXT_MUTED
                },
            );
            let align = if right_align[i] { DT_RIGHT } else { DT_LEFT };
            DrawTextW(
                hdc,
                wide.as_ptr(),
                (wide.len().saturating_sub(1)) as i32,
                &mut trc,
                align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            // Subtle column separator tick
            if i < 3 {
                let old_pen = SelectObject(hdc, theme.pen_border);
                let sep_pad = scale_px(7, dpi);
                MoveToEx(hdc, c.right(), c.y + sep_pad, ptr::null_mut());
                LineTo(hdc, c.right(), c.bottom() - sep_pad);
                SelectObject(hdc, old_pen);
            }
        }

        SelectObject(hdc, old_font);
        draw_divider(hdc, band.bottom() - 1, band.right(), theme);
    }
}

/// Paints a quiet, professional empty-state cheat sheet when no search query is entered yet.
pub fn draw_empty_state(hdc: HDC, area: BoxRect, dpi: u32, theme: &ThemeResources) {
    let wr = to_win_rect(area);
    // SAFETY: `hdc` is a valid paint DC; GDI objects are restored.
    unsafe {
        FillRect(hdc, &wr, theme.brush_canvas);
        SetBkMode(hdc, TRANSPARENT as i32);

        let center_y = area.y + (area.h / 2) - scale_px(56, dpi);
        let old_font = SelectObject(hdc, theme.font_empty_title);
        SetTextColor(hdc, theme.col_text_secondary);
        let mut title_rc = RECT {
            left: area.x + scale_px(24, dpi),
            top: center_y,
            right: area.right() - scale_px(24, dpi),
            bottom: center_y + scale_px(28, dpi),
        };
        let title_w = to_wide_null("RSearch");
        DrawTextW(
            hdc,
            title_w.as_ptr(),
            (title_w.len().saturating_sub(1)) as i32,
            &mut title_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        SelectObject(hdc, theme.font_small);
        SetTextColor(hdc, theme.col_text_muted);
        let hints = [
            "Gõ không dấu tự khớp có dấu   ·   bao cao  →  Báo cáo 2026.pdf",
            "Lọc nâng cao:   ext:pdf;docx   ·   size:>50mb   ·   dm:today   ·   dm:thisweek   ·   !draft",
            "Phím tắt:   Enter Mở   ·   Ctrl+Enter Thư mục   ·   Alt+P Xem trước   ·   Alt+↑/↓ Lịch sử   ·   Alt+Space",
        ];
        let mut y = center_y + scale_px(36, dpi);
        let line_h = scale_px(22, dpi);
        for line in hints {
            let mut rc = RECT {
                left: area.x + scale_px(24, dpi),
                top: y,
                right: area.right() - scale_px(24, dpi),
                bottom: y + line_h,
            };
            let w = to_wide_null(line);
            DrawTextW(
                hdc,
                w.as_ptr(),
                (w.len().saturating_sub(1)) as i32,
                &mut rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            y += line_h;
        }
        SelectObject(hdc, old_font);
    }
}

/// Paints the right-aligned tabular match count & timing badge in the tab strip.
pub fn draw_match_badge(hdc: HDC, rect: BoxRect, text: &str, theme: &ThemeResources) {
    if rect.w < 60 || text.is_empty() {
        return;
    }
    let mut wr = to_win_rect(rect);
    let wide = to_wide_null(text);
    // SAFETY: `hdc` is a valid paint DC; font handle is restored.
    unsafe {
        let old_font = SelectObject(hdc, theme.font_mono);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, theme.accent_color);
        DrawTextW(
            hdc,
            wide.as_ptr(),
            (wide.len().saturating_sub(1)) as i32,
            &mut wr,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SelectObject(hdc, old_font);
    }
}

/// Paints the clean bottom status bar (selected path or toast on left, subtle hints on right).
pub fn draw_status_bar(
    hdc: HDC,
    bar: BoxRect,
    left_text: &str,
    right_text: &str,
    dpi: u32,
    theme: &ThemeResources,
) {
    let wr = to_win_rect(bar);
    let pad = scale_px(16, dpi);

    // SAFETY: `hdc` is a valid paint DC; font handle is restored.
    unsafe {
        FillRect(hdc, &wr, theme.brush_status);
        draw_divider(hdc, bar.y, bar.right(), theme);

        SetBkMode(hdc, TRANSPARENT as i32);
        let old_font = SelectObject(hdc, theme.font_small);

        let right_wide = to_wide_null(right_text);
        let mut calc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        DrawTextW(
            hdc,
            right_wide.as_ptr(),
            (right_wide.len().saturating_sub(1)) as i32,
            &mut calc,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        let measured_right_w = calc.right;
        let show_right = bar.w > measured_right_w + scale_px(260, dpi);

        let mut right_rc = RECT {
            left: (bar.right() - pad - measured_right_w).max(bar.x),
            top: bar.y,
            right: bar.right() - pad,
            bottom: bar.bottom(),
        };
        if show_right {
            SetTextColor(hdc, theme.col_text_muted);
            DrawTextW(
                hdc,
                right_wide.as_ptr(),
                (right_wide.len().saturating_sub(1)) as i32,
                &mut right_rc,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }

        let mut left_rc = RECT {
            left: bar.x + pad,
            top: bar.y,
            right: if show_right {
                right_rc.left - scale_px(24, dpi)
            } else {
                bar.right() - pad
            },
            bottom: bar.bottom(),
        };
        SetTextColor(hdc, theme.col_text_secondary);
        let left_wide = to_wide_null(left_text);
        DrawTextW(
            hdc,
            left_wide.as_ptr(),
            (left_wide.len().saturating_sub(1)) as i32,
            &mut left_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        SelectObject(hdc, old_font);
    }
}
