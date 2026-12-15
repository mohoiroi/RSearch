use std::cell::RefCell;
use std::ffi::c_void;
use std::fs;
use std::mem;
use std::ptr;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows_sys::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW, InvalidateRect, LineTo,
    MonitorFromWindow, MoveToEx, SelectObject, SetBkColor, SetBkMode, SetDIBitsToDevice,
    SetTextColor, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HDC, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_ESCAPE,
    VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::Shell::{
    SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
    BROWSEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, LoadCursorW,
    LoadImageW, MoveWindow, PeekMessageW, PostMessageW, RegisterClassExW, SendMessageW, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow, TranslateMessage,
    BN_CLICKED, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL,
    GWLP_USERDATA, HMENU, IDC_ARROW, IDC_HAND, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, MSG,
    PM_REMOVE, SW_HIDE, SW_SHOW, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_SETCURSOR, WM_SETFONT, WM_SYSKEYDOWN, WNDCLASSEXW, WS_BORDER,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_DLGMODALFRAME, WS_POPUP, WS_SYSMENU, WS_TABSTOP,
    WS_VISIBLE,
};

use crate::i18n::{is_en, set_lang, tr, Lang};
use crate::layout::{scale_px, BoxRect};
use crate::service::{launch_elevated_service_action, query_service_status, ServiceStatusKind};
use crate::settings::{
    format_hotkey, AppSettings, ONE_CLICK_APP, ONE_CLICK_FILE, ONE_CLICK_FOLDER,
    ONE_CLICK_SETTING, ONE_CLICK_WEB_CALC,
};
use crate::shell::{open_file, play_open_sound, to_wide_null, with_wide_stack};
use crate::theme::{
    apply_dwm_dark_chrome, apply_dwm_dialog_chrome, apply_window_theme, resolve_is_light, rgb,
    to_win_rect, Palette, ThemeResources, ACCENT_PRESETS,
};
use crate::updater::{
    check_latest_release, download_and_install_update, UpdateCheckResult, UpdateInfo,
    CURRENT_VERSION,
};

const EM_SETSEL: u32 = 0x00B1;
const WM_APP_DLG_UPD_CHECK: u32 = WM_APP + 21;
const WM_APP_DLG_UPD_APPLY: u32 = WM_APP + 22;
const ID_OK: isize = 1;
const ID_CANCEL: isize = 2;

const WIDTH_MIN: i32 = 600;
const WIDTH_MAX: i32 = 1080;
const ICON_MIN: i32 = 16;
const ICON_MAX: i32 = 44;
const FONT_MIN: i32 = -2;
const FONT_MAX: i32 = 4;
const OPACITY_MIN: i32 = 70;
const OPACITY_MAX: i32 = 100;

const BG_CANVAS: COLORREF = rgb(16, 16, 19);      // #101013 — MKey deep obsidian surface
const BG_SIDEBAR: COLORREF = rgb(20, 20, 23);     // #141417 — subtle header/footer band
const BG_CARD: COLORREF = rgb(23, 23, 27);        // #17171B — clean monochrome card surface
const BG_CARD_HOVER: COLORREF = rgb(31, 31, 37);  // #1F1F25 — subtle row hover
const BG_INPUT: COLORREF = rgb(30, 30, 30);       // #1E1E1E — matches `brush_table_hdr` edit fill
const BORDER_CARD: COLORREF = rgb(38, 38, 44);    // #26262C — crisp 1px monochrome card border
const BORDER_INPUT: COLORREF = rgb(48, 48, 56);   // #303038 — subtle input frame border
const BORDER_DIVIDER: COLORREF = rgb(34, 34, 40); // #222228 — hairline inner divider
const MONO_WHITE: COLORREF = rgb(244, 244, 246);  // #F4F4F6 — MKey crisp white active accent

/// Dynamic Light/Dark palette for the Settings dialog (live-switched on `theme_mode` change).
#[derive(Debug, Clone, Copy)]
struct DlgColors {
    is_light: bool,
    bg_canvas: COLORREF,
    bg_sidebar: COLORREF,
    bg_card: COLORREF,
    bg_card_hover: COLORREF,
    bg_input: COLORREF,
    border_card: COLORREF,
    border_input: COLORREF,
    border_divider: COLORREF,
    mono_accent: COLORREF,
    text_primary: COLORREF,
    text_secondary: COLORREF,
    text_muted: COLORREF,
    toggle_off_bg: COLORREF,
    toggle_off_knob: COLORREF,
    toggle_on_knob: COLORREF,
    slider_track: COLORREF,
    slider_thumb_ring: COLORREF,
    btn_bg: COLORREF,
    btn_hover: COLORREF,
    scroll_thumb: COLORREF,
}

impl DlgColors {
    fn for_mode(is_light: bool) -> Self {
        if is_light {
            Self {
                is_light: true,
                bg_canvas: rgb(243, 244, 247),
                bg_sidebar: rgb(236, 238, 243),
                bg_card: rgb(255, 255, 255),
                bg_card_hover: rgb(242, 244, 248),
                bg_input: rgb(255, 255, 255),
                border_card: rgb(222, 224, 230),
                border_input: rgb(202, 206, 214),
                border_divider: rgb(232, 234, 240),
                mono_accent: rgb(24, 24, 28),
                text_primary: rgb(24, 24, 28),
                text_secondary: rgb(82, 86, 98),
                text_muted: rgb(116, 120, 132),
                toggle_off_bg: rgb(204, 208, 216),
                toggle_off_knob: rgb(255, 255, 255),
                toggle_on_knob: rgb(255, 255, 255),
                slider_track: rgb(210, 214, 222),
                slider_thumb_ring: rgb(180, 184, 194),
                btn_bg: rgb(245, 246, 249),
                btn_hover: rgb(232, 235, 242),
                scroll_thumb: rgb(184, 188, 198),
            }
        } else {
            Self {
                is_light: false,
                bg_canvas: BG_CANVAS,
                bg_sidebar: BG_SIDEBAR,
                bg_card: BG_CARD,
                bg_card_hover: BG_CARD_HOVER,
                bg_input: BG_INPUT,
                border_card: BORDER_CARD,
                border_input: BORDER_INPUT,
                border_divider: BORDER_DIVIDER,
                mono_accent: MONO_WHITE,
                text_primary: Palette::TEXT_PRIMARY,
                text_secondary: Palette::TEXT_SECONDARY,
                text_muted: Palette::TEXT_MUTED,
                toggle_off_bg: rgb(43, 43, 51),
                toggle_off_knob: rgb(132, 132, 144),
                toggle_on_knob: rgb(18, 18, 22),
                slider_track: rgb(70, 70, 70),
                slider_thumb_ring: rgb(64, 64, 64),
                btn_bg: rgb(36, 36, 42),
                btn_hover: rgb(50, 50, 58),
                scroll_thumb: rgb(78, 78, 88),
            }
        }
    }
}

#[inline]
const fn shift_rect(r: BoxRect, dy: i32) -> BoxRect {
    BoxRect {
        x: r.x,
        y: r.y + dy,
        w: r.w,
        h: r.h,
    }
}

/// Linearly interpolates two Win32 `COLORREF` (`0x00BBGGRR`) values by `t` in `0.0..=1.0`.
#[inline]
fn lerp_color(a: COLORREF, b: COLORREF, t: f32) -> COLORREF {
    let t = t.clamp(0.0, 1.0);
    let ar = (a & 0xFF) as f32;
    let ag = ((a >> 8) & 0xFF) as f32;
    let ab = ((a >> 16) & 0xFF) as f32;
    let br = (b & 0xFF) as f32;
    let bg = ((b >> 8) & 0xFF) as f32;
    let bb = ((b >> 16) & 0xFF) as f32;
    rgb(
        (ar + (br - ar) * t).round() as u8,
        (ag + (bg - ag) * t).round() as u8,
        (ab + (bb - ab) * t).round() as u8,
    )
}

// ── Lightweight GDI+ Anti-Aliased Vector Helper (zero extra crates) ───────────────────────────────
#[repr(C)]
struct GdiplusStartupInput {
    gdiplus_version: u32,
    debug_event_callback: *const c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

type GdiplusStartupFn =
    unsafe extern "system" fn(*mut usize, *const GdiplusStartupInput, *mut c_void) -> i32;
type GdipCreateFromHdcFn = unsafe extern "system" fn(HDC, *mut *mut c_void) -> i32;
type GdipSetSmoothingModeFn = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type GdipDeleteGraphicsFn = unsafe extern "system" fn(*mut c_void) -> i32;
type GdipCreateSolidFillFn = unsafe extern "system" fn(u32, *mut *mut c_void) -> i32;
type GdipSetSolidFillColorFn = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type GdipCreatePen1Fn = unsafe extern "system" fn(u32, f32, i32, *mut *mut c_void) -> i32;
type GdipSetPenColorFn = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type GdipSetPenWidthFn = unsafe extern "system" fn(*mut c_void, f32) -> i32;
type GdipFillEllipseFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, f32, f32, f32, f32) -> i32;
type GdipDrawEllipseFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, f32, f32, f32, f32) -> i32;
type GdipCreatePathFn = unsafe extern "system" fn(i32, *mut *mut c_void) -> i32;
type GdipResetPathFn = unsafe extern "system" fn(*mut c_void) -> i32;
type GdipAddPathArcFn =
    unsafe extern "system" fn(*mut c_void, f32, f32, f32, f32, f32, f32) -> i32;
type GdipClosePathFigureFn = unsafe extern "system" fn(*mut c_void) -> i32;
type GdipFillPathFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;
type GdipDrawPathFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

struct GdipAa {
    _token: usize,
    create_from_hdc: GdipCreateFromHdcFn,
    set_smoothing: GdipSetSmoothingModeFn,
    delete_graphics: GdipDeleteGraphicsFn,
    create_brush: GdipCreateSolidFillFn,
    set_brush_color: GdipSetSolidFillColorFn,
    create_pen: GdipCreatePen1Fn,
    set_pen_color: GdipSetPenColorFn,
    set_pen_width: GdipSetPenWidthFn,
    fill_ellipse: GdipFillEllipseFn,
    draw_ellipse: GdipDrawEllipseFn,
    create_path: GdipCreatePathFn,
    reset_path: GdipResetPathFn,
    add_arc: GdipAddPathArcFn,
    close_figure: GdipClosePathFigureFn,
    fill_path: GdipFillPathFn,
    draw_path: GdipDrawPathFn,
}

/// Reusable UI-thread GDI+ brush, pen, and path (zero per-shape GDI+ object allocations).
struct GdipScratch {
    brush: *mut c_void,
    pen: *mut c_void,
    path: *mut c_void,
}

thread_local! {
    static GDIP_SCRATCH: RefCell<GdipScratch> = const {
        RefCell::new(GdipScratch {
            brush: ptr::null_mut(),
            pen: ptr::null_mut(),
            path: ptr::null_mut(),
        })
    };
}

impl GdipScratch {
    unsafe fn ensure(&mut self, gp: &GdipAa) {
        // SAFETY: Lazily creates 1 reusable GDI+ SolidBrush, Pen, and GraphicsPath per UI thread.
        unsafe {
            if self.brush.is_null() {
                let _ = (gp.create_brush)(0xFF00_0000, &mut self.brush);
            }
            if self.pen.is_null() {
                let _ = (gp.create_pen)(0xFF00_0000, 1.0, 2 /* UnitPixel */, &mut self.pen);
            }
            if self.path.is_null() {
                let _ = (gp.create_path)(0, &mut self.path);
            }
        }
    }
}

static GDIP_AA: OnceLock<Option<GdipAa>> = OnceLock::new();

fn gdip_aa() -> Option<&'static GdipAa> {
    GDIP_AA
        .get_or_init(|| {
            let dll = to_wide_null("gdiplus.dll");
            // SAFETY: Loading built-in Windows `gdiplus.dll` once for process lifetime.
            let m = unsafe { LoadLibraryW(dll.as_ptr()) };
            if m.is_null() {
                return None;
            }
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    // SAFETY: Resolving documented GDI+ Flat API symbol from `gdiplus.dll`.
                    let p = unsafe { GetProcAddress(m, concat!($name, "\0").as_ptr()) }?;
                    // SAFETY: Function pointer matches official GDI+ Flat API ABI.
                    unsafe { mem::transmute::<_, $ty>(p) }
                }};
            }
            let startup = sym!("GdiplusStartup", GdiplusStartupFn);
            let input = GdiplusStartupInput {
                gdiplus_version: 1,
                debug_event_callback: ptr::null(),
                suppress_background_thread: 0,
                suppress_external_codecs: 0,
            };
            let mut token = 0usize;
            // SAFETY: Initializing GDI+ once.
            if unsafe { startup(&mut token, &input, ptr::null_mut()) } != 0 {
                return None;
            }
            Some(GdipAa {
                _token: token,
                create_from_hdc: sym!("GdipCreateFromHDC", GdipCreateFromHdcFn),
                set_smoothing: sym!("GdipSetSmoothingMode", GdipSetSmoothingModeFn),
                delete_graphics: sym!("GdipDeleteGraphics", GdipDeleteGraphicsFn),
                create_brush: sym!("GdipCreateSolidFill", GdipCreateSolidFillFn),
                set_brush_color: sym!("GdipSetSolidFillColor", GdipSetSolidFillColorFn),
                create_pen: sym!("GdipCreatePen1", GdipCreatePen1Fn),
                set_pen_color: sym!("GdipSetPenColor", GdipSetPenColorFn),
                set_pen_width: sym!("GdipSetPenWidth", GdipSetPenWidthFn),
                fill_ellipse: sym!("GdipFillEllipse", GdipFillEllipseFn),
                draw_ellipse: sym!("GdipDrawEllipse", GdipDrawEllipseFn),
                create_path: sym!("GdipCreatePath", GdipCreatePathFn),
                reset_path: sym!("GdipResetPath", GdipResetPathFn),
                add_arc: sym!("GdipAddPathArc", GdipAddPathArcFn),
                close_figure: sym!("GdipClosePathFigure", GdipClosePathFigureFn),
                fill_path: sym!("GdipFillPath", GdipFillPathFn),
                draw_path: sym!("GdipDrawPath", GdipDrawPathFn),
            })
        })
        .as_ref()
}

/// Converts Win32 `COLORREF` (`0x00BBGGRR`) to GDI+ `ARGB` (`0xAARRGGBB`).
#[inline]
const fn colorref_to_argb(c: COLORREF, alpha: u8) -> u32 {
    let r = c & 0xFF;
    let g = (c >> 8) & 0xFF;
    let b = (c >> 16) & 0xFF;
    ((alpha as u32) << 24) | (r << 16) | (g << 8) | b
}

/// Batched GDI+ anti-aliased canvas bound to an `HDC` once per pass (reuses thread-local
/// `SolidBrush`, `Pen`, and `GraphicsPath` so drawing 30+ shapes costs only 1 `GdipCreateFromHDC`).
struct GdipCanvas {
    gp: &'static GdipAa,
    g: *mut c_void,
    brush: *mut c_void,
    pen: *mut c_void,
    path: *mut c_void,
}

impl GdipCanvas {
    unsafe fn begin(hdc: HDC) -> Option<Self> {
        let gp = gdip_aa()?;
        let (brush, pen, path) = GDIP_SCRATCH.with(|cell| {
            let mut sc = cell.borrow_mut();
            // SAFETY: Ensures thread-local reusable GDI+ brush/pen/path exist.
            unsafe {
                sc.ensure(gp);
            }
            (sc.brush, sc.pen, sc.path)
        });
        if brush.is_null() || path.is_null() {
            return None;
        }
        let mut g: *mut c_void = ptr::null_mut();
        // SAFETY: Creating one GDI+ Graphics context for this vector pass; freed in `Drop`.
        unsafe {
            if (gp.create_from_hdc)(hdc, &mut g) != 0 || g.is_null() {
                return None;
            }
            (gp.set_smoothing)(g, 4); // SmoothingModeAntiAlias
        }
        Some(Self { gp, g, brush, pen, path })
    }

    #[inline]
    fn fill_circle(&self, cx: f32, cy: f32, r: f32, color: COLORREF) {
        // SAFETY: `self.g` and `self.brush` are valid for the lifetime of `self`.
        unsafe {
            (self.gp.set_brush_color)(self.brush, colorref_to_argb(color, 255));
            (self.gp.fill_ellipse)(self.g, self.brush, cx - r, cy - r, r * 2.0, r * 2.0);
        }
    }

    #[inline]
    fn stroke_circle(&self, cx: f32, cy: f32, r: f32, width: f32, color: COLORREF) {
        if self.pen.is_null() {
            return;
        }
        // SAFETY: `self.g` and `self.pen` are valid for the lifetime of `self`.
        unsafe {
            (self.gp.set_pen_color)(self.pen, colorref_to_argb(color, 255));
            (self.gp.set_pen_width)(self.pen, width);
            (self.gp.draw_ellipse)(self.g, self.pen, cx - r, cy - r, r * 2.0, r * 2.0);
        }
    }

    #[inline]
    fn pill(&self, x: f32, y: f32, w: f32, h: f32, fill: COLORREF, border: Option<COLORREF>) {
        let d = h.min(w).max(2.0);
        // SAFETY: `self.g`, `self.path`, `self.brush`, `self.pen` are valid for `self`.
        unsafe {
            (self.gp.reset_path)(self.path);
            if w <= d + 0.5 {
                (self.gp.add_arc)(self.path, x, y, d, d, 0.0, 360.0);
            } else {
                (self.gp.add_arc)(self.path, x, y, d, d, 90.0, 180.0);
                (self.gp.add_arc)(self.path, x + w - d, y, d, d, 270.0, 180.0);
            }
            (self.gp.close_figure)(self.path);
            (self.gp.set_brush_color)(self.brush, colorref_to_argb(fill, 255));
            (self.gp.fill_path)(self.g, self.brush, self.path);
            if let Some(bc) = border {
                if !self.pen.is_null() {
                    (self.gp.set_pen_color)(self.pen, colorref_to_argb(bc, 255));
                    (self.gp.set_pen_width)(self.pen, 1.0);
                    (self.gp.draw_path)(self.g, self.pen, self.path);
                }
            }
        }
    }

    #[inline]
    fn round_rect_f(
        &self,
        rx: f32,
        ry: f32,
        rw: f32,
        rh: f32,
        radius: f32,
        fill: COLORREF,
        border: Option<COLORREF>,
    ) {
        let x = rx + 0.5;
        let y = ry + 0.5;
        let w = (rw - 1.0).max(2.0);
        let h = (rh - 1.0).max(2.0);
        let d = (radius * 2.0).min(w).min(h);
        // SAFETY: `self.g`, `self.path`, `self.brush`, `self.pen` are valid for `self`.
        unsafe {
            (self.gp.reset_path)(self.path);
            (self.gp.add_arc)(self.path, x, y, d, d, 180.0, 90.0);
            (self.gp.add_arc)(self.path, x + w - d, y, d, d, 270.0, 90.0);
            (self.gp.add_arc)(self.path, x + w - d, y + h - d, d, d, 0.0, 90.0);
            (self.gp.add_arc)(self.path, x, y + h - d, d, d, 90.0, 90.0);
            (self.gp.close_figure)(self.path);
            (self.gp.set_brush_color)(self.brush, colorref_to_argb(fill, 255));
            (self.gp.fill_path)(self.g, self.brush, self.path);
            if let Some(bc) = border {
                if !self.pen.is_null() {
                    (self.gp.set_pen_color)(self.pen, colorref_to_argb(bc, 255));
                    (self.gp.set_pen_width)(self.pen, 1.0);
                    (self.gp.draw_path)(self.g, self.pen, self.path);
                }
            }
        }
    }

    #[inline]
    fn round_rect(&self, r: BoxRect, radius: f32, fill: COLORREF, border: Option<COLORREF>) {
        self.round_rect_f(r.x as f32, r.y as f32, r.w as f32, r.h as f32, radius, fill, border);
    }
}

impl Drop for GdipCanvas {
    fn drop(&mut self) {
        // SAFETY: Deleting the per-pass GDI+ Graphics context before subsequent GDI calls.
        unsafe {
            (self.gp.delete_graphics)(self.g);
        }
    }
}

/// Draws a smooth anti-aliased circle using GDI+ (`SmoothingModeAntiAlias`) and cached brush.
unsafe fn aa_fill_circle(hdc: HDC, cx: f32, cy: f32, r: f32, color: COLORREF) {
    // SAFETY: Caller passes valid `hdc`.
    if let Some(cv) = unsafe { GdipCanvas::begin(hdc) } {
        cv.fill_circle(cx, cy, r, color);
    }
}

/// Draws a smooth anti-aliased circle outline using GDI+ and cached pen.
unsafe fn aa_stroke_circle(hdc: HDC, cx: f32, cy: f32, r: f32, width: f32, color: COLORREF) {
    // SAFETY: Caller passes valid `hdc`.
    if let Some(cv) = unsafe { GdipCanvas::begin(hdc) } {
        cv.stroke_circle(cx, cy, r, width, color);
    }
}

/// Draws a smooth anti-aliased horizontal capsule (pill) in a single `GraphicsPath` (0 allocations).
unsafe fn aa_pill(hdc: HDC, x: f32, y: f32, w: f32, h: f32, fill: COLORREF, border: Option<COLORREF>) {
    // SAFETY: Caller passes valid `hdc`.
    if let Some(cv) = unsafe { GdipCanvas::begin(hdc) } {
        cv.pill(x, y, w, h, fill, border);
    }
}

/// Draws a silky anti-aliased rounded rectangle using cached GDI+ `GraphicsPath`, brush, and pen.
unsafe fn aa_round_rect(
    hdc: HDC,
    r: BoxRect,
    radius: f32,
    fill: COLORREF,
    border: Option<COLORREF>,
) {
    // SAFETY: Caller passes valid `hdc`.
    if let Some(cv) = unsafe { GdipCanvas::begin(hdc) } {
        cv.round_rect(r, radius, fill, border);
    }
}

/// Returns dark text (`#101012`) on bright accents or white text on dark accents for WCAG AA contrast.
const fn contrast_on_color(c: COLORREF) -> COLORREF {
    let r = (c & 0xFF) as u32;
    let g = ((c >> 8) & 0xFF) as u32;
    let b = ((c >> 16) & 0xFF) as u32;
    let luma = r * 299 + g * 587 + b * 114;
    if luma >= 150_000 { rgb(16, 16, 18) } else { rgb(255, 255, 255) }
}

// ── Options Dialog State ──────────────────────────────────────────────────────────────────────────
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OptHover {
    None,
    Nav(usize),
    GenToggle(usize),
    OneClickCfgBtn,
    SoundTestBtn,
    ExportBtn,
    ImportBtn,
    ClearHistoryBtn,
    UiToggle(usize),
    Slider(u8),
    Accent(usize),
    AccentCustom,
    ThemeMode(u8),
    Lang(u8),
    ResetSizeBtn,
    BookmarkAdd,
    BookmarkDel(usize),
    HotkeyBox,
    HotkeyReset,
    ExcludesBrowseBtn,
    SvcPrimary,
    SvcUninstall,
    SvcRefresh,
    AutoUpdateToggle,
    UpdateActionBtn,
    Reset,
    Close,
    Scrollbar,
}

struct OptionsDialogState<'a> {
    settings: AppSettings,
    on_apply: &'a mut dyn FnMut(&AppSettings, bool, bool),
    suppress_edit_live: bool,
    data_notice: Option<&'static str>,
    done: bool,
    should_quit: bool,
    available_update: Option<UpdateInfo>,
    update_busy: bool,
    update_status: String,
    pending_upd_check: Arc<Mutex<Option<UpdateCheckResult>>>,
    pending_upd_apply: Arc<Mutex<Option<Result<(), String>>>>,
    auto_upd_anim: f32,
    active_tab: usize, // 0 = Chung, 1 = Giao diện, 2 = Định dạng, 3 = Dịch vụ, 4 = Thông tin
    scroll_y: i32,
    scroll_target_y: f32,
    scroll_anim_y: f32,
    scroll_anim_active: bool,
    last_scroll_tick: Option<Instant>,
    nav_anim_y: f32,
    tab_slide_y: f32,
    gen_toggle_anim: [f32; 7],
    ui_toggle_anim: [f32; 8],
    slider_anim: [f32; 4],
    theme_mode_anim_x: f32,
    lang_anim_x: f32,
    view_h: i32,
    content_heights: [i32; 5],
    hover: OptHover,
    dragging_slider: Option<u8>, // 0 = width, 1 = icon, 2 = font, 3 = opacity
    dragging_scrollbar: bool,
    client_w: i32,
    recording_hotkey: bool,
    hotkey_hint: Option<&'static str>,
    svc_status: ServiceStatusKind,
    hinstance: HINSTANCE,
    dpi: u32,
    sidebar_w: i32,
    footer_h: i32,
    content_x: i32,
    content_w: i32,
    nav_rects: [BoxRect; 5],
    lang_rects: [BoxRect; 2],
    gen_toggle_rects: [BoxRect; 7],
    btn_one_click_cfg: BoxRect,
    btn_sound_test: BoxRect,
    btn_export: BoxRect,
    btn_import: BoxRect,
    btn_clear_history: BoxRect,
    ui_toggle_rects: [BoxRect; 8],
    sliders: [BoxRect; 4],
    accent_rects: [BoxRect; 5],
    accent_custom_btn: BoxRect,
    theme_mode_rects: [BoxRect; 3],
    btn_reset_size: BoxRect,
    btn_bm_add: BoxRect,
    bm_del_rects: [BoxRect; 3],
    hotkey_box: BoxRect,
    hotkey_reset_btn: BoxRect,
    btn_excludes_browse: BoxRect,
    svc_primary_btn: BoxRect,
    svc_uninstall_btn: BoxRect,
    svc_refresh_btn: BoxRect,
    auto_upd_row: BoxRect,
    btn_update_action: BoxRect,
    btn_reset: BoxRect,
    btn_close: BoxRect,
    edit_excludes: HWND,
    edit_excludes_base: BoxRect,
    ext_edits: [HWND; 6],
    ext_edit_bases: [BoxRect; 6],
    last_edit_state: [Option<(bool, i32)>; 7],
    theme: &'a ThemeResources,
    colors: DlgColors,
    // Cached offscreen double-buffer & static GDI resources (0 per-frame allocations on hover/drag).
    back_dc: HDC,
    back_bmp: *mut c_void,
    back_old_bmp: *mut c_void,
    back_w: i32,
    back_h: i32,
    brush_bg: *mut c_void,
    brush_sidebar: *mut c_void,
    brush_input: *mut c_void,
    pen_divider: *mut c_void,
}

impl Drop for OptionsDialogState<'_> {
    fn drop(&mut self) {
        self.release_back_buffer();
        self.release_theme_gdi();
    }
}

impl OptionsDialogState<'_> {
    fn release_theme_gdi(&mut self) {
        // SAFETY: Deleting dialog GDI brushes/pen owned by `self`.
        unsafe {
            if !self.brush_bg.is_null() {
                DeleteObject(self.brush_bg);
                self.brush_bg = ptr::null_mut();
            }
            if !self.brush_sidebar.is_null() {
                DeleteObject(self.brush_sidebar);
                self.brush_sidebar = ptr::null_mut();
            }
            if !self.brush_input.is_null() {
                DeleteObject(self.brush_input);
                self.brush_input = ptr::null_mut();
            }
            if !self.pen_divider.is_null() {
                DeleteObject(self.pen_divider);
                self.pen_divider = ptr::null_mut();
            }
        }
    }

    fn rebuild_dialog_theme(&mut self, hwnd: HWND) {
        let want_light = resolve_is_light(self.settings.theme_mode);
        if want_light == self.colors.is_light && !self.brush_bg.is_null() {
            return;
        }
        self.colors = DlgColors::for_mode(want_light);
        self.release_theme_gdi();
        // SAFETY: Recreating static dialog GDI brushes/pen for the newly selected Light/Dark mode.
        unsafe {
            self.brush_bg = CreateSolidBrush(self.colors.bg_canvas);
            self.brush_sidebar = CreateSolidBrush(self.colors.bg_sidebar);
            self.brush_input = CreateSolidBrush(self.colors.bg_input);
            self.pen_divider = CreatePen(PS_SOLID as i32, 1, self.colors.border_divider);
        }
        apply_dwm_dialog_chrome(hwnd, want_light);
    }

    fn max_scroll(&self) -> i32 {
        (self.content_heights[self.active_tab.min(4)] - self.view_h).max(0)
    }

    fn scroll_to_track_y(&mut self, y: i32) {
        let max_sc = self.max_scroll();
        if max_sc <= 0 {
            return;
        }
        let track_pad = scale_px(10, self.dpi) as f32;
        let track_h = (self.view_h as f32 - track_pad * 2.0).max(20.0);
        let total_h = self.content_heights[self.active_tab.min(4)].max(self.view_h) as f32;
        let thumb_h = ((self.view_h as f32 / total_h) * track_h).clamp(scale_px(28, self.dpi) as f32, track_h);
        let travel = (track_h - thumb_h).max(1.0);
        let ratio = ((y as f32 - track_pad - thumb_h * 0.5) / travel).clamp(0.0, 1.0);
        let next = ratio * max_sc as f32;
        self.scroll_target_y = next;
        self.scroll_anim_y = next;
        let next_i = next.round() as i32;
        if next_i != self.scroll_y {
            self.scroll_y = next_i;
            self.sync_tab_visibility();
        }
    }

    fn apply_live(&mut self, hwnd: HWND, clear_history: bool, save_disk: bool) {
        self.rebuild_dialog_theme(hwnd);
        (self.on_apply)(&self.settings, clear_history, save_disk);
    }

    fn start_dlg_anim(&mut self, _hwnd: HWND) {
        if !self.scroll_anim_active {
            self.scroll_anim_active = true;
            self.last_scroll_tick = Some(Instant::now());
        }
    }

    fn slider_targets(&self) -> [f32; 4] {
        let opacity_pct = ((self.settings.window_opacity as f64 / 255.0) * 100.0).round() as i32;
        [
            ((self.settings.search_width - WIDTH_MIN) as f32 / (WIDTH_MAX - WIDTH_MIN) as f32).clamp(0.0, 1.0),
            ((self.settings.icon_size - ICON_MIN) as f32 / (ICON_MAX - ICON_MIN) as f32).clamp(0.0, 1.0),
            ((self.settings.font_delta - FONT_MIN) as f32 / (FONT_MAX - FONT_MIN) as f32).clamp(0.0, 1.0),
            ((opacity_pct - OPACITY_MIN) as f32 / (OPACITY_MAX - OPACITY_MIN) as f32).clamp(0.0, 1.0),
        ]
    }

    fn gen_toggle_targets(&self) -> [f32; 7] {
        [
            if self.settings.run_in_background { 1.0 } else { 0.0 },
            if self.settings.show_tray_icon { 1.0 } else { 0.0 },
            if self.settings.start_with_windows { 1.0 } else { 0.0 },
            if self.settings.explorer_context_menu { 1.0 } else { 0.0 },
            if self.settings.always_on_top { 1.0 } else { 0.0 },
            if self.settings.single_click_open { 1.0 } else { 0.0 },
            if self.settings.sound_on_open { 1.0 } else { 0.0 },
        ]
    }

    fn ui_toggle_targets(&self) -> [f32; 8] {
        [
            if self.settings.acrylic_backdrop { 1.0 } else { 0.0 },
            if self.settings.show_search_border { 1.0 } else { 0.0 },
            if self.settings.show_filters { 1.0 } else { 0.0 },
            if self.settings.show_status_bar { 1.0 } else { 0.0 },
            if self.settings.show_settings_btn { 1.0 } else { 0.0 },
            if self.settings.show_pinned_on_open { 1.0 } else { 0.0 },
            if self.settings.show_recent_items { 1.0 } else { 0.0 },
            if self.settings.show_preview { 1.0 } else { 0.0 },
        ]
    }

    fn tick_dlg_anim(&mut self, hwnd: HWND) {
        let now = Instant::now();
        let dt = self
            .last_scroll_tick
            .map(|p| now.duration_since(p).as_secs_f32().clamp(0.001, 0.05))
            .unwrap_or(0.016);
        self.last_scroll_tick = Some(now);
        let smooth_k = |speed: f32| 1.0 - (-speed * dt).exp();

        let mut running = false;
        let mut need_repaint = false;
        let mut edits_moved = false;

        // 1. Silky VSync-locked smooth wheel scrolling (notched wheels & Precision Touchpads)
        let target_sc = self.scroll_target_y;
        if (target_sc - self.scroll_anim_y).abs() > 0.01 {
            if (target_sc - self.scroll_anim_y).abs() > 0.12 {
                self.scroll_anim_y += (target_sc - self.scroll_anim_y) * smooth_k(12.5);
                running = true;
            } else {
                self.scroll_anim_y = target_sc;
            }
            need_repaint = true;
            let next_y = self.scroll_anim_y.round() as i32;
            if next_y != self.scroll_y {
                self.scroll_y = next_y;
                edits_moved = true;
            }
        }

        // 2. Sliding left sidebar active indicator
        let target_nav = self.nav_rects[self.active_tab.min(4)].y as f32;
        if (target_nav - self.nav_anim_y).abs() > 0.01 {
            if (target_nav - self.nav_anim_y).abs() > 0.1 {
                self.nav_anim_y += (target_nav - self.nav_anim_y) * smooth_k(18.0);
                running = true;
            } else {
                self.nav_anim_y = target_nav;
            }
            need_repaint = true;
        }

        // 3. Silky tab content entrance micro-slide (16px -> 0px)
        if self.tab_slide_y.abs() > 0.01 {
            if self.tab_slide_y.abs() > 0.1 {
                self.tab_slide_y *= (-16.0 * dt).exp();
                running = true;
            } else {
                self.tab_slide_y = 0.0;
            }
            edits_moved = true;
            need_repaint = true;
        }

        // 4. Smooth toggle knob glide + color blend (Gen + UI toggles)
        let k_tog = smooth_k(16.0);
        let gen_t = self.gen_toggle_targets();
        for i in 0..7 {
            let diff = gen_t[i] - self.gen_toggle_anim[i];
            if diff.abs() > 0.002 {
                self.gen_toggle_anim[i] += diff * k_tog;
                running = true;
                need_repaint = true;
            } else if diff.abs() > 0.0 {
                self.gen_toggle_anim[i] = gen_t[i];
                need_repaint = true;
            }
        }
        let ui_t = self.ui_toggle_targets();
        for i in 0..8 {
            let diff = ui_t[i] - self.ui_toggle_anim[i];
            if diff.abs() > 0.002 {
                self.ui_toggle_anim[i] += diff * k_tog;
                running = true;
                need_repaint = true;
            } else if diff.abs() > 0.0 {
                self.ui_toggle_anim[i] = ui_t[i];
                need_repaint = true;
            }
        }
        let upd_t = if self.settings.auto_check_updates { 1.0 } else { 0.0 };
        let upd_diff = upd_t - self.auto_upd_anim;
        if upd_diff.abs() > 0.002 {
            self.auto_upd_anim += upd_diff * k_tog;
            running = true;
            need_repaint = true;
        } else if upd_diff.abs() > 0.0 {
            self.auto_upd_anim = upd_t;
            need_repaint = true;
        }

        // 5. Smooth slider thumb glide (on track click / Reset / Import; instant while dragging)
        let k_sl = smooth_k(22.0);
        let sl_t = self.slider_targets();
        for i in 0..4 {
            let diff = sl_t[i] - self.slider_anim[i];
            if self.dragging_slider == Some(i as u8) {
                self.slider_anim[i] = sl_t[i];
            } else if diff.abs() > 0.002 {
                self.slider_anim[i] += diff * k_sl;
                running = true;
                need_repaint = true;
            } else if diff.abs() > 0.0 {
                self.slider_anim[i] = sl_t[i];
                need_repaint = true;
            }
        }

        // 6. Sliding Theme Mode active pill (Tối / Sáng / Tự động)
        let target_tm_x = self.theme_mode_rects[(self.settings.theme_mode as usize).min(2)].x as f32;
        if (target_tm_x - self.theme_mode_anim_x).abs() > 0.01 {
            if (target_tm_x - self.theme_mode_anim_x).abs() > 0.1 {
                self.theme_mode_anim_x += (target_tm_x - self.theme_mode_anim_x) * smooth_k(18.0);
                running = true;
            } else {
                self.theme_mode_anim_x = target_tm_x;
            }
            need_repaint = true;
        }

        // 7. Sliding Language active pill (Tiếng Việt / English)
        let target_lg_x = self.lang_rects[(self.settings.language as usize).min(1)].x as f32;
        if (target_lg_x - self.lang_anim_x).abs() > 0.01 {
            if (target_lg_x - self.lang_anim_x).abs() > 0.1 {
                self.lang_anim_x += (target_lg_x - self.lang_anim_x) * smooth_k(18.0);
                running = true;
            } else {
                self.lang_anim_x = target_lg_x;
            }
            need_repaint = true;
        }

        if edits_moved {
            self.sync_tab_visibility();
        }
        if need_repaint {
            // SAFETY: Repainting and immediately committing frame on valid modal dialog.
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
                UpdateWindow(hwnd);
            }
        }
        if !running {
            self.scroll_anim_active = false;
            self.last_scroll_tick = None;
        }
    }

    fn sync_edits_into_settings(&mut self) {
        self.settings.excludes = read_edit_text(self.edit_excludes);
        self.settings.ext_document = read_edit_text(self.ext_edits[0]);
        self.settings.ext_picture = read_edit_text(self.ext_edits[1]);
        self.settings.ext_video = read_edit_text(self.ext_edits[2]);
        self.settings.ext_audio = read_edit_text(self.ext_edits[3]);
        self.settings.ext_compressed = read_edit_text(self.ext_edits[4]);
        self.settings.ext_executable = read_edit_text(self.ext_edits[5]);
    }
    fn release_back_buffer(&mut self) {
        if !self.back_dc.is_null() {
            // SAFETY: Restoring original bitmap before deleting cached memory DC and bitmap.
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

    fn ensure_back_buffer(&mut self, screen_hdc: HDC, cw: i32, ch: i32) -> HDC {
        if !self.back_dc.is_null() && self.back_w >= cw && self.back_h >= ch {
            return self.back_dc;
        }
        self.release_back_buffer();
        // SAFETY: Creating cached double-buffer DC/bitmap released in `Drop`.
        unsafe {
            let mem_dc = CreateCompatibleDC(screen_hdc);
            if mem_dc.is_null() {
                return ptr::null_mut();
            }
            let bmp = CreateCompatibleBitmap(screen_hdc, cw, ch);
            if bmp.is_null() {
                DeleteDC(mem_dc);
                return ptr::null_mut();
            }
            let old_bmp = SelectObject(mem_dc, bmp);
            self.back_dc = mem_dc;
            self.back_bmp = bmp;
            self.back_old_bmp = old_bmp;
            self.back_w = cw;
            self.back_h = ch;
            mem_dc
        }
    }

    fn sync_tab_visibility(&mut self) {
        let slide_off = self.tab_slide_y.round() as i32;
        let items: [(usize, HWND, usize, BoxRect); 7] = [
            (0, self.edit_excludes, 0, self.edit_excludes_base),
            (1, self.ext_edits[0], 2, self.ext_edit_bases[0]),
            (2, self.ext_edits[1], 2, self.ext_edit_bases[1]),
            (3, self.ext_edits[2], 2, self.ext_edit_bases[2]),
            (4, self.ext_edits[3], 2, self.ext_edit_bases[3]),
            (5, self.ext_edits[4], 2, self.ext_edit_bases[4]),
            (6, self.ext_edits[5], 2, self.ext_edit_bases[5]),
        ];
        for (slot, ed, tab, base) in items {
            let vy = base.y - self.scroll_y + slide_off;
            let visible = self.active_tab == tab && vy >= 0 && vy + base.h <= self.view_h;
            let next_state = Some((visible, if visible { vy } else { i32::MIN }));
            if self.last_edit_state[slot] == next_state {
                continue;
            }
            let was_visible = self.last_edit_state[slot].is_some_and(|(v, _)| v);
            self.last_edit_state[slot] = next_state;
            // SAFETY: Repositioning/toggling valid child edit control only when bounds or visibility changed.
            unsafe {
                if visible {
                    MoveWindow(ed, base.x, vy, base.w, base.h, 1);
                    if !was_visible {
                        ShowWindow(ed, SW_SHOW);
                    }
                } else {
                    ShowWindow(ed, SW_HIDE);
                }
            }
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> OptHover {
        if pt_in(x, y, self.btn_reset) {
            return OptHover::Reset;
        }
        if pt_in(x, y, self.btn_close) {
            return OptHover::Close;
        }
        if y >= self.view_h {
            return OptHover::None;
        }
        if self.max_scroll() > 0 && x >= self.client_w - scale_px(16, self.dpi) {
            return OptHover::Scrollbar;
        }
        for (i, &r) in self.nav_rects.iter().enumerate() {
            if pt_in(x, y, r) {
                return OptHover::Nav(i);
            }
        }
        if x < self.sidebar_w {
            return OptHover::None;
        }
        let cy = y + self.scroll_y;
        match self.active_tab {
            0 => {
                for (i, &r) in self.lang_rects.iter().enumerate() {
                    if pt_in(x, cy, r) {
                        return OptHover::Lang(i as u8);
                    }
                }
                if pt_in(x, cy, self.btn_one_click_cfg) {
                    return OptHover::OneClickCfgBtn;
                }
                if pt_in(x, cy, self.btn_sound_test) {
                    return OptHover::SoundTestBtn;
                }
                for (i, &r) in self.gen_toggle_rects.iter().enumerate() {
                    if pt_in(x, cy, r) {
                        return OptHover::GenToggle(i);
                    }
                }
                if pt_in(x, cy, self.hotkey_box) {
                    return OptHover::HotkeyBox;
                }
                if pt_in(x, cy, self.hotkey_reset_btn) {
                    return OptHover::HotkeyReset;
                }
                if pt_in(x, cy, self.btn_excludes_browse) {
                    return OptHover::ExcludesBrowseBtn;
                }
            }
            1 => {
                if pt_in(x, cy, self.btn_reset_size) {
                    return OptHover::ResetSizeBtn;
                }
                for (i, &r) in self.sliders.iter().enumerate() {
                    if pt_in(x, cy, r) {
                        return OptHover::Slider(i as u8);
                    }
                }
                for (i, &r) in self.accent_rects.iter().enumerate() {
                    if pt_in(x, cy, r) {
                        return OptHover::Accent(i);
                    }
                }
                if pt_in(x, cy, self.accent_custom_btn) {
                    return OptHover::AccentCustom;
                }
                for (i, &r) in self.theme_mode_rects.iter().enumerate() {
                    if pt_in(x, cy, r) {
                        return OptHover::ThemeMode(i as u8);
                    }
                }
                for (i, &r) in self.ui_toggle_rects.iter().enumerate() {
                    if pt_in(x, cy, r) {
                        return OptHover::UiToggle(i);
                    }
                }
            }
            2 => {
                if pt_in(x, cy, self.btn_bm_add) {
                    return OptHover::BookmarkAdd;
                }
                for (i, &r) in self.bm_del_rects.iter().enumerate() {
                    if i < self.settings.bookmarks.len() && pt_in(x, cy, r) {
                        return OptHover::BookmarkDel(i);
                    }
                }
            }
            3 => {
                if pt_in(x, cy, self.svc_primary_btn) {
                    return OptHover::SvcPrimary;
                }
                if self.svc_status != ServiceStatusKind::NotInstalled
                    && pt_in(x, cy, self.svc_uninstall_btn)
                {
                    return OptHover::SvcUninstall;
                }
                if pt_in(x, cy, self.svc_refresh_btn) {
                    return OptHover::SvcRefresh;
                }
                if pt_in(x, cy, self.btn_export) {
                    return OptHover::ExportBtn;
                }
                if pt_in(x, cy, self.btn_import) {
                    return OptHover::ImportBtn;
                }
                if pt_in(x, cy, self.btn_clear_history) {
                    return OptHover::ClearHistoryBtn;
                }
            }
            4 => {
                if pt_in(x, cy, self.auto_upd_row) {
                    return OptHover::AutoUpdateToggle;
                }
                if pt_in(x, cy, self.btn_update_action) {
                    return OptHover::UpdateActionBtn;
                }
            }
            _ => {}
        }
        OptHover::None
    }

    fn toggle_gen(&mut self, idx: usize) {
        match idx {
            0 => self.settings.run_in_background = !self.settings.run_in_background,
            1 => self.settings.show_tray_icon = !self.settings.show_tray_icon,
            2 => self.settings.start_with_windows = !self.settings.start_with_windows,
            3 => self.settings.explorer_context_menu = !self.settings.explorer_context_menu,
            4 => self.settings.always_on_top = !self.settings.always_on_top,
            5 => self.settings.single_click_open = !self.settings.single_click_open,
            6 => self.settings.sound_on_open = !self.settings.sound_on_open,
            _ => {}
        }
    }

    fn toggle_ui(&mut self, idx: usize) {
        match idx {
            0 => self.settings.acrylic_backdrop = !self.settings.acrylic_backdrop,
            1 => self.settings.show_search_border = !self.settings.show_search_border,
            2 => self.settings.show_filters = !self.settings.show_filters,
            3 => self.settings.show_status_bar = !self.settings.show_status_bar,
            4 => self.settings.show_settings_btn = !self.settings.show_settings_btn,
            5 => self.settings.show_pinned_on_open = !self.settings.show_pinned_on_open,
            6 => self.settings.show_recent_items = !self.settings.show_recent_items,
            7 => self.settings.show_preview = !self.settings.show_preview,
            _ => {}
        }
    }

    fn update_slider_from_x(&mut self, which: u8, x: i32) -> bool {
        let rc = self.sliders[which as usize];
        let (min_v, max_v) = match which {
            0 => (WIDTH_MIN, WIDTH_MAX),
            1 => (ICON_MIN, ICON_MAX),
            2 => (FONT_MIN, FONT_MAX),
            _ => (OPACITY_MIN, OPACITY_MAX),
        };
        let pad = scale_px(8, self.dpi);
        let track_l = rc.x + pad;
        let track_w = (rc.w - pad * 2).max(1);
        let ratio = ((x - track_l) as f64 / track_w as f64).clamp(0.0, 1.0);
        let raw = min_v + (ratio * (max_v - min_v) as f64).round() as i32;
        match which {
            0 => {
                let next = (((raw + 5) / 10) * 10).clamp(WIDTH_MIN, WIDTH_MAX);
                let changed = next != self.settings.search_width;
                self.settings.search_width = next;
                changed
            }
            1 => {
                let next = raw.clamp(ICON_MIN, ICON_MAX);
                let changed = next != self.settings.icon_size;
                self.settings.icon_size = next;
                changed
            }
            2 => {
                let next = raw.clamp(FONT_MIN, FONT_MAX);
                let changed = next != self.settings.font_delta;
                self.settings.font_delta = next;
                changed
            }
            _ => {
                let pct = raw.clamp(OPACITY_MIN, OPACITY_MAX);
                let next = ((pct as f64 / 100.0) * 255.0).round() as u8;
                let changed = next != self.settings.window_opacity;
                self.settings.window_opacity = next;
                changed
            }
        }
    }

    fn reset_defaults(&mut self) {
        let def = AppSettings::default();
        self.settings.run_in_background = def.run_in_background;
        self.settings.show_tray_icon = def.show_tray_icon;
        self.settings.single_click_tray = def.single_click_tray;
        self.settings.single_click_open = def.single_click_open;
        self.settings.single_click_mask = def.single_click_mask;
        self.settings.start_with_windows = def.start_with_windows;
        self.settings.explorer_context_menu = def.explorer_context_menu;
        self.settings.always_on_top = def.always_on_top;
        self.settings.sound_on_open = def.sound_on_open;
        self.settings.auto_check_updates = def.auto_check_updates;
        self.settings.acrylic_backdrop = def.acrylic_backdrop;
        self.settings.show_search_border = def.show_search_border;
        self.settings.show_filters = def.show_filters;
        self.settings.show_status_bar = def.show_status_bar;
        self.settings.show_settings_btn = def.show_settings_btn;
        self.settings.show_pinned_on_open = def.show_pinned_on_open;
        self.settings.show_recent_items = def.show_recent_items;
        self.settings.show_preview = def.show_preview;
        self.settings.icon_size = def.icon_size;
        self.settings.search_width = def.search_width;
        self.settings.preview_width = def.preview_width;
        self.settings.max_visible_rows = def.max_visible_rows;
        self.settings.font_delta = def.font_delta;
        self.settings.window_opacity = def.window_opacity;
        self.settings.theme_mode = def.theme_mode;
        self.settings.language = def.language;
        set_lang(Lang::from_u8(self.settings.language));
        self.settings.accent_preset = def.accent_preset;
        self.settings.custom_accent = def.custom_accent;
        self.settings.hotkey_mods = def.hotkey_mods;
        self.settings.hotkey_vk = def.hotkey_vk;
        self.settings.excludes = def.excludes;
        self.settings.ext_document = def.ext_document.clone();
        self.settings.ext_picture = def.ext_picture.clone();
        self.settings.ext_video = def.ext_video.clone();
        self.settings.ext_audio = def.ext_audio.clone();
        self.settings.ext_compressed = def.ext_compressed.clone();
        self.settings.ext_executable = def.ext_executable.clone();
        self.recording_hotkey = false;
        self.hotkey_hint = None;

        self.suppress_edit_live = true;
        let empty = [0u16];
        // SAFETY: Clearing excludes edit box.
        unsafe {
            SetWindowTextW(self.edit_excludes, empty.as_ptr());
        }
        let def_exts = [
            &def.ext_document,
            &def.ext_picture,
            &def.ext_video,
            &def.ext_audio,
            &def.ext_compressed,
            &def.ext_executable,
        ];
        for (edit, val) in self.ext_edits.iter().zip(def_exts) {
            let w = to_wide_null(val);
            // SAFETY: Restoring default extension list text.
            unsafe {
                SetWindowTextW(*edit, w.as_ptr());
            }
        }
        self.suppress_edit_live = false;
    }
}

fn pt_in(x: i32, y: i32, r: BoxRect) -> bool {
    x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
}

/// Opens the redesigned Windows 11 Settings-style **Cài đặt RSearch** modal dialog (`Ctrl+P`).
pub fn show_options_dialog(
    owner: HWND,
    hinstance: HINSTANCE,
    dpi: u32,
    theme: &ThemeResources,
    current: &mut AppSettings,
    available_update: &mut Option<UpdateInfo>,
    on_apply: &mut dyn FnMut(&AppSettings, bool, bool),
) -> bool {
    let class_name = to_wide_null("RSearchFluentOptionsDialog");
    // SAFETY: `WNDCLASSEXW` is a POD C struct; registering is idempotent.
    let mut wc: WNDCLASSEXW = unsafe { mem::zeroed() };
    wc.cbSize = mem::size_of::<WNDCLASSEXW>() as u32;
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = Some(options_wnd_proc);
    wc.hInstance = hinstance;
    // SAFETY: Loading shared app logo resource 101 for dialog titlebar & Alt+Tab (no handle leak).
    wc.hIcon = unsafe {
        LoadImageW(hinstance, 101 as *const u16, IMAGE_ICON, 32, 32, LR_DEFAULTCOLOR | LR_SHARED)
    };
    // SAFETY: Loading crisp 16×16 shared app logo for dialog caption.
    wc.hIconSm = unsafe {
        LoadImageW(hinstance, 101 as *const u16, IMAGE_ICON, 16, 16, LR_DEFAULTCOLOR | LR_SHARED)
    };
    // SAFETY: Standard arrow cursor.
    wc.hCursor = unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) };
    wc.hbrBackground = theme.brush_header;
    wc.lpszClassName = class_name.as_ptr();
    // SAFETY: Registering dialog window class.
    unsafe {
        RegisterClassExW(&wc);
    }

    let dlg_w = scale_px(710, dpi);
    let dlg_h = scale_px(530, dpi);
    let (x, y) = center_on_monitor(owner, dlg_w, dlg_h);

    let title = to_wide_null(tr("Cài đặt RSearch", "RSearch Settings"));
    // SAFETY: Creating Windows 11 Settings-style modal options window.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE | WS_CLIPCHILDREN,
            x,
            y,
            dlg_w,
            dlg_h,
            owner,
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return false;
    }

    let init_light = resolve_is_light(current.theme_mode);
    apply_dwm_dialog_chrome(hwnd, init_light);

    // SAFETY: `RECT` is a POD C struct.
    let mut client: RECT = unsafe { mem::zeroed() };
    // SAFETY: Querying client rect of valid `hwnd`.
    unsafe {
        GetClientRect(hwnd, &mut client);
    }
    let cw = client.right - client.left;
    let ch = client.bottom - client.top;

    let sidebar_w = scale_px(160, dpi);
    let footer_h = scale_px(44, dpi);
    let pad_x = scale_px(22, dpi);
    let content_x = sidebar_w + pad_x;
    let content_w = (cw - content_x - pad_x).max(360);
    let card_pad = scale_px(18, dpi);

    // MKey-style vertical left sidebar navigation (5 clean monochrome items)
    let nav_x = scale_px(12, dpi);
    let nav_w = sidebar_w - nav_x * 2;
    let nav_h = scale_px(38, dpi);
    let nav_gap = scale_px(6, dpi);
    let mut nav_rects = [BoxRect::new(0, 0, 0, 0); 5];
    for i in 0..5 {
        nav_rects[i] = BoxRect::new(nav_x, scale_px(18, dpi) + (i as i32) * (nav_h + nav_gap), nav_w, nav_h);
    }

    // Footer buttons (slim 28px height inside 44px bar): Reset on left, Close on right
    let btn_h = scale_px(28, dpi);
    let btn_y = ch - footer_h + (footer_h - btn_h) / 2;
    let btn_reset = BoxRect::new(scale_px(18, dpi), btn_y, scale_px(88, dpi), btn_h);
    let btn_close = BoxRect::new(cw - pad_x - scale_px(84, dpi), btn_y, scale_px(84, dpi), btn_h);
    let view_h = (ch - footer_h).max(120);
    let content_heights = [
        scale_px(580, dpi), // Tab 0: Chung / General (+46px Language row)
        scale_px(712, dpi), // Tab 1: Giao diện
        scale_px(628, dpi), // Tab 2: Định dạng + Bookmarks
        scale_px(330, dpi), // Tab 3: Dịch vụ + Dữ liệu & Sao lưu
        scale_px(638, dpi), // Tab 4: Thông tin + Cập nhật + Mẹo sử dụng
    ];

    let edit_cls = to_wide_null("EDIT");

    // Tab 0 (Chung): Card 1 (y = 44..440) — Language segmented pill (46px) + 7 two-line toggle rows (50px each)
    let lg_w = scale_px(96, dpi);
    let lg_h = scale_px(26, dpi);
    let lg_gap = scale_px(8, dpi);
    let lg_start_x = content_x + content_w - card_pad - (lg_w * 2 + lg_gap);
    let lang_rects = [
        BoxRect::new(lg_start_x, scale_px(54, dpi), lg_w, lg_h),
        BoxRect::new(lg_start_x + lg_w + lg_gap, scale_px(54, dpi), lg_w, lg_h),
    ];

    let row_h = scale_px(50, dpi);
    let mut gen_toggle_rects = [BoxRect::new(0, 0, 0, 0); 7];
    for i in 0..7 {
        gen_toggle_rects[i] = BoxRect::new(content_x, scale_px(90, dpi) + (i as i32) * row_h, content_w, row_h);
    }
    let cfg_w = scale_px(76, dpi);
    let test_w = scale_px(54, dpi);
    let test_h = scale_px(26, dpi);
    let btn_one_click_cfg = BoxRect::new(
        content_x + content_w - card_pad - scale_px(42, dpi) - scale_px(12, dpi) - cfg_w,
        gen_toggle_rects[5].y + (row_h - test_h) / 2,
        cfg_w,
        test_h,
    );
    let btn_sound_test = BoxRect::new(
        content_x + content_w - card_pad - scale_px(42, dpi) - scale_px(12, dpi) - test_w,
        gen_toggle_rects[6].y + (row_h - test_h) / 2,
        test_w,
        test_h,
    );

    // Tab 0 (Chung): Card 2 (y = 456..564) — Hotkey recorder + Excludes input
    let hk_reset_w = scale_px(74, dpi);
    let hk_gap = scale_px(10, dpi);
    let hk_box_w = scale_px(164, dpi);
    let hk_h = scale_px(30, dpi);
    let hk_y = scale_px(468, dpi);
    let hotkey_reset_btn = BoxRect::new(content_x + content_w - card_pad - hk_reset_w, hk_y, hk_reset_w, hk_h);
    let hotkey_box = BoxRect::new(hotkey_reset_btn.x - hk_gap - hk_box_w, hk_y, hk_box_w, hk_h);

    let excl_val = to_wide_null(&current.excludes);
    let excl_lbl_w = scale_px(82, dpi);
    let excl_browse_w = scale_px(74, dpi);
    let excl_browse_gap = scale_px(8, dpi);
    let btn_excludes_browse = BoxRect::new(
        content_x + content_w - card_pad - excl_browse_w,
        scale_px(522, dpi),
        excl_browse_w,
        scale_px(30, dpi),
    );
    let edit_excludes_base = BoxRect::new(
        content_x + card_pad + excl_lbl_w + scale_px(10, dpi),
        scale_px(525, dpi),
        (content_w - card_pad * 2 - excl_lbl_w - excl_browse_w - excl_browse_gap - scale_px(20, dpi))
            .max(120),
        scale_px(24, dpi),
    );
    // SAFETY: Creating exclusions edit box inside Card 2 on Tab 0.
    let edit_excludes = unsafe {
        CreateWindowExW(
            0,
            edit_cls.as_ptr(),
            excl_val.as_ptr(),
            WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            edit_excludes_base.x,
            edit_excludes_base.y,
            edit_excludes_base.w,
            edit_excludes_base.h,
            hwnd,
            200 as HMENU,
            hinstance,
            ptr::null(),
        )
    };
    // SAFETY: Setting crisp UI font on exclusions input.
    unsafe {
        SendMessageW(edit_excludes, WM_SETFONT, theme.font_ui as WPARAM, 1);
    }

    // Tab 3 (Dịch vụ): Card 2 (y = 236..312) — Dữ liệu & Sao lưu buttons
    let data_btn_h = scale_px(30, dpi);
    let data_btn_y = scale_px(270, dpi);
    let data_gap = scale_px(8, dpi);
    let btn_export = BoxRect::new(content_x + card_pad, data_btn_y, scale_px(118, dpi), data_btn_h);
    let btn_import = BoxRect::new(btn_export.right() + data_gap, data_btn_y, scale_px(122, dpi), data_btn_h);
    let btn_clear_history = BoxRect::new(btn_import.right() + data_gap, data_btn_y, scale_px(106, dpi), data_btn_h);

    // Tab 1 (Giao diện): Card 1 (y = 40..284) — 4 sliders + Màu chủ đề + Chế độ màu row
    let sl_w = (content_w - card_pad * 2).max(200);
    let sl_h = scale_px(16, dpi);
    let sliders = [
        BoxRect::new(content_x + card_pad, scale_px(68, dpi), sl_w, sl_h),
        BoxRect::new(content_x + card_pad, scale_px(105, dpi), sl_w, sl_h),
        BoxRect::new(content_x + card_pad, scale_px(142, dpi), sl_w, sl_h),
        BoxRect::new(content_x + card_pad, scale_px(179, dpi), sl_w, sl_h),
    ];

    // Tab 1 (Giao diện): Row 1 inside Card 1 (y = 200..242) — Đặt lại kích thước
    let rs_w = scale_px(78, dpi);
    let btn_reset_size = BoxRect::new(
        content_x + content_w - card_pad - rs_w,
        scale_px(208, dpi),
        rs_w,
        scale_px(26, dpi),
    );

    // Tab 1 (Giao diện): Row 2 inside Card 1 (y = 242..284) — Màu chủ đề
    let sw_sz = scale_px(22, dpi);
    let sw_gap = scale_px(10, dpi);
    let cust_w = scale_px(86, dpi);
    let cust_h = scale_px(26, dpi);
    let accent_custom_btn = BoxRect::new(
        content_x + content_w - card_pad - cust_w,
        scale_px(252, dpi),
        cust_w,
        cust_h,
    );
    let total_sw_w = sw_sz * 5 + sw_gap * 4;
    let sw_start_x = accent_custom_btn.x - scale_px(14, dpi) - total_sw_w;
    let mut accent_rects = [BoxRect::new(0, 0, 0, 0); 5];
    for i in 0..5 {
        accent_rects[i] = BoxRect::new(
            sw_start_x + (i as i32) * (sw_sz + sw_gap),
            scale_px(254, dpi),
            sw_sz,
            sw_sz,
        );
    }

    // Tab 1 (Giao diện): Row 3 inside Card 1 (y = 284..326) — Chế độ màu
    let tm_w = scale_px(78, dpi);
    let tm_h = scale_px(26, dpi);
    let tm_gap = scale_px(8, dpi);
    let tm_start_x = content_x + content_w - card_pad - (tm_w * 3 + tm_gap * 2);
    let theme_mode_rects = [
        BoxRect::new(tm_start_x, scale_px(292, dpi), tm_w, tm_h),
        BoxRect::new(tm_start_x + tm_w + tm_gap, scale_px(292, dpi), tm_w, tm_h),
        BoxRect::new(tm_start_x + (tm_w + tm_gap) * 2, scale_px(292, dpi), tm_w, tm_h),
    ];

    // Tab 1 (Giao diện): Card 2 (y = 358..694) — 8 two-line MKey toggle rows (42px each)
    let ui_row_h = scale_px(42, dpi);
    let mut ui_toggle_rects = [BoxRect::new(0, 0, 0, 0); 8];
    for i in 0..8 {
        ui_toggle_rects[i] = BoxRect::new(content_x, scale_px(358, dpi) + (i as i32) * ui_row_h, content_w, ui_row_h);
    }

    // Tab 2 (Định dạng): 6 extension rows inside Card 1 (y = 44..450) + Bookmarks Card 2 (y = 486..612)
    let ext_vals = [
        &current.ext_document,
        &current.ext_picture,
        &current.ext_video,
        &current.ext_audio,
        &current.ext_compressed,
        &current.ext_executable,
    ];
    let ext_lbl_w = scale_px(90, dpi);
    let ext_inp_x = content_x + card_pad + ext_lbl_w;
    let ext_inp_w = (content_w - card_pad * 2 - ext_lbl_w).max(200);
    let mut ext_edits = [ptr::null_mut(); 6];
    let mut ext_edit_bases = [BoxRect::new(0, 0, 0, 0); 6];
    for (i, val) in ext_vals.iter().enumerate() {
        let ey = scale_px(58 + (i as i32) * 63, dpi);
        let base = BoxRect::new(
            ext_inp_x + scale_px(12, dpi),
            ey + scale_px(8, dpi),
            ext_inp_w - scale_px(24, dpi),
            scale_px(24, dpi),
        );
        ext_edit_bases[i] = base;
        let wide = to_wide_null(val);
        // SAFETY: Creating roomy borderless extension list edit control on Tab 2.
        let ed = unsafe {
            CreateWindowExW(
                0,
                edit_cls.as_ptr(),
                wide.as_ptr(),
                WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                base.x,
                base.y,
                base.w,
                base.h,
                hwnd,
                (300 + i) as HMENU,
                hinstance,
                ptr::null(),
            )
        };
        // SAFETY: Setting clean proportional UI font for crisp extension editing.
        unsafe {
            SendMessageW(ed, WM_SETFONT, theme.font_ui as WPARAM, 1);
        }
        ext_edits[i] = ed;
    }
    let btn_bm_add = BoxRect::new(
        content_x + content_w - scale_px(76, dpi),
        scale_px(458, dpi),
        scale_px(76, dpi),
        scale_px(24, dpi),
    );
    let bm_del_w = scale_px(46, dpi);
    let bm_del_h = scale_px(24, dpi);
    let mut bm_del_rects = [BoxRect::new(0, 0, 0, 0); 3];
    for i in 0..3 {
        bm_del_rects[i] = BoxRect::new(
            content_x + content_w - card_pad - bm_del_w,
            scale_px(498 + (i as i32) * 36, dpi),
            bm_del_w,
            bm_del_h,
        );
    }

    // Tab 3 (Dịch vụ): Service action buttons inside Card 1 (y = 44..196)
    let svc_btn_y = scale_px(142, dpi);
    let svc_btn_h = scale_px(34, dpi);
    let svc_gap = scale_px(10, dpi);
    let svc_primary_btn = BoxRect::new(content_x + card_pad, svc_btn_y, scale_px(144, dpi), svc_btn_h);
    let svc_uninstall_btn = BoxRect::new(svc_primary_btn.right() + svc_gap, svc_btn_y, scale_px(84, dpi), svc_btn_h);
    let svc_refresh_btn = BoxRect::new(svc_uninstall_btn.right() + svc_gap, svc_btn_y, scale_px(88, dpi), svc_btn_h);

    // Tab 4 (Thông tin): Auto-update toggle row (y = 114..156) & Update button (y = 164..192)
    let auto_upd_row = BoxRect::new(content_x, scale_px(114, dpi), content_w, scale_px(42, dpi));
    let upd_btn_w = scale_px(124, dpi);
    let btn_update_action = BoxRect::new(
        content_x + content_w - card_pad - upd_btn_w,
        scale_px(164, dpi),
        upd_btn_w,
        scale_px(28, dpi),
    );
    let init_upd_status = match available_update.as_ref() {
        Some(info) => {
            if is_en() {
                format!("New version available: {} (GitHub)", info.tag_name)
            } else {
                format!("Có phiên bản mới: {} (GitHub)", info.tag_name)
            }
        }
        None => {
            if is_en() {
                format!("Current version: v{CURRENT_VERSION}")
            } else {
                format!("Phiên bản hiện tại: v{CURRENT_VERSION}")
            }
        }
    };

    let colors = DlgColors::for_mode(init_light);
    let mut dlg_state = OptionsDialogState {
        settings: current.clone(),
        on_apply,
        suppress_edit_live: false,
        data_notice: None,
        done: false,
        should_quit: false,
        available_update: available_update.clone(),
        update_busy: false,
        update_status: init_upd_status,
        pending_upd_check: Arc::new(Mutex::new(None)),
        pending_upd_apply: Arc::new(Mutex::new(None)),
        auto_upd_anim: if current.auto_check_updates { 1.0 } else { 0.0 },
        active_tab: 0,
        scroll_y: 0,
        scroll_target_y: 0.0,
        scroll_anim_y: 0.0,
        scroll_anim_active: false,
        last_scroll_tick: None,
        nav_anim_y: nav_rects[0].y as f32,
        tab_slide_y: 0.0,
        gen_toggle_anim: [
            if current.run_in_background { 1.0 } else { 0.0 },
            if current.show_tray_icon { 1.0 } else { 0.0 },
            if current.start_with_windows { 1.0 } else { 0.0 },
            if current.explorer_context_menu { 1.0 } else { 0.0 },
            if current.always_on_top { 1.0 } else { 0.0 },
            if current.single_click_open { 1.0 } else { 0.0 },
            if current.sound_on_open { 1.0 } else { 0.0 },
        ],
        ui_toggle_anim: [
            if current.acrylic_backdrop { 1.0 } else { 0.0 },
            if current.show_search_border { 1.0 } else { 0.0 },
            if current.show_filters { 1.0 } else { 0.0 },
            if current.show_status_bar { 1.0 } else { 0.0 },
            if current.show_settings_btn { 1.0 } else { 0.0 },
            if current.show_pinned_on_open { 1.0 } else { 0.0 },
            if current.show_recent_items { 1.0 } else { 0.0 },
            if current.show_preview { 1.0 } else { 0.0 },
        ],
        slider_anim: {
            let op_pct = ((current.window_opacity as f64 / 255.0) * 100.0).round() as i32;
            [
                ((current.search_width - WIDTH_MIN) as f32 / (WIDTH_MAX - WIDTH_MIN) as f32).clamp(0.0, 1.0),
                ((current.icon_size - ICON_MIN) as f32 / (ICON_MAX - ICON_MIN) as f32).clamp(0.0, 1.0),
                ((current.font_delta - FONT_MIN) as f32 / (FONT_MAX - FONT_MIN) as f32).clamp(0.0, 1.0),
                ((op_pct - OPACITY_MIN) as f32 / (OPACITY_MAX - OPACITY_MIN) as f32).clamp(0.0, 1.0),
            ]
        },
        theme_mode_anim_x: theme_mode_rects[(current.theme_mode as usize).min(2)].x as f32,
        lang_anim_x: lang_rects[(current.language as usize).min(1)].x as f32,
        view_h,
        content_heights,
        hover: OptHover::None,
        dragging_slider: None,
        dragging_scrollbar: false,
        client_w: cw,
        recording_hotkey: false,
        hotkey_hint: None,
        svc_status: query_service_status(),
        hinstance,
        dpi,
        sidebar_w,
        footer_h,
        content_x,
        content_w,
        nav_rects,
        lang_rects,
        gen_toggle_rects,
        btn_one_click_cfg,
        btn_sound_test,
        btn_export,
        btn_import,
        btn_clear_history,
        ui_toggle_rects,
        sliders,
        accent_rects,
        accent_custom_btn,
        theme_mode_rects,
        btn_reset_size,
        btn_bm_add,
        bm_del_rects,
        hotkey_box,
        hotkey_reset_btn,
        btn_excludes_browse,
        svc_primary_btn,
        svc_uninstall_btn,
        svc_refresh_btn,
        auto_upd_row,
        btn_update_action,
        btn_reset,
        btn_close,
        edit_excludes,
        edit_excludes_base,
        ext_edits,
        ext_edit_bases,
        last_edit_state: [None; 7],
        theme,
        colors,
        back_dc: ptr::null_mut(),
        back_bmp: ptr::null_mut(),
        back_old_bmp: ptr::null_mut(),
        back_w: 0,
        back_h: 0,
        // SAFETY: Creating static GDI brushes/pen for Options dialog; freed in `Drop`.
        brush_bg: unsafe { CreateSolidBrush(colors.bg_canvas) },
        brush_sidebar: unsafe { CreateSolidBrush(colors.bg_sidebar) },
        brush_input: unsafe { CreateSolidBrush(colors.bg_input) },
        pen_divider: unsafe { CreatePen(PS_SOLID as i32, 1, colors.border_divider) },
    };
    dlg_state.sync_tab_visibility();

    // SAFETY: `dlg_state` lives on stack for the entire modal loop and is detached before returning.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr::addr_of_mut!(dlg_state) as isize);
        EnableWindow(owner, 0);

        let mut msg: MSG = mem::zeroed();
        while !dlg_state.done {
            let handle_msg = |msg: &MSG, dlg_state: &mut OptionsDialogState<'_>| -> bool {
                if dlg_state.recording_hotkey
                    && (msg.message == WM_KEYDOWN || msg.message == WM_SYSKEYDOWN)
                {
                    let vk = msg.wParam as u32;
                    if vk == VK_ESCAPE as u32 {
                        dlg_state.recording_hotkey = false;
                        dlg_state.hotkey_hint = None;
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return true;
                    }
                    if is_modifier_vk(vk) {
                        return true;
                    }
                    let mut mods = 0u32;
                    if (GetKeyState(VK_MENU as i32) as u16 & 0x8000) != 0 {
                        mods |= 0x0001;
                    }
                    if (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0 {
                        mods |= 0x0002;
                    }
                    if (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 {
                        mods |= 0x0004;
                    }
                    if ((GetKeyState(VK_LWIN as i32) as u16 & 0x8000) != 0)
                        || ((GetKeyState(VK_RWIN as i32) as u16 & 0x8000) != 0)
                    {
                        mods |= 0x0008;
                    }
                    if mods == 0 && !(0x70..=0x7B).contains(&vk) {
                        dlg_state.hotkey_hint = Some(tr("Cần kèm Ctrl/Alt/Shift/Win hoặc F1–F12", "Requires Ctrl/Alt/Shift/Win or F1–F12"));
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return true;
                    }
                    dlg_state.settings.hotkey_mods = mods;
                    dlg_state.settings.hotkey_vk = vk;
                    dlg_state.recording_hotkey = false;
                    dlg_state.hotkey_hint = None;
                    dlg_state.apply_live(hwnd, false, true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return true;
                }
                if msg.message == WM_KEYDOWN && msg.wParam as u16 == VK_ESCAPE {
                    dlg_state.done = true;
                    return false;
                }
                TranslateMessage(msg);
                DispatchMessageW(msg);
                true
            };

            if dlg_state.scroll_anim_active {
                // Drain all pending input messages with 0ms latency, then step & lock to hardware VSync.
                while !dlg_state.done && PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if !handle_msg(&msg, &mut dlg_state) {
                        break;
                    }
                }
                if !dlg_state.done && dlg_state.scroll_anim_active {
                    dlg_state.tick_dlg_anim(hwnd);
                    if dlg_state.scroll_anim_active && DwmFlush() != 0 {
                        std::thread::sleep(Duration::from_millis(8));
                    }
                }
            } else {
                // Idle: sleep inside `GetMessageW` -> 0.00% CPU, zero wakeups.
                if GetMessageW(&mut msg, ptr::null_mut(), 0, 0) <= 0 {
                    break;
                }
                if !handle_msg(&msg, &mut dlg_state) {
                    break;
                }
            }
        }

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        EnableWindow(owner, 1);
        DestroyWindow(hwnd);
        SetForegroundWindow(owner);
    }

    *current = mem::take(&mut dlg_state.settings);
    *available_update = dlg_state.available_update.take();
    dlg_state.should_quit
}

fn btn_fill_color(primary: bool, hovered: bool, accent: COLORREF, c: &DlgColors) -> COLORREF {
    if primary {
        if hovered {
            let delta: i32 = if c.is_light { 24 } else { -18 };
            let r = ((accent & 0xFF) as i32 + delta).clamp(0, 255);
            let g = (((accent >> 8) & 0xFF) as i32 + delta).clamp(0, 255);
            let b = (((accent >> 16) & 0xFF) as i32 + delta).clamp(0, 255);
            rgb(r as u8, g as u8, b as u8)
        } else {
            accent
        }
    } else if hovered {
        c.btn_hover
    } else {
        c.btn_bg
    }
}

#[inline]
fn cv_btn_bg(cv: &GdipCanvas, r: BoxRect, dy: f32, primary: bool, hovered: bool, accent: COLORREF, dpi: u32, c: &DlgColors) {
    let fill = btn_fill_color(primary, hovered, accent, c);
    let border = if primary { None } else { Some(c.border_card) };
    cv.round_rect_f(r.x as f32, r.y as f32 + dy, r.w as f32, r.h as f32, scale_px(7, dpi) as f32, fill, border);
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_btn_label(
    hdc: HDC,
    rect: BoxRect,
    label: &str,
    primary: bool,
    hovered: bool,
    accent: COLORREF,
    theme: &ThemeResources,
    c: &DlgColors,
) {
    let fill = btn_fill_color(primary, hovered, accent, c);
    // SAFETY: Caller passes valid paint `hdc`.
    unsafe {
        let old_f = SelectObject(hdc, if primary { theme.font_ui_semibold } else { theme.font_ui });
        SetTextColor(hdc, if primary { contrast_on_color(fill) } else { c.text_primary });
        let mut wr = to_win_rect(rect);
        with_wide_stack(label, |p, len| {
            DrawTextW(hdc, p, len, &mut wr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        });
        SelectObject(hdc, old_f);
    }
}

#[allow(clippy::too_many_arguments)]
fn cv_toggle_bg(cv: &GdipCanvas, row: BoxRect, dy: f32, progress: f32, hovered: bool, dpi: u32, c: &DlgColors) {
    let ry = row.y as f32 + dy;
    let pad_x = scale_px(18, dpi) as f32;
    if hovered {
        cv.round_rect_f(
            row.x as f32 + 4.0,
            ry + 2.0,
            (row.w - 8) as f32,
            (row.h - 4) as f32,
            scale_px(7, dpi) as f32,
            c.bg_card_hover,
            None,
        );
    }
    let sw_w = scale_px(42, dpi) as f32;
    let sw_h = scale_px(22, dpi) as f32;
    let sw_x = row.right() as f32 - pad_x - sw_w;
    let sw_y = ry + (row.h as f32 - sw_h) * 0.5;
    let t = progress.clamp(0.0, 1.0);
    let pill_col = lerp_color(c.toggle_off_bg, c.mono_accent, t);
    let knob_col = lerp_color(c.toggle_off_knob, c.toggle_on_knob, t);
    let knob_r = (sw_h * 0.5) - 3.2;
    let knob_x = sw_x + sw_h * 0.5 + t * (sw_w - sw_h);
    cv.pill(sw_x, sw_y, sw_w, sw_h, pill_col, None);
    cv.fill_circle(knob_x, sw_y + sw_h * 0.5, knob_r, knob_col);
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_toggle_label(
    hdc: HDC,
    row: BoxRect,
    label: &str,
    subtitle: &str,
    draw_bottom_divider: bool,
    div_pen: *mut c_void,
    dpi: u32,
    theme: &ThemeResources,
    c: &DlgColors,
) {
    let pad_x = scale_px(18, dpi);
    let sw_w = scale_px(42, dpi);
    let text_r = row.right() - pad_x - sw_w - scale_px(14, dpi);
    // SAFETY: Caller passes valid paint `hdc` and shared `div_pen`.
    unsafe {
        if draw_bottom_divider {
            let op = SelectObject(hdc, div_pen);
            MoveToEx(hdc, row.x + pad_x, row.bottom() - 1, ptr::null_mut());
            LineTo(hdc, row.right() - pad_x, row.bottom() - 1);
            SelectObject(hdc, op);
        }
        let old_f = SelectObject(hdc, theme.font_ui);
        SetTextColor(hdc, c.text_primary);
        let mut lrc = RECT {
            left: row.x + pad_x,
            top: row.y + scale_px(4, dpi),
            right: text_r,
            bottom: row.y + scale_px(23, dpi),
        };
        with_wide_stack(label, |p, len| {
            DrawTextW(hdc, p, len, &mut lrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        });

        SelectObject(hdc, theme.font_small);
        SetTextColor(hdc, c.text_muted);
        let mut src = RECT {
            left: row.x + pad_x,
            top: row.y + scale_px(23, dpi),
            right: text_r,
            bottom: row.bottom() - scale_px(3, dpi),
        };
        with_wide_stack(subtitle, |p, len| {
            DrawTextW(hdc, p, len, &mut src, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        });
        SelectObject(hdc, old_f);
    }
}

#[allow(clippy::too_many_arguments)]
fn cv_slider_bg(
    cv: &GdipCanvas,
    rect: BoxRect,
    dy: f32,
    ratio: f32,
    active: bool,
    accent: COLORREF,
    dpi: u32,
    c: &DlgColors,
) {
    let pad = scale_px(8, dpi) as f32;
    let track_l = rect.x as f32 + pad;
    let track_r = (rect.right() as f32 - pad).max(track_l + 10.0);
    let track_h = scale_px(4, dpi).max(4) as f32;
    let mid_y = rect.y as f32 + dy + rect.h as f32 * 0.5;
    let ratio = ratio.clamp(0.0, 1.0);
    let thumb_x = track_l + ratio * (track_r - track_l);
    let outer_r = scale_px(if active { 8 } else { 7 }, dpi) as f32;
    let inner_r = scale_px(if active { 4 } else { 3 }, dpi) as f32;

    cv.pill(track_l, mid_y - track_h * 0.5, track_r - track_l, track_h, c.slider_track, None);
    if thumb_x > track_l + track_h {
        cv.pill(track_l, mid_y - track_h * 0.5, thumb_x - track_l, track_h, accent, None);
    }
    cv.fill_circle(thumb_x, mid_y, outer_r, c.bg_card);
    cv.stroke_circle(thumb_x, mid_y, outer_r, 1.2, c.slider_thumb_ring);
    cv.fill_circle(thumb_x, mid_y, inner_r + 1.0, accent);
}

fn paint_options_dialog(hwnd: HWND, state: &mut OptionsDialogState<'_>) {
    // SAFETY: `PAINTSTRUCT` and `RECT` are POD C structs.
    let mut ps: PAINTSTRUCT = unsafe { mem::zeroed() };
    let mut client: RECT = unsafe { mem::zeroed() };
    // SAFETY: Standard `BeginPaint` / `EndPaint` pair on valid `hwnd`.
    let screen_hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if screen_hdc.is_null() {
        return;
    }
    // SAFETY: Querying client bounds.
    unsafe {
        GetClientRect(hwnd, &mut client);
    }
    let cw = (client.right - client.left).max(1);
    let ch = (client.bottom - client.top).max(1);
    let dpi = state.dpi;
    let theme = state.theme;

    let mem_dc = state.ensure_back_buffer(screen_hdc, cw, ch);
    let use_buf = !mem_dc.is_null();
    let hdc = if use_buf { mem_dc } else { screen_hdc };
    let c = state.colors;
    // Lock cards & GDI text to the exact same integer scroll offset so text never shimmers 0.5px inside cards.
    let sy = (-state.scroll_anim_y + state.tab_slide_y).round() as i32;
    let sy_f = sy as f32;
    let y_of = |px: i32| scale_px(px, dpi) + sy;
    let y_of_f = |px: i32| scale_px(px, dpi) as f32 + sy_f;
    let view_h = state.view_h;
    let view_h_f = view_h as f32;

    let cx = state.content_x;
    let cw_inner = state.content_w;
    let card_pad = scale_px(18, dpi);
    let card_r = scale_px(10, dpi) as f32;
    let hk_str = format_hotkey(state.settings.hotkey_mods, state.settings.hotkey_vk);

    // SAFETY: 2-Pass Batched GDI+ + GDI rendering (only 2 `GdipCreateFromHDC` calls per frame).
    unsafe {
        FillRect(hdc, &client, state.brush_bg);

        // ── PASS 1: All scrolled content vector shapes in ONE GdipCanvas ─────────────────────────
        if let Some(cv) = GdipCanvas::begin(hdc) {
            match state.active_tab {
                0 => {
                    cv.round_rect_f(cx as f32, y_of_f(44), cw_inner as f32, scale_px(46 + 50 * 7, dpi) as f32, card_r, c.bg_card, Some(c.border_card));
                    let lg_radius = scale_px(7, dpi) as f32;
                    for i in 0..2 {
                        let r = state.lang_rects[i];
                        let hov = state.hover == OptHover::Lang(i as u8);
                        cv.round_rect_f(r.x as f32, r.y as f32 + sy_f, r.w as f32, r.h as f32, lg_radius, if hov { c.btn_hover } else { c.btn_bg }, Some(c.border_card));
                    }
                    cv.round_rect_f(
                        state.lang_anim_x,
                        state.lang_rects[0].y as f32 + sy_f,
                        state.lang_rects[0].w as f32,
                        state.lang_rects[0].h as f32,
                        lg_radius,
                        c.mono_accent,
                        None,
                    );
                    for i in 0..7 {
                        let r = state.gen_toggle_rects[i];
                        let ry = r.y as f32 + sy_f;
                        if ry + (r.h as f32) >= 0.0 && ry <= view_h_f {
                            cv_toggle_bg(&cv, r, sy_f, state.gen_toggle_anim[i], state.hover == OptHover::GenToggle(i), dpi, &c);
                        }
                    }
                    cv_btn_bg(&cv, state.btn_one_click_cfg, sy_f, false, state.hover == OptHover::OneClickCfgBtn, c.mono_accent, dpi, &c);
                    cv_btn_bg(&cv, state.btn_sound_test, sy_f, false, state.hover == OptHover::SoundTestBtn, c.mono_accent, dpi, &c);

                    let c2_y = y_of_f(456);
                    let c2_h = scale_px(108, dpi) as f32;
                    if c2_y + c2_h >= 0.0 && c2_y <= view_h_f {
                        cv.round_rect_f(cx as f32, c2_y, cw_inner as f32, c2_h, card_r, c.bg_card, Some(c.border_card));
                        let hk_hov = state.hover == OptHover::HotkeyBox;
                        let hk_fill = if state.recording_hotkey {
                            if c.is_light { rgb(232, 240, 252) } else { rgb(24, 34, 46) }
                        } else if hk_hov {
                            c.btn_hover
                        } else {
                            c.bg_input
                        };
                        let hk_border = if state.recording_hotkey {
                            c.mono_accent
                        } else if hk_hov {
                            c.border_input
                        } else {
                            c.border_card
                        };
                        cv.round_rect_f(
                            state.hotkey_box.x as f32,
                            state.hotkey_box.y as f32 + sy_f,
                            state.hotkey_box.w as f32,
                            state.hotkey_box.h as f32,
                            scale_px(7, dpi) as f32,
                            hk_fill,
                            Some(hk_border),
                        );
                        cv_btn_bg(&cv, state.hotkey_reset_btn, sy_f, false, state.hover == OptHover::HotkeyReset, c.mono_accent, dpi, &c);
                        let excl_lbl_w = scale_px(82, dpi);
                        let ex_frame_w = (state.btn_excludes_browse.x - scale_px(8, dpi) - (cx + card_pad + excl_lbl_w)).max(120);
                        cv.round_rect_f(
                            (cx + card_pad + excl_lbl_w) as f32,
                            y_of_f(519),
                            ex_frame_w as f32,
                            scale_px(36, dpi) as f32,
                            scale_px(7, dpi) as f32,
                            c.bg_input,
                            Some(c.border_input),
                        );
                        cv_btn_bg(&cv, state.btn_excludes_browse, sy_f, false, state.hover == OptHover::ExcludesBrowseBtn, c.mono_accent, dpi, &c);
                    }
                }
                1 => {
                    let c1_y = y_of_f(40);
                    let c1_h = scale_px(286, dpi) as f32;
                    if c1_y + c1_h >= 0.0 && c1_y <= view_h_f {
                        cv.round_rect_f(cx as f32, c1_y, cw_inner as f32, c1_h, card_r, c.bg_card, Some(c.border_card));
                        for i in 0..4 {
                            cv_slider_bg(
                                &cv,
                                state.sliders[i],
                                sy_f,
                                state.slider_anim[i],
                                state.hover == OptHover::Slider(i as u8) || state.dragging_slider == Some(i as u8),
                                c.mono_accent,
                                dpi,
                                &c,
                            );
                        }
                        for (i, &(col, _)) in ACCENT_PRESETS.iter().enumerate() {
                            let r = state.accent_rects[i];
                            let scx = r.x as f32 + r.w as f32 * 0.5;
                            let scy = r.y as f32 + sy_f + r.h as f32 * 0.5;
                            let rad = (r.w as f32 * 0.5) - 2.0;
                            let selected = state.settings.custom_accent.is_none() && state.settings.accent_preset as usize == i;
                            let hovered = state.hover == OptHover::Accent(i);
                            if selected || hovered {
                                cv.stroke_circle(scx, scy, rad + 2.4, if selected { 1.8 } else { 1.2 }, if selected { c.mono_accent } else { c.text_muted });
                            }
                            cv.fill_circle(scx, scy, rad, col);
                        }
                        let cbtn = state.accent_custom_btn;
                        let is_custom = state.settings.custom_accent.is_some();
                        let hovered = state.hover == OptHover::AccentCustom;
                        let fill = if hovered { c.btn_hover } else { c.btn_bg };
                        let border = if is_custom { c.mono_accent } else if hovered { c.border_input } else { c.border_card };
                        cv.round_rect_f(cbtn.x as f32, cbtn.y as f32 + sy_f, cbtn.w as f32, cbtn.h as f32, scale_px(6, dpi) as f32, fill, Some(border));
                        let dot_r = scale_px(4, dpi).max(4) as f32;
                        let dot_x = (cbtn.x + scale_px(12, dpi)) as f32;
                        let dot_y = cbtn.y as f32 + sy_f + cbtn.h as f32 * 0.5;
                        if let Some(cc) = state.settings.custom_accent {
                            cv.fill_circle(dot_x, dot_y, dot_r, cc);
                        } else {
                            cv.stroke_circle(dot_x, dot_y, dot_r - 0.5, 1.3, c.text_muted);
                        }

                        let tm_radius = scale_px(7, dpi) as f32;
                        for i in 0..3 {
                            let r = state.theme_mode_rects[i];
                            let hov = state.hover == OptHover::ThemeMode(i as u8);
                            cv.round_rect_f(r.x as f32, r.y as f32 + sy_f, r.w as f32, r.h as f32, tm_radius, if hov { c.btn_hover } else { c.btn_bg }, Some(c.border_card));
                        }
                        cv.round_rect_f(
                            state.theme_mode_anim_x,
                            state.theme_mode_rects[0].y as f32 + sy_f,
                            state.theme_mode_rects[0].w as f32,
                            state.theme_mode_rects[0].h as f32,
                            tm_radius,
                            c.mono_accent,
                            None,
                        );
                        cv_btn_bg(&cv, state.btn_reset_size, sy_f, false, state.hover == OptHover::ResetSizeBtn, c.mono_accent, dpi, &c);
                    }

                    let c2_y = y_of_f(358);
                    let c2_h = scale_px(42 * 8, dpi) as f32;
                    if c2_y + c2_h >= 0.0 && c2_y <= view_h_f {
                        cv.round_rect_f(cx as f32, c2_y, cw_inner as f32, c2_h, card_r, c.bg_card, Some(c.border_card));
                        for i in 0..8 {
                            let r = state.ui_toggle_rects[i];
                            let ry = r.y as f32 + sy_f;
                            if ry + (r.h as f32) >= 0.0 && ry <= view_h_f {
                                cv_toggle_bg(&cv, r, sy_f, state.ui_toggle_anim[i], state.hover == OptHover::UiToggle(i), dpi, &c);
                            }
                        }
                    }
                }
                2 => {
                    cv.round_rect_f(cx as f32, y_of_f(44), cw_inner as f32, scale_px(404, dpi) as f32, card_r, c.bg_card, Some(c.border_card));
                    let ext_lbl_w = scale_px(90, dpi);
                    let ext_inp_x = (cx + card_pad + ext_lbl_w) as f32;
                    let ext_inp_w = (cw_inner - card_pad * 2 - ext_lbl_w).max(200) as f32;
                    let inp_h = scale_px(40, dpi) as f32;
                    let inp_r = scale_px(8, dpi) as f32;
                    for i in 0..6 {
                        let ey = y_of_f(58 + (i as i32) * 63);
                        if ey + inp_h >= 0.0 && ey <= view_h_f {
                            cv.round_rect_f(ext_inp_x, ey, ext_inp_w, inp_h, inp_r, c.bg_input, Some(c.border_input));
                        }
                    }
                    cv_btn_bg(&cv, state.btn_bm_add, sy_f, false, state.hover == OptHover::BookmarkAdd, c.mono_accent, dpi, &c);
                    cv.round_rect_f(cx as f32, y_of_f(486), cw_inner as f32, scale_px(126, dpi) as f32, card_r, c.bg_card, Some(c.border_card));
                    for i in 0..state.settings.bookmarks.len().min(3) {
                        cv_btn_bg(&cv, state.bm_del_rects[i], sy_f, false, state.hover == OptHover::BookmarkDel(i), c.mono_accent, dpi, &c);
                    }
                }
                3 => {
                    cv.round_rect_f(cx as f32, y_of_f(44), cw_inner as f32, scale_px(152, dpi) as f32, card_r, c.bg_card, Some(c.border_card));
                    let dot_col = match state.svc_status {
                        ServiceStatusKind::Running => rgb(34, 197, 94),
                        ServiceStatusKind::Stopped => rgb(245, 158, 11),
                        ServiceStatusKind::NotInstalled => rgb(148, 163, 184),
                    };
                    let dot_r = scale_px(5, dpi) as f32;
                    cv.fill_circle((cx + card_pad) as f32 + dot_r, y_of_f(76), dot_r, dot_col);
                    cv_btn_bg(&cv, state.svc_primary_btn, sy_f, true, state.hover == OptHover::SvcPrimary, c.mono_accent, dpi, &c);
                    if state.svc_status != ServiceStatusKind::NotInstalled {
                        cv_btn_bg(&cv, state.svc_uninstall_btn, sy_f, false, state.hover == OptHover::SvcUninstall, c.mono_accent, dpi, &c);
                    }
                    cv_btn_bg(&cv, state.svc_refresh_btn, sy_f, false, state.hover == OptHover::SvcRefresh, c.mono_accent, dpi, &c);

                    cv.round_rect_f(cx as f32, y_of_f(236), cw_inner as f32, scale_px(76, dpi) as f32, card_r, c.bg_card, Some(c.border_card));
                    cv_btn_bg(&cv, state.btn_export, sy_f, false, state.hover == OptHover::ExportBtn, c.mono_accent, dpi, &c);
                    cv_btn_bg(&cv, state.btn_import, sy_f, false, state.hover == OptHover::ImportBtn, c.mono_accent, dpi, &c);
                    cv_btn_bg(&cv, state.btn_clear_history, sy_f, false, state.hover == OptHover::ClearHistoryBtn, c.mono_accent, dpi, &c);
                }
                _ => {
                    cv.round_rect_f(cx as f32, y_of_f(44), cw_inner as f32, scale_px(158, dpi) as f32, card_r, c.bg_card, Some(c.border_card));
                    cv_toggle_bg(
                        &cv,
                        state.auto_upd_row,
                        sy_f,
                        state.auto_upd_anim,
                        state.hover == OptHover::AutoUpdateToggle,
                        dpi,
                        &c,
                    );
                    cv_btn_bg(
                        &cv,
                        state.btn_update_action,
                        sy_f,
                        state.available_update.is_some(),
                        state.hover == OptHover::UpdateActionBtn,
                        c.mono_accent,
                        dpi,
                        &c,
                    );
                    cv.round_rect_f(cx as f32, y_of_f(238), cw_inner as f32, scale_px(314, dpi) as f32, card_r, c.bg_card, Some(c.border_card));
                }
            }

            // Continuous sub-pixel scrollbar thumb on right edge when active tab exceeds viewport
            let max_sc = state.max_scroll();
            if max_sc > 0 {
                let track_pad = scale_px(10, dpi) as f32;
                let track_h = (view_h_f - track_pad * 2.0).max(20.0);
                let total_h = state.content_heights[state.active_tab.min(4)].max(view_h) as f32;
                let thumb_h = ((view_h_f / total_h) * track_h).clamp(scale_px(28, dpi) as f32, track_h);
                let ratio = (state.scroll_anim_y / max_sc as f32).clamp(0.0, 1.0);
                let thumb_y = track_pad + ratio * (track_h - thumb_h);
                let sb_active = state.dragging_scrollbar || state.hover == OptHover::Scrollbar;
                let sb_w = scale_px(if sb_active { 6 } else { 4 }, dpi).max(4) as f32;
                let sb_col = if state.dragging_scrollbar {
                    c.mono_accent
                } else if sb_active {
                    c.text_secondary
                } else {
                    c.scroll_thumb
                };
                cv.round_rect_f((cw as f32) - sb_w - scale_px(4, dpi) as f32, thumb_y, sb_w, thumb_h, sb_w * 0.5, sb_col, None);
            }
        }

        // ── PASS 2: All scrolled content text & hairline dividers (pure GDI) ─────────────────────
        let div_p = state.pen_divider;
        SetBkMode(hdc, TRANSPARENT as i32);
        let old_f = SelectObject(hdc, theme.font_ui);

        match state.active_tab {
            0 => {
                draw_section_label(hdc, cx + scale_px(2, dpi), y_of(18), cx + cw_inner, tr("Hoạt động & Hệ thống", "General & System"), dpi, theme, &c);

                // Language switcher row (y = 44..90)
                if y_of(90) >= 0 && y_of(44) <= view_h {
                    SelectObject(hdc, theme.font_ui);
                    SetTextColor(hdc, c.text_primary);
                    let mut lgl = RECT {
                        left: cx + card_pad,
                        top: y_of(44),
                        right: state.lang_rects[0].x - scale_px(10, dpi),
                        bottom: y_of(90),
                    };
                    with_wide_stack(tr("Ngôn ngữ", "Language"), |p, len| {
                        DrawTextW(hdc, p, len, &mut lgl, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    });
                    let lang_labels = ["Tiếng Việt", "English"];
                    for (i, &lbl) in lang_labels.iter().enumerate() {
                        let active = state.settings.language as usize == i;
                        let r = shift_rect(state.lang_rects[i], sy);
                        SelectObject(hdc, if active { theme.font_ui_semibold } else { theme.font_ui });
                        SetTextColor(hdc, if active { contrast_on_color(c.mono_accent) } else { c.text_primary });
                        let mut wr = to_win_rect(r);
                        with_wide_stack(lbl, |p, len| {
                            DrawTextW(hdc, p, len, &mut wr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                        });
                    }
                    let op_lg = SelectObject(hdc, div_p);
                    MoveToEx(hdc, cx + card_pad, y_of(90), ptr::null_mut());
                    LineTo(hdc, cx + cw_inner - card_pad, y_of(90));
                    SelectObject(hdc, op_lg);
                }

                let gen_rows: [(&str, &str); 7] = [
                    (tr("Chạy nền khi đóng", "Run in background on close"), tr("Ẩn xuống khay hệ thống thay vì thoát hẳn", "Minimize to system tray instead of exiting")),
                    (tr("Hiện icon khay hệ thống", "Show system tray icon"), tr("Hiển thị biểu tượng RSearch trên taskbar", "Display the RSearch icon in the taskbar tray")),
                    (tr("Khởi động cùng Windows", "Start with Windows"), tr("Tự động mở ẩn RSearch khi đăng nhập", "Launch RSearch silently when you sign in")),
                    (tr("Menu chuột phải Explorer", "Explorer context menu"), tr("Hiện khi chuột phải thư mục/ổ (Win 11: Shift + chuột phải)", "Show on folder/drive right-click (Win 11: Shift + right-click)")),
                    (tr("Luôn hiện trên cùng", "Always on top"), tr("Giữ thanh tìm kiếm nổi trên mọi cửa sổ", "Keep the search bar above all other windows")),
                    (tr("Mở một chạm", "Single-click to open"), tr("Ấn 1 lần để mở ngay ứng dụng, tệp, cài đặt...", "Open apps, files, settings with a single click")),
                    (tr("Âm thanh khi mở", "Open sound effect"), tr("Phát âm thanh nhẹ mỗi khi gọi RSearch", "Play a subtle sound when summoning RSearch")),
                ];
                for (i, &(label, sub)) in gen_rows.iter().enumerate() {
                    let r = shift_rect(state.gen_toggle_rects[i], sy);
                    if r.bottom() >= 0 && r.y <= view_h {
                        draw_toggle_label(hdc, r, label, sub, i + 1 < gen_rows.len(), div_p, dpi, theme, &c);
                    }
                }
                draw_btn_label(hdc, shift_rect(state.btn_one_click_cfg, sy), tr("Tùy chỉnh", "Configure"), false, state.hover == OptHover::OneClickCfgBtn, c.mono_accent, theme, &c);
                draw_btn_label(hdc, shift_rect(state.btn_sound_test, sy), tr("Thử", "Test"), false, state.hover == OptHover::SoundTestBtn, c.mono_accent, theme, &c);

                if y_of(456) <= view_h && y_of(564) >= 0 {
                    SelectObject(hdc, theme.font_ui);
                    SetTextColor(hdc, c.text_primary);
                    let mut hkl = RECT {
                        left: cx + card_pad,
                        top: y_of(456),
                        right: state.hotkey_box.x - scale_px(10, dpi),
                        bottom: y_of(510),
                    };
                    with_wide_stack(tr("Phím tắt gọi nhanh", "Global hotkey"), |p, len| {
                        DrawTextW(hdc, p, len, &mut hkl, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    });

                    let hkb = shift_rect(state.hotkey_box, sy);
                    let hk_pad = scale_px(10, dpi);
                    let mut hk_in = RECT { left: hkb.x + hk_pad, top: hkb.y, right: hkb.right() - hk_pad, bottom: hkb.bottom() };
                    if state.recording_hotkey {
                        SelectObject(hdc, theme.font_small);
                        let (msg, col) = match state.hotkey_hint {
                            Some(h) => (h, if c.is_light { rgb(180, 100, 0) } else { rgb(252, 211, 77) }),
                            None => (tr("Nhấn phím... (Esc)", "Press keys... (Esc)"), c.mono_accent),
                        };
                        SetTextColor(hdc, col);
                        with_wide_stack(msg, |p, len| {
                            DrawTextW(hdc, p, len, &mut hk_in, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                        });
                    } else {
                        SelectObject(hdc, theme.font_ui_semibold);
                        SetTextColor(hdc, c.text_primary);
                        with_wide_stack(&hk_str, |p, len| {
                            DrawTextW(hdc, p, len, &mut hk_in, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                        });
                    }
                    draw_btn_label(hdc, shift_rect(state.hotkey_reset_btn, sy), tr("Đặt lại", "Reset"), false, state.hover == OptHover::HotkeyReset, c.mono_accent, theme, &c);

                    let op2 = SelectObject(hdc, div_p);
                    MoveToEx(hdc, cx + card_pad, y_of(510), ptr::null_mut());
                    LineTo(hdc, cx + cw_inner - card_pad, y_of(510));
                    SelectObject(hdc, op2);

                    let excl_lbl_w = scale_px(82, dpi);
                    SelectObject(hdc, theme.font_ui);
                    SetTextColor(hdc, c.text_secondary);
                    let mut exl = RECT { left: cx + card_pad, top: y_of(510), right: cx + card_pad + excl_lbl_w, bottom: y_of(564) };
                    with_wide_stack(tr("Bỏ qua (;)", "Exclude (;)"), |p, len| {
                        DrawTextW(hdc, p, len, &mut exl, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    });
                    draw_btn_label(hdc, shift_rect(state.btn_excludes_browse, sy), tr("Duyệt...", "Browse..."), false, state.hover == OptHover::ExcludesBrowseBtn, c.mono_accent, theme, &c);
                }
            }
            1 => {
                if y_of(326) >= 0 && y_of(16) <= view_h {
                    draw_section_label(hdc, cx + scale_px(2, dpi), y_of(16), cx + cw_inner, tr("Kích thước & Màu chủ đề", "Size & Theme"), dpi, theme, &c);
                    let opacity_pct = ((state.settings.window_opacity as f64 / 255.0) * 100.0).round() as i32;
                    let font_lbl = if state.settings.font_delta > 0 {
                        format!("+{}", state.settings.font_delta)
                    } else {
                        format!("{}", state.settings.font_delta)
                    };
                    let rows: [(&str, String); 4] = [
                        (tr("Độ rộng thanh tìm kiếm", "Search bar width"), format!("{} px", state.settings.search_width)),
                        (tr("Cỡ biểu tượng", "Icon size"), format!("{} px", state.settings.icon_size)),
                        (tr("Cỡ chữ", "Font size"), font_lbl),
                        (tr("Độ mờ nền", "Background opacity"), format!("{opacity_pct}%")),
                    ];
                    for (i, (lbl, txt)) in rows.iter().enumerate() {
                        let rc = shift_rect(state.sliders[i], sy);
                        let top_y = rc.y - scale_px(20, dpi);
                        SelectObject(hdc, theme.font_ui);
                        SetTextColor(hdc, c.text_primary);
                        let mut lrc = RECT { left: rc.x, top: top_y, right: rc.right() - scale_px(72, dpi), bottom: rc.y };
                        with_wide_stack(lbl, |p, len| {
                            DrawTextW(hdc, p, len, &mut lrc, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
                        });

                        SelectObject(hdc, theme.font_ui_semibold);
                        SetTextColor(hdc, c.mono_accent);
                        let mut vrc = RECT { left: rc.right() - scale_px(72, dpi), top: top_y, right: rc.right(), bottom: rc.y };
                        with_wide_stack(txt, |p, len| {
                            DrawTextW(hdc, p, len, &mut vrc, DT_RIGHT | DT_SINGLELINE | DT_NOPREFIX);
                        });
                    }

                    let op2 = SelectObject(hdc, div_p);
                    MoveToEx(hdc, cx + card_pad, y_of(200), ptr::null_mut());
                    LineTo(hdc, cx + cw_inner - card_pad, y_of(200));
                    MoveToEx(hdc, cx + card_pad, y_of(242), ptr::null_mut());
                    LineTo(hdc, cx + cw_inner - card_pad, y_of(242));
                    MoveToEx(hdc, cx + card_pad, y_of(284), ptr::null_mut());
                    LineTo(hdc, cx + cw_inner - card_pad, y_of(284));
                    SelectObject(hdc, op2);

                    SelectObject(hdc, theme.font_ui);
                    SetTextColor(hdc, c.text_primary);
                    let mut rsl = RECT {
                        left: cx + card_pad,
                        top: y_of(200),
                        right: state.btn_reset_size.x - scale_px(10, dpi),
                        bottom: y_of(242),
                    };
                    with_wide_stack(tr("Đặt lại kích thước", "Reset window size"), |p, len| {
                        DrawTextW(hdc, p, len, &mut rsl, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    });
                    draw_btn_label(hdc, shift_rect(state.btn_reset_size, sy), tr("Đặt lại", "Reset"), false, state.hover == OptHover::ResetSizeBtn, c.mono_accent, theme, &c);

                    SelectObject(hdc, theme.font_ui);
                    SetTextColor(hdc, c.text_primary);
                    let mut acl = RECT { left: cx + card_pad, top: y_of(242), right: state.accent_rects[0].x - scale_px(10, dpi), bottom: y_of(284) };
                    with_wide_stack(tr("Màu chủ đề", "Accent color"), |p, len| {
                        DrawTextW(hdc, p, len, &mut acl, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    });

                    let cbtn = shift_rect(state.accent_custom_btn, sy);
                    let is_custom = state.settings.custom_accent.is_some();
                    let hovered = state.hover == OptHover::AccentCustom;
                    SelectObject(hdc, theme.font_small);
                    SetTextColor(hdc, if is_custom || hovered { c.text_primary } else { c.text_secondary });
                    let mut trc = RECT { left: cbtn.x + scale_px(21, dpi), top: cbtn.y, right: cbtn.right() - scale_px(6, dpi), bottom: cbtn.bottom() };
                    with_wide_stack(tr("Tùy chỉnh", "Custom"), |p, len| {
                        DrawTextW(hdc, p, len, &mut trc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    });

                    SelectObject(hdc, theme.font_ui);
                    SetTextColor(hdc, c.text_primary);
                    let mut tml = RECT { left: cx + card_pad, top: y_of(284), right: state.theme_mode_rects[0].x - scale_px(10, dpi), bottom: y_of(326) };
                    with_wide_stack(tr("Chế độ màu", "Color mode"), |p, len| {
                        DrawTextW(hdc, p, len, &mut tml, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    });

                    let mode_labels = [tr("Tối", "Dark"), tr("Sáng", "Light"), tr("Tự động", "Auto")];
                    for (i, &lbl) in mode_labels.iter().enumerate() {
                        let active = state.settings.theme_mode as usize == i;
                        let r = shift_rect(state.theme_mode_rects[i], sy);
                        SelectObject(hdc, if active { theme.font_ui_semibold } else { theme.font_ui });
                        SetTextColor(hdc, if active { contrast_on_color(c.mono_accent) } else { c.text_primary });
                        let mut wr = to_win_rect(r);
                        with_wide_stack(lbl, |p, len| {
                            DrawTextW(hdc, p, len, &mut wr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                        });
                    }
                }

                if y_of(336) <= view_h && y_of(694) >= 0 {
                    draw_section_label(hdc, cx + scale_px(2, dpi), y_of(336), cx + cw_inner, tr("Hiển thị thanh tìm kiếm", "Search Bar Display"), dpi, theme, &c);
                    let ui_rows: [(&str, &str); 8] = [
                        (tr("Hiệu ứng kính mờ (Acrylic)", "Acrylic blur backdrop"), tr("Làm mờ nền phía sau thanh tìm kiếm", "Blur the desktop behind the search bar")),
                        (tr("Màu viền thanh tìm kiếm", "Accent window border"), tr("Viền sáng theo màu chủ đề đã chọn", "Highlight border with the selected accent color")),
                        (tr("Hiện thanh lọc loại tệp", "Show category filter tabs"), tr("Hiển thị các tab Ảnh, Video, Tài liệu...", "Show Images, Videos, Documents filter tabs")),
                        (tr("Hiện thanh trạng thái", "Show status bar"), tr("Hiển thị số mục và ổ đĩa ở cạnh dưới", "Show item count and drives along the bottom")),
                        (tr("Hiện nút cài đặt", "Show settings button"), tr("Biểu tượng bánh răng ở góc phải (tắt: mở bằng /cài đặt)", "Gear button on right (off: open via /settings)")),
                        (tr("Hiện mục đã ghim khi mở", "Show pinned items on open"), tr("Tự động xổ danh sách đã ghim khi bật RSearch", "Auto-expand pinned favorites when opening RSearch")),
                        (tr("Hiện mục truy cập gần đây", "Show recent items"), tr("Hiển thị các mục vừa mở trong danh sách ghim & phím ↓", "Show recently opened items in pinned list & ↓ key")),
                        (tr("Hiện khung xem trước (Alt+P)", "Show preview pane (Alt+P)"), tr("Hiển thị ảnh, nội dung văn bản & thư mục bên phải", "Preview images, text/code & folders on the right")),
                    ];
                    for (i, &(label, sub)) in ui_rows.iter().enumerate() {
                        let r = shift_rect(state.ui_toggle_rects[i], sy);
                        if r.bottom() >= 0 && r.y <= view_h {
                            draw_toggle_label(hdc, r, label, sub, i + 1 < ui_rows.len(), div_p, dpi, theme, &c);
                        }
                    }
                }
            }
            2 => {
                draw_section_label(hdc, cx + scale_px(2, dpi), y_of(18), cx + cw_inner, tr("Đuôi mở rộng cho bộ lọc nhanh (ngăn cách ;)", "Quick filter file extensions (separated by ;)"), dpi, theme, &c);
                let ext_lbl_w = scale_px(90, dpi);
                let ext_inp_x = cx + card_pad + ext_lbl_w;
                let ext_labels = [
                    tr("Tài liệu", "Documents"),
                    tr("Hình ảnh", "Images"),
                    tr("Video", "Videos"),
                    tr("Âm thanh", "Audio"),
                    tr("File nén", "Archives"),
                    tr("Ứng dụng", "Apps"),
                ];
                SelectObject(hdc, theme.font_ui);
                SetTextColor(hdc, c.text_primary);
                for (i, label) in ext_labels.iter().enumerate() {
                    let ey = y_of(58 + (i as i32) * 63);
                    if ey + scale_px(40, dpi) >= 0 && ey <= view_h {
                        let mut lrc = RECT { left: cx + card_pad, top: ey, right: ext_inp_x - scale_px(8, dpi), bottom: ey + scale_px(40, dpi) };
                        with_wide_stack(label, |p, len| {
                            DrawTextW(hdc, p, len, &mut lrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                        });
                    }
                }

                let bm_hdr = if is_en() {
                    format!("Saved Filters (Bookmarks: {}/{})", state.settings.bookmarks.len(), crate::settings::MAX_BOOKMARKS)
                } else {
                    format!("Bộ lọc đã lưu (Bookmarks: {}/{})", state.settings.bookmarks.len(), crate::settings::MAX_BOOKMARKS)
                };
                draw_section_label(hdc, cx + scale_px(2, dpi), y_of(460), state.btn_bm_add.x - scale_px(8, dpi), &bm_hdr, dpi, theme, &c);
                draw_btn_label(hdc, shift_rect(state.btn_bm_add, sy), tr("+ Thêm", "+ Add"), false, state.hover == OptHover::BookmarkAdd, c.mono_accent, theme, &c);
                let bm_card = BoxRect::new(cx, y_of(486), cw_inner, scale_px(126, dpi));
                if state.settings.bookmarks.is_empty() {
                    SelectObject(hdc, theme.font_small);
                    SetTextColor(hdc, c.text_muted);
                    let mut erc = to_win_rect(bm_card);
                    with_wide_stack(
                        tr("Chưa có bộ lọc lưu sẵn — bấm + Thêm (VD: PDF lớn | ext:pdf size:>5mb)", "No saved filters yet — click + Add (e.g. Large PDF | ext:pdf size:>5mb)"),
                        |p, len| {
                            DrawTextW(hdc, p, len, &mut erc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                        },
                    );
                } else {
                    for (i, (lbl, q)) in state.settings.bookmarks.iter().take(3).enumerate() {
                        let ry = y_of(492 + (i as i32) * 36);
                        if i > 0 {
                            let op_b = SelectObject(hdc, div_p);
                            MoveToEx(hdc, cx + card_pad, ry, ptr::null_mut());
                            LineTo(hdc, cx + cw_inner - card_pad, ry);
                            SelectObject(hdc, op_b);
                        }
                        SelectObject(hdc, theme.font_ui_semibold);
                        SetTextColor(hdc, c.text_primary);
                        let mut lrc = RECT { left: cx + card_pad, top: ry, right: cx + scale_px(180, dpi), bottom: ry + scale_px(36, dpi) };
                        with_wide_stack(&format!("★ {lbl}"), |p, len| {
                            DrawTextW(hdc, p, len, &mut lrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
                        });

                        SelectObject(hdc, theme.font_small);
                        SetTextColor(hdc, c.text_muted);
                        let mut qrc = RECT { left: cx + scale_px(186, dpi), top: ry, right: state.bm_del_rects[i].x - scale_px(10, dpi), bottom: ry + scale_px(36, dpi) };
                        with_wide_stack(q, |p, len| {
                            DrawTextW(hdc, p, len, &mut qrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
                        });

                        draw_btn_label(hdc, shift_rect(state.bm_del_rects[i], sy), tr("Xóa", "Delete"), false, state.hover == OptHover::BookmarkDel(i), c.mono_accent, theme, &c);
                    }
                }
            }
            3 => {
                draw_section_label(hdc, cx + scale_px(2, dpi), y_of(18), cx + cw_inner, tr("Dịch vụ NTFS nền", "Background NTFS Service"), dpi, theme, &c);
                let (status_txt, primary_lbl) = match state.svc_status {
                    ServiceStatusKind::Running => (tr("Đang chạy (Running)", "Running"), tr("Dừng Service", "Stop Service")),
                    ServiceStatusKind::Stopped => (tr("Đã dừng (Stopped)", "Stopped"), tr("Khởi động", "Start")),
                    ServiceStatusKind::NotInstalled => (tr("Chưa cài đặt", "Not Installed"), tr("Cài & Bật", "Install & Start")),
                };
                SelectObject(hdc, theme.font_heading);
                SetTextColor(hdc, c.text_primary);
                let mut st_rc = RECT { left: cx + card_pad + scale_px(18, dpi), top: y_of(62), right: cx + cw_inner - card_pad, bottom: y_of(90) };
                with_wide_stack(status_txt, |p, len| {
                    DrawTextW(hdc, p, len, &mut st_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                });

                SelectObject(hdc, theme.font_small);
                SetTextColor(hdc, c.text_muted);
                let mut d_rc = RECT { left: cx + card_pad, top: y_of(100), right: cx + cw_inner - card_pad, bottom: y_of(124) };
                with_wide_stack(
                    tr("Quét MFT / USN nền không cần UAC, hỗ trợ gõ tiếng Việt MKey mượt.", "Scans MFT / USN Journal in the background without UAC prompts."),
                    |p, len| {
                        DrawTextW(hdc, p, len, &mut d_rc, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
                    },
                );

                draw_btn_label(hdc, shift_rect(state.svc_primary_btn, sy), primary_lbl, true, state.hover == OptHover::SvcPrimary, c.mono_accent, theme, &c);
                if state.svc_status != ServiceStatusKind::NotInstalled {
                    draw_btn_label(hdc, shift_rect(state.svc_uninstall_btn, sy), tr("Gỡ bỏ", "Uninstall"), false, state.hover == OptHover::SvcUninstall, c.mono_accent, theme, &c);
                }
                draw_btn_label(hdc, shift_rect(state.svc_refresh_btn, sy), tr("Làm mới", "Refresh"), false, state.hover == OptHover::SvcRefresh, c.mono_accent, theme, &c);

                draw_section_label(hdc, cx + scale_px(2, dpi), y_of(212), cx + cw_inner, tr("Dữ liệu & Sao lưu", "Data & Backup"), dpi, theme, &c);
                SelectObject(hdc, theme.font_small);
                SetTextColor(hdc, c.text_secondary);
                let mut dl_rc = RECT { left: cx + card_pad, top: y_of(242), right: cx + cw_inner - card_pad, bottom: y_of(264) };
                let dl_txt = state.data_notice.unwrap_or(tr("Xuất / nhập cài đặt, mục ghim, bookmark hoặc xóa lịch sử", "Export / import settings, pins, bookmarks or clear history"));
                with_wide_stack(dl_txt, |p, len| {
                    DrawTextW(hdc, p, len, &mut dl_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                });
                draw_btn_label(hdc, shift_rect(state.btn_export, sy), tr("Xuất cấu hình", "Export Config"), false, state.hover == OptHover::ExportBtn, c.mono_accent, theme, &c);
                draw_btn_label(hdc, shift_rect(state.btn_import, sy), tr("Nhập cấu hình", "Import Config"), false, state.hover == OptHover::ImportBtn, c.mono_accent, theme, &c);
                draw_btn_label(hdc, shift_rect(state.btn_clear_history, sy), tr("Xóa lịch sử", "Clear History"), false, state.hover == OptHover::ClearHistoryBtn, c.mono_accent, theme, &c);
            }
            _ => {
                draw_section_label(hdc, cx + scale_px(2, dpi), y_of(18), cx + cw_inner, tr("Thông tin & Cập nhật", "About & Updates"), dpi, theme, &c);
                SelectObject(hdc, theme.font_heading);
                SetTextColor(hdc, c.text_primary);
                let mut title_rc = RECT { left: cx + card_pad, top: y_of(54), right: cx + cw_inner - card_pad, bottom: y_of(80) };
                with_wide_stack(&format!("RSearch v{CURRENT_VERSION}"), |p, len| {
                    DrawTextW(hdc, p, len, &mut title_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                });

                SelectObject(hdc, theme.font_ui);
                SetTextColor(hdc, c.text_muted);
                with_wide_stack(tr("Tác giả: Mohoiroi", "Author: Mohoiroi"), |p, len| {
                    DrawTextW(hdc, p, len, &mut title_rc, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                });

                SelectObject(hdc, theme.font_small);
                let mut sub_rc = RECT { left: cx + card_pad, top: y_of(82), right: cx + cw_inner - card_pad, bottom: y_of(106) };
                with_wide_stack(tr("Tìm kiếm tệp NTFS siêu tốc · Nhẹ RAM · Tối giản cho Windows 11", "Ultra-fast NTFS file search · Low RAM · Minimalist for Windows 11"), |p, len| {
                    DrawTextW(hdc, p, len, &mut sub_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                });

                let op_u = SelectObject(hdc, div_p);
                MoveToEx(hdc, cx + card_pad, y_of(114), ptr::null_mut());
                LineTo(hdc, cx + cw_inner - card_pad, y_of(114));
                SelectObject(hdc, op_u);

                draw_toggle_label(
                    hdc,
                    shift_rect(state.auto_upd_row, sy),
                    tr("Tự động kiểm tra cập nhật", "Auto-check for updates"),
                    tr("Kiểm tra ngầm bản mới trên GitHub sau khi mở app (0% idle CPU)", "Silently check GitHub Releases after startup (0% idle CPU)"),
                    true,
                    div_p,
                    dpi,
                    theme,
                    &c,
                );

                SelectObject(hdc, theme.font_small);
                SetTextColor(
                    hdc,
                    if state.available_update.is_some() {
                        c.mono_accent
                    } else {
                        c.text_secondary
                    },
                );
                let mut ust_rc = RECT {
                    left: cx + card_pad,
                    top: y_of(158),
                    right: state.btn_update_action.x - scale_px(10, dpi),
                    bottom: y_of(198),
                };
                with_wide_stack(&state.update_status, |p, len| {
                    DrawTextW(hdc, p, len, &mut ust_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
                });
                let upd_btn_lbl = if state.update_busy {
                    tr("Đang xử lý...", "Working...")
                } else if state.available_update.is_some() {
                    tr("Cập nhật ngay", "Update Now")
                } else {
                    tr("Kiểm tra cập nhật", "Check Updates")
                };
                draw_btn_label(
                    hdc,
                    shift_rect(state.btn_update_action, sy),
                    upd_btn_lbl,
                    state.available_update.is_some(),
                    state.hover == OptHover::UpdateActionBtn,
                    c.mono_accent,
                    theme,
                    &c,
                );

                draw_section_label(hdc, cx + scale_px(2, dpi), y_of(214), cx + cw_inner, tr("Mẹo sử dụng & Phím tắt", "Tips & Shortcuts"), dpi, theme, &c);
                let tips = [
                    (tr("Phím ↓ hoặc ấn 🔍", "↓ key or click 🔍"), tr("Mở mục đã ghim & mở gần đây", "Show pinned & recent items")),
                    ("Alt + ↑ / ↓", tr("Đổi thứ tự ghim · Duyệt lịch sử", "Reorder pins · Browse history")),
                    (tr("Đổi đơn vị / màu", "Units / Color"), tr("VD: 150mb to gb, 30 c sang f, #60CDFF", "e.g. 150mb to gb, 30 c to f, #60CDFF")),
                    (tr("Tính nhanh", "Calculator"), tr("VD: (1250 + 350) * 1.1", "e.g. (1250 + 350) * 1.1")),
                    (tr("Gõ /", "Type /"), tr("Lệnh nhanh, lọc tệp & /cài đặt", "Quick commands, filters & /settings")),
                    (tr("Chuột phải", "Right-click"), tr("Ghim, xóa gần đây, mở thư mục...", "Pin, remove recent, open folder...")),
                    ("Ctrl + Shift + I", tr("Chép ảnh xem trước · portable.txt cạnh .exe", "Copy preview image · portable.txt next to .exe")),
                    ("Ctrl + P  /  Ctrl + Q", tr("Mở Cài đặt  ·  Thoát hoàn toàn", "Open Settings  ·  Quit app")),
                ];
                let tr_h = scale_px(42, dpi);
                for (i, &(k, v)) in tips.iter().enumerate() {
                    let ry = y_of(248) + (i as i32) * tr_h;
                    if ry + tr_h < 0 || ry > view_h {
                        continue;
                    }
                    if i > 0 {
                        let op2 = SelectObject(hdc, div_p);
                        MoveToEx(hdc, cx + card_pad, ry, ptr::null_mut());
                        LineTo(hdc, cx + cw_inner - card_pad, ry);
                        SelectObject(hdc, op2);
                    }
                    SelectObject(hdc, theme.font_ui_semibold);
                    SetTextColor(hdc, c.text_primary);
                    let mut kr = RECT { left: cx + card_pad, top: ry, right: cx + scale_px(185, dpi), bottom: ry + tr_h };
                    with_wide_stack(k, |p, len| {
                        DrawTextW(hdc, p, len, &mut kr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    });

                    SelectObject(hdc, theme.font_ui);
                    SetTextColor(hdc, c.text_muted);
                    let mut vr = RECT { left: cx + scale_px(190, dpi), top: ry, right: cx + cw_inner - card_pad, bottom: ry + tr_h };
                    with_wide_stack(v, |p, len| {
                        DrawTextW(hdc, p, len, &mut vr, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    });
                }
            }
        }

        // ── PASS 3: Fixed Sidebar & Footer background + hairline dividers (clips scrolled cards) ──
        let side_rc = RECT { left: 0, top: 0, right: state.sidebar_w, bottom: ch - state.footer_h };
        FillRect(hdc, &side_rc, state.brush_sidebar);
        let foot_rc = RECT { left: 0, top: ch - state.footer_h, right: cw, bottom: ch };
        FillRect(hdc, &foot_rc, state.brush_sidebar);

        let old_p = SelectObject(hdc, div_p);
        MoveToEx(hdc, state.sidebar_w, 0, ptr::null_mut());
        LineTo(hdc, state.sidebar_w, ch - state.footer_h);
        MoveToEx(hdc, 0, ch - state.footer_h, ptr::null_mut());
        LineTo(hdc, cw, ch - state.footer_h);
        SelectObject(hdc, old_p);

        // ── PASS 4: All Sidebar + Footer vector shapes in ONE GdipCanvas ─────────────────────────
        if let Some(cv) = GdipCanvas::begin(hdc) {
            let nav_ref = state.nav_rects[0];
            cv.round_rect_f(nav_ref.x as f32, state.nav_anim_y, nav_ref.w as f32, nav_ref.h as f32, scale_px(8, dpi) as f32, c.bg_card_hover, Some(c.border_card));
            let ind_h = scale_px(16, dpi) as f32;
            cv.round_rect_f(
                (nav_ref.x + scale_px(2, dpi)) as f32,
                state.nav_anim_y + (nav_ref.h as f32 - ind_h) * 0.5,
                scale_px(3, dpi).max(3) as f32,
                ind_h,
                1.5,
                c.mono_accent,
                None,
            );
            for (i, &rc) in state.nav_rects.iter().enumerate() {
                if state.hover == OptHover::Nav(i) && state.active_tab != i {
                    cv.round_rect(rc, scale_px(8, dpi) as f32, c.bg_card, None);
                }
            }
            cv_btn_bg(&cv, state.btn_reset, 0.0, false, state.hover == OptHover::Reset, c.mono_accent, dpi, &c);
            cv_btn_bg(&cv, state.btn_close, 0.0, true, state.hover == OptHover::Close, c.mono_accent, dpi, &c);
        }

        // ── PASS 5: Sidebar + Footer text (pure GDI) ─────────────────────────────────────────────
        let nav_labels = [
            tr("Chung", "General"),
            tr("Giao diện", "Appearance"),
            tr("Định dạng", "Formats"),
            tr("Dịch vụ", "Service"),
            tr("Thông tin", "About"),
        ];
        for (i, &rc) in state.nav_rects.iter().enumerate() {
            let active = state.active_tab == i;
            let hovered = state.hover == OptHover::Nav(i);
            SelectObject(hdc, if active { theme.font_ui_semibold } else { theme.font_ui });
            SetTextColor(hdc, if active || hovered { c.text_primary } else { c.text_muted });
            let mut trc = RECT { left: rc.x + scale_px(15, dpi), top: rc.y, right: rc.right() - scale_px(8, dpi), bottom: rc.bottom() };
            with_wide_stack(nav_labels[i], |p, len| {
                DrawTextW(hdc, p, len, &mut trc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            });
        }

        SelectObject(hdc, theme.font_small);
        SetTextColor(hdc, c.text_muted);
        let mut v_rc = RECT { left: scale_px(16, dpi), top: ch - state.footer_h - scale_px(28, dpi), right: state.sidebar_w - scale_px(10, dpi), bottom: ch - state.footer_h - scale_px(10, dpi) };
        with_wide_stack(concat!("v", env!("CARGO_PKG_VERSION"), " · Mohoiroi"), |p, len| {
            DrawTextW(hdc, p, len, &mut v_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        });

        draw_btn_label(hdc, state.btn_reset, tr("Mặc định", "Defaults"), false, state.hover == OptHover::Reset, c.mono_accent, theme, &c);
        draw_btn_label(hdc, state.btn_close, tr("Đóng", "Close"), true, state.hover == OptHover::Close, c.mono_accent, theme, &c);

        SelectObject(hdc, old_f);
        if use_buf {
            BitBlt(screen_hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);
        }
        EndPaint(hwnd, &ps);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_section_label(hdc: HDC, x: i32, y: i32, right: i32, title: &str, dpi: u32, theme: &ThemeResources, c: &DlgColors) {
    // SAFETY: Caller passes valid paint `hdc`.
    unsafe {
        let old_f = SelectObject(hdc, theme.font_ui);
        SetTextColor(hdc, c.text_secondary);
        let mut rc = RECT { left: x, top: y, right, bottom: y + scale_px(20, dpi) };
        with_wide_stack(title, |p, len| {
            DrawTextW(hdc, p, len, &mut rc, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
        });
        SelectObject(hdc, old_f);
    }
}

unsafe fn draw_settings_card(hdc: HDC, r: BoxRect, dpi: u32, c: &DlgColors) {
    // SAFETY: Caller passes valid paint `hdc`; GDI+ draws silky anti-aliased card surface.
    unsafe {
        aa_round_rect(hdc, r, scale_px(10, dpi) as f32, c.bg_card, Some(c.border_card));
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_toggle_row(
    hdc: HDC,
    row: BoxRect,
    label: &str,
    subtitle: &str,
    progress: f32,
    hovered: bool,
    draw_bottom_divider: bool,
    div_pen: *mut c_void,
    dpi: u32,
    theme: &ThemeResources,
    c: &DlgColors,
) {
    let pad_x = scale_px(18, dpi);
    // SAFETY: Caller passes valid paint `hdc` and shared `div_pen`; zero per-row GDI allocations.
    unsafe {
        if hovered {
            let hbox = BoxRect::new(row.x + 4, row.y + 2, row.w - 8, row.h - 4);
            aa_round_rect(hdc, hbox, scale_px(7, dpi) as f32, c.bg_card_hover, None);
        }
        if draw_bottom_divider {
            let op = SelectObject(hdc, div_pen);
            MoveToEx(hdc, row.x + pad_x, row.bottom() - 1, ptr::null_mut());
            LineTo(hdc, row.right() - pad_x, row.bottom() - 1);
            SelectObject(hdc, op);
        }

        let sw_w = scale_px(42, dpi) as f32;
        let sw_h = scale_px(22, dpi) as f32;
        let sw_x = (row.right() - pad_x) as f32 - sw_w;
        let sw_y = row.y as f32 + (row.h as f32 - sw_h) * 0.5;

        let text_r = (sw_x as i32) - scale_px(14, dpi);
        let old_f = SelectObject(hdc, theme.font_ui);
        SetTextColor(hdc, c.text_primary);
        let mut lrc = RECT {
            left: row.x + pad_x,
            top: row.y + scale_px(4, dpi),
            right: text_r,
            bottom: row.y + scale_px(23, dpi),
        };
        with_wide_stack(label, |p, len| {
            DrawTextW(hdc, p, len, &mut lrc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        });

        SelectObject(hdc, theme.font_small);
        SetTextColor(hdc, c.text_muted);
        let mut src = RECT {
            left: row.x + pad_x,
            top: row.y + scale_px(23, dpi),
            right: text_r,
            bottom: row.bottom() - scale_px(3, dpi),
        };
        with_wide_stack(subtitle, |p, len| {
            DrawTextW(hdc, p, len, &mut src, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        });
        SelectObject(hdc, old_f);

        // Smoothly interpolated pill fill, knob position, and knob color (`progress`: 0.0 -> 1.0)
        let t = progress.clamp(0.0, 1.0);
        let pill_col = lerp_color(c.toggle_off_bg, c.mono_accent, t);
        let knob_col = lerp_color(c.toggle_off_knob, c.toggle_on_knob, t);
        let knob_r = (sw_h * 0.5) - 3.2;
        let knob_x = sw_x + sw_h * 0.5 + t * (sw_w - sw_h);
        aa_pill(hdc, sw_x, sw_y, sw_w, sw_h, pill_col, None);
        aa_fill_circle(hdc, knob_x, sw_y + sw_h * 0.5, knob_r, knob_col);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_footer_btn(
    hdc: HDC,
    rect: BoxRect,
    label: &str,
    primary: bool,
    hovered: bool,
    accent: COLORREF,
    dpi: u32,
    theme: &ThemeResources,
    c: &DlgColors,
) {
    let radius = scale_px(7, dpi) as f32;
    let fill_color = if primary {
        if hovered {
            let delta: i32 = if c.is_light { 24 } else { -18 };
            let r = ((accent & 0xFF) as i32 + delta).clamp(0, 255);
            let g = (((accent >> 8) & 0xFF) as i32 + delta).clamp(0, 255);
            let b = (((accent >> 16) & 0xFF) as i32 + delta).clamp(0, 255);
            rgb(r as u8, g as u8, b as u8)
        } else {
            accent
        }
    } else if hovered {
        c.btn_hover
    } else {
        c.btn_bg
    };
    let border_color = if primary { None } else { Some(c.border_card) };

    // SAFETY: Caller passes valid paint `hdc`; GDI+ draws anti-aliased rounded button.
    unsafe {
        aa_round_rect(hdc, rect, radius, fill_color, border_color);

        let old_f = SelectObject(hdc, if primary { theme.font_ui_semibold } else { theme.font_ui });
        SetTextColor(hdc, if primary { contrast_on_color(fill_color) } else { c.text_primary });
        let mut wr = to_win_rect(rect);
        with_wide_stack(label, |p, len| {
            DrawTextW(hdc, p, len, &mut wr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        });
        SelectObject(hdc, old_f);
    }
}

fn is_modifier_vk(vk: u32) -> bool {
    matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

unsafe extern "system" fn options_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` points to stack-owned `OptionsDialogState` while modal loop runs.
    let ptr_state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OptionsDialogState<'_> };
    if ptr_state.is_null() {
        // SAFETY: Default proc fallback.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: Exclusively accessed on the UI thread.
    let state = unsafe { &mut *ptr_state };

    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_options_dialog(hwnd, state);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if state.dragging_scrollbar {
                state.scroll_to_track_y(y);
                // SAFETY: Repainting dialog immediately while dragging scrollbar thumb.
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                    UpdateWindow(hwnd);
                }
                return 0;
            }
            if let Some(which) = state.dragging_slider {
                if state.update_slider_from_x(which, x) {
                    state.slider_anim[which as usize] = state.slider_targets()[which as usize];
                    state.apply_live(hwnd, false, false);
                    // SAFETY: Repainting live slider value only when discrete value actually changed.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                return 0;
            }
            let next = state.hit_test(x, y);
            if next != state.hover {
                state.hover = next;
                // SAFETY: Repainting hover state on `hwnd`.
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let max_sc = state.max_scroll();
            if max_sc > 0 {
                let delta = ((wparam >> 16) & 0xFFFF) as i16 as f32;
                let step = scale_px(84, state.dpi) as f32;
                let next_target = (state.scroll_target_y - (delta / 120.0) * step).clamp(0.0, max_sc as f32);
                if (next_target - state.scroll_target_y).abs() > 0.01 {
                    state.scroll_target_y = next_target;
                    state.start_dlg_anim(hwnd);
                }
            }
            0
        }
        WM_COMMAND => {
            let notify = ((wparam >> 16) & 0xFFFF) as u32;
            if notify == EN_CHANGE && !state.suppress_edit_live {
                state.sync_edits_into_settings();
                state.apply_live(hwnd, false, true);
            }
            0
        }
        WM_LBUTTONUP => {
            if state.dragging_scrollbar {
                state.dragging_scrollbar = false;
                // SAFETY: Releasing mouse capture taken during scrollbar drag.
                unsafe {
                    ReleaseCapture();
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            } else if state.dragging_slider.take().is_some() {
                state.apply_live(hwnd, false, true);
                // SAFETY: Releasing mouse capture taken during slider drag.
                unsafe {
                    ReleaseCapture();
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            if state.dragging_scrollbar {
                state.dragging_scrollbar = false;
                // SAFETY: Repainting scrollbar after capture loss.
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            if state.dragging_slider.take().is_some() {
                state.apply_live(hwnd, false, true);
                // SAFETY: Repainting slider after capture loss.
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_SETCURSOR => {
            let hit = (lparam & 0xFFFF) as u16;
            if hit == 1 && state.hover != OptHover::None {
                // SAFETY: Hand cursor for interactive controls.
                unsafe {
                    SetCursor(LoadCursorW(ptr::null_mut(), IDC_HAND));
                }
                return 1;
            }
            // SAFETY: Default cursor handling.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            match state.hit_test(x, y) {
                OptHover::Nav(idx) if idx != state.active_tab => {
                    state.active_tab = idx;
                    state.scroll_y = 0;
                    state.scroll_target_y = 0.0;
                    state.scroll_anim_y = 0.0;
                    state.tab_slide_y = scale_px(16, state.dpi) as f32;
                    state.recording_hotkey = false;
                    state.hotkey_hint = None;
                    if idx == 3 {
                        state.svc_status = query_service_status();
                    }
                    state.sync_tab_visibility();
                    state.start_dlg_anim(hwnd);
                    // SAFETY: Repainting dialog after switching tab.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::OneClickCfgBtn => {
                    if let Some(new_mask) = show_one_click_dialog(
                        hwnd,
                        state.hinstance,
                        state.dpi,
                        state.theme,
                        state.settings.single_click_mask,
                    ) {
                        state.settings.single_click_mask = new_mask;
                        state.apply_live(hwnd, false, true);
                        // SAFETY: Repainting dialog after updating one-click categories.
                        unsafe {
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
                OptHover::SoundTestBtn => {
                    play_open_sound();
                }
                OptHover::ExportBtn => {
                    state.sync_edits_into_settings();
                    if let Some(path) = pick_ini_file(hwnd, true) {
                        if fs::write(&path, state.settings.to_ini()).is_ok() {
                            state.data_notice = Some(tr("Đã xuất tệp cấu hình thành công!", "Settings exported successfully!"));
                        } else {
                            state.data_notice = Some(tr("Không thể ghi tệp cấu hình", "Could not write config file"));
                        }
                        // SAFETY: Repainting dialog with export status notice.
                        unsafe {
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
                OptHover::ImportBtn => {
                    if let Some(path) = pick_ini_file(hwnd, false) {
                        if let Ok(content) = fs::read_to_string(&path) {
                            state.settings = AppSettings::from_ini(&content);
                            set_lang(Lang::from_u8(state.settings.language));
                            let title_w = to_wide_null(tr("Cài đặt RSearch", "RSearch Settings"));
                            // SAFETY: Syncing dialog title with imported language.
                            unsafe {
                                SetWindowTextW(hwnd, title_w.as_ptr());
                            }
                            state.suppress_edit_live = true;
                            let excl_w = to_wide_null(&state.settings.excludes);
                            let exts = [
                                &state.settings.ext_document,
                                &state.settings.ext_picture,
                                &state.settings.ext_video,
                                &state.settings.ext_audio,
                                &state.settings.ext_compressed,
                                &state.settings.ext_executable,
                            ];
                            // SAFETY: Updating edit controls to reflect imported settings.
                            unsafe {
                                SetWindowTextW(state.edit_excludes, excl_w.as_ptr());
                                for (i, val) in exts.iter().enumerate() {
                                    let w = to_wide_null(val);
                                    SetWindowTextW(state.ext_edits[i], w.as_ptr());
                                }
                            }
                            state.suppress_edit_live = false;
                            state.apply_live(hwnd, false, true);
                            state.start_dlg_anim(hwnd);
                            state.data_notice = Some(tr("Đã nhập và áp dụng cấu hình!", "Config imported and applied!"));
                        } else {
                            state.data_notice = Some(tr("Không thể đọc tệp cấu hình", "Could not read config file"));
                        }
                        // SAFETY: Repainting dialog with imported settings.
                        unsafe {
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
                OptHover::ClearHistoryBtn => {
                    state.settings.history.clear();
                    state.apply_live(hwnd, true, true);
                    state.data_notice = Some(tr("Đã xóa lịch sử tìm kiếm & truy cập gần đây!", "Search & recent history cleared!"));
                    // SAFETY: Repainting dialog with confirmation notice.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::ResetSizeBtn => {
                    let def = AppSettings::default();
                    state.settings.search_width = def.search_width;
                    state.settings.preview_width = def.preview_width;
                    state.settings.max_visible_rows = def.max_visible_rows;
                    state.settings.icon_size = def.icon_size;
                    state.settings.font_delta = def.font_delta;
                    state.start_dlg_anim(hwnd);
                    state.apply_live(hwnd, false, true);
                    // SAFETY: Repainting dialog with reset search bar dimensions.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::ThemeMode(mode) => {
                    state.settings.theme_mode = mode.min(2);
                    state.apply_live(hwnd, false, true);
                    state.start_dlg_anim(hwnd);
                    // SAFETY: Repainting dialog and child edit controls with new Light/Dark theme.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::Lang(code) => {
                    state.settings.language = code.min(1);
                    set_lang(Lang::from_u8(state.settings.language));
                    if !state.update_busy {
                        state.update_status = match state.available_update.as_ref() {
                            Some(info) => {
                                if is_en() {
                                    format!("New version available: {} (GitHub)", info.tag_name)
                                } else {
                                    format!("Có phiên bản mới: {} (GitHub)", info.tag_name)
                                }
                            }
                            None => {
                                if is_en() {
                                    format!("Current version: v{CURRENT_VERSION}")
                                } else {
                                    format!("Phiên bản hiện tại: v{CURRENT_VERSION}")
                                }
                            }
                        };
                    }
                    let title_w = to_wide_null(tr("Cài đặt RSearch", "RSearch Settings"));
                    // SAFETY: Updating Settings dialog window title to the selected language.
                    unsafe {
                        SetWindowTextW(hwnd, title_w.as_ptr());
                    }
                    state.apply_live(hwnd, false, true);
                    state.start_dlg_anim(hwnd);
                    // SAFETY: Repainting dialog in the newly selected language.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::BookmarkAdd => {
                    if let Some(raw) = show_rename_dialog(
                        hwnd,
                        state.hinstance,
                        state.dpi,
                        state.theme,
                        "Video lớn | video: size:>50mb",
                    ) {
                        let (lbl, q) = match raw.split_once('|') {
                            Some((l, q)) => (l.trim(), q.trim()),
                            None => (raw.trim(), raw.trim()),
                        };
                        if state.settings.add_bookmark(lbl, q) {
                            state.apply_live(hwnd, false, true);
                            // SAFETY: Repainting dialog to display the newly added bookmark.
                            unsafe {
                                InvalidateRect(hwnd, ptr::null(), 0);
                            }
                        }
                    }
                }
                OptHover::BookmarkDel(idx) => {
                    if state.settings.remove_bookmark(idx) {
                        state.apply_live(hwnd, false, true);
                        // SAFETY: Repainting dialog after removing bookmark.
                        unsafe {
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
                OptHover::GenToggle(idx) => {
                    state.toggle_gen(idx);
                    state.start_dlg_anim(hwnd);
                    state.apply_live(hwnd, false, true);
                    if idx == 6 && state.settings.sound_on_open {
                        play_open_sound();
                    }
                    // SAFETY: Repainting toggled switch cleanly.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::UiToggle(idx) => {
                    state.toggle_ui(idx);
                    state.start_dlg_anim(hwnd);
                    state.apply_live(hwnd, false, true);
                    // SAFETY: Repainting toggled switch cleanly.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::Slider(which) => {
                    state.dragging_slider = Some(which);
                    if state.update_slider_from_x(which, x) {
                        state.slider_anim[which as usize] = state.slider_targets()[which as usize];
                        state.apply_live(hwnd, false, false);
                    }
                    // SAFETY: Capturing mouse during smooth slider drag.
                    unsafe {
                        SetCapture(hwnd);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::Accent(idx) => {
                    state.settings.accent_preset = idx as u8;
                    state.settings.custom_accent = None;
                    state.apply_live(hwnd, false, true);
                    // SAFETY: Repainting dialog with newly selected accent swatch.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::AccentCustom => {
                    let init = state
                        .settings
                        .custom_accent
                        .unwrap_or_else(|| ACCENT_PRESETS[(state.settings.accent_preset as usize).min(4)].0);
                    if let Some(col) = show_color_picker_dialog(
                        hwnd,
                        state.hinstance,
                        state.dpi,
                        state.theme,
                        init,
                    ) {
                        state.settings.custom_accent = Some(col);
                        state.apply_live(hwnd, false, true);
                        // SAFETY: Repainting dialog with user's custom accent color.
                        unsafe {
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
                OptHover::HotkeyBox => {
                    state.recording_hotkey = !state.recording_hotkey;
                    state.hotkey_hint = None;
                    // SAFETY: Focusing dialog so key combos are captured cleanly.
                    unsafe {
                        SetFocus(hwnd);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::HotkeyReset => {
                    state.settings.hotkey_mods = 0x0001;
                    state.settings.hotkey_vk = 0x20;
                    state.recording_hotkey = false;
                    state.hotkey_hint = None;
                    state.apply_live(hwnd, false, true);
                    // SAFETY: Repainting dialog after resetting hotkey.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::ExcludesBrowseBtn => {
                    if let Some(folder) = pick_folder(hwnd, tr("Chọn thư mục muốn bỏ qua khi tìm kiếm", "Select a folder to exclude from search")) {
                        state.sync_edits_into_settings();
                        let cur = state.settings.excludes.trim();
                        let already = cur
                            .split(';')
                            .any(|p| p.trim().eq_ignore_ascii_case(&folder));
                        if !already {
                            if cur.is_empty() {
                                state.settings.excludes = folder;
                            } else {
                                state.settings.excludes = format!("{cur};{folder}");
                            }
                            state.suppress_edit_live = true;
                            let w = to_wide_null(&state.settings.excludes);
                            // SAFETY: Updating excludes edit box with newly selected folder.
                            unsafe {
                                SetWindowTextW(state.edit_excludes, w.as_ptr());
                            }
                            state.suppress_edit_live = false;
                            state.apply_live(hwnd, false, true);
                        }
                    }
                }
                OptHover::SvcPrimary => {
                    let flag = match state.svc_status {
                        ServiceStatusKind::NotInstalled => "--install-service",
                        ServiceStatusKind::Stopped => "--start-service",
                        ServiceStatusKind::Running => "--stop-service",
                    };
                    let _ = launch_elevated_service_action(flag);
                }
                OptHover::SvcUninstall => {
                    let _ = launch_elevated_service_action("--uninstall-service");
                }
                OptHover::SvcRefresh => {
                    state.svc_status = query_service_status();
                    // SAFETY: Repainting dialog after refreshing service status.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::AutoUpdateToggle => {
                    state.settings.auto_check_updates = !state.settings.auto_check_updates;
                    state.start_dlg_anim(hwnd);
                    state.apply_live(hwnd, false, true);
                    // SAFETY: Repainting toggled auto-update switch.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::UpdateActionBtn => {
                    if !state.update_busy {
                        if let Some(info) = state.available_update.clone() {
                            if let Some(exe_url) = info.exe_url {
                                state.update_busy = true;
                                state.update_status = if is_en() {
                                    format!("Downloading {}...", info.tag_name)
                                } else {
                                    format!("Đang tải {}...", info.tag_name)
                                };
                                let slot = Arc::clone(&state.pending_upd_apply);
                                let sha_url = info.sha256_url.clone();
                                let hwnd_raw = hwnd as usize;
                                let _ = thread::Builder::new()
                                    .name("rsearch-upd-apply".to_owned())
                                    .spawn(move || {
                                        let res = download_and_install_update(&exe_url, sha_url.as_deref());
                                        *slot.lock() = Some(res);
                                        // SAFETY: Posting completion notification back to modal dialog HWND.
                                        unsafe {
                                            PostMessageW(hwnd_raw as HWND, WM_APP_DLG_UPD_APPLY, 0, 0);
                                        }
                                    });
                            } else {
                                open_file(&info.html_url);
                            }
                        } else {
                            state.update_busy = true;
                            state.update_status = tr("Đang kiểm tra bản mới trên GitHub...", "Checking GitHub for updates...").to_owned();
                            let slot = Arc::clone(&state.pending_upd_check);
                            let hwnd_raw = hwnd as usize;
                            let _ = thread::Builder::new()
                                .name("rsearch-upd-check".to_owned())
                                .spawn(move || {
                                    let res = check_latest_release();
                                    *slot.lock() = Some(res);
                                    // SAFETY: Posting check result back to modal dialog HWND.
                                    unsafe {
                                        PostMessageW(hwnd_raw as HWND, WM_APP_DLG_UPD_CHECK, 0, 0);
                                    }
                                });
                        }
                        // SAFETY: Repainting dialog with live update progress status.
                        unsafe {
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
                OptHover::Reset => {
                    state.reset_defaults();
                    let title_w = to_wide_null(tr("Cài đặt RSearch", "RSearch Settings"));
                    // SAFETY: Syncing dialog title after restoring default language.
                    unsafe {
                        SetWindowTextW(hwnd, title_w.as_ptr());
                    }
                    state.start_dlg_anim(hwnd);
                    state.apply_live(hwnd, false, true);
                    // SAFETY: Repainting dialog after restoring defaults.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::Scrollbar => {
                    state.dragging_scrollbar = true;
                    state.scroll_to_track_y(y);
                    // SAFETY: Capturing mouse while dragging Settings scrollbar thumb.
                    unsafe {
                        SetCapture(hwnd);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                OptHover::Close => state.done = true,
                _ => {
                    if state.recording_hotkey {
                        state.recording_hotkey = false;
                        state.hotkey_hint = None;
                        // SAFETY: Cancel hotkey recording when clicking outside recorder box.
                        unsafe {
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
            }
            0
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as *mut c_void;
            // SAFETY: Valid paint DC provided by Windows; colors match active Light/Dark dialog theme.
            unsafe {
                SetTextColor(hdc, state.colors.text_primary);
                SetBkColor(hdc, state.colors.bg_input);
            }
            state.brush_input as LRESULT
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) != 0 && state.active_tab == 3 {
                let next = query_service_status();
                if next != state.svc_status {
                    state.svc_status = next;
                    // SAFETY: Repainting live service status when returning from UAC prompt.
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
            }
            0
        }
        WM_APP_DLG_UPD_CHECK => {
            state.update_busy = false;
            if let Some(res) = state.pending_upd_check.lock().take() {
                match res {
                    UpdateCheckResult::UpToDate => {
                        state.available_update = None;
                        state.update_status = if is_en() {
                            format!("You're up to date (v{CURRENT_VERSION})")
                        } else {
                            format!("Bạn đang dùng bản mới nhất (v{CURRENT_VERSION})")
                        };
                    }
                    UpdateCheckResult::Available(info) => {
                        state.update_status = if is_en() {
                            format!("Update {} available — click Update Now!", info.tag_name)
                        } else {
                            format!("Có bản mới {} — bấm Cập nhật ngay!", info.tag_name)
                        };
                        state.available_update = Some(info);
                    }
                    UpdateCheckResult::Error(e) => {
                        state.update_status = e;
                    }
                }
            }
            // SAFETY: Repainting dialog with update check result.
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_APP_DLG_UPD_APPLY => {
            state.update_busy = false;
            if let Some(res) = state.pending_upd_apply.lock().take() {
                match res {
                    Ok(()) => {
                        state.should_quit = true;
                        state.done = true;
                    }
                    Err(e) => {
                        state.update_status = e;
                        if let Some(ref info) = state.available_update {
                            open_file(&info.html_url);
                        }
                    }
                }
            }
            // SAFETY: Repainting dialog with update apply result.
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_CLOSE => {
            state.done = true;
            0
        }
        _ => {
            // SAFETY: Forward remaining messages.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    (
        ((r + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let d = max - min;
    let h = if d < 1e-5 {
        0.0
    } else if (max - rf).abs() < 1e-5 {
        60.0 * (((gf - bf) / d).rem_euclid(6.0))
    } else if (max - gf).abs() < 1e-5 {
        60.0 * ((bf - rf) / d + 2.0)
    } else {
        60.0 * ((rf - gf) / d + 4.0)
    };
    let s = if max < 1e-5 { 0.0 } else { d / max };
    (h, s, max)
}

const PICKER_SWATCHES: [COLORREF; 8] = [
    rgb(96, 205, 255),  // Sky
    rgb(45, 212, 191),  // Teal
    rgb(74, 222, 128),  // Emerald
    rgb(129, 140, 248), // Indigo
    rgb(167, 139, 250), // Violet
    rgb(244, 114, 182), // Pink
    rgb(251, 146, 60),  // Orange
    rgb(248, 113, 113), // Coral
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerHover {
    None,
    Sv,
    Hue,
    Swatch(usize),
    Cancel,
    Apply,
}

struct ColorPickerState<'a> {
    h: f32,
    s: f32,
    v: f32,
    accepted: bool,
    done: bool,
    dragging: u8, // 0 = none, 1 = SV, 2 = Hue
    hover: PickerHover,
    suppress_hex: bool,
    dpi: u32,
    sv_rect: BoxRect,
    hue_rect: BoxRect,
    preview_rect: BoxRect,
    hex_frame: BoxRect,
    swatch_rects: [BoxRect; 8],
    btn_cancel: BoxRect,
    btn_apply: BoxRect,
    edit_hex: HWND,
    sv_pixels: Vec<u32>,
    sv_cached_hue: i32,
    hue_pixels: Vec<u32>,
    theme: &'a ThemeResources,
}

impl ColorPickerState<'_> {
    fn current_colorref(&self) -> COLORREF {
        let (r, g, b) = hsv_to_rgb(self.h, self.s, self.v);
        rgb(r, g, b)
    }

    fn sync_hex_edit(&mut self) {
        let (r, g, b) = hsv_to_rgb(self.h, self.s, self.v);
        let txt = to_wide_null(&format!("#{r:02X}{g:02X}{b:02X}"));
        self.suppress_hex = true;
        // SAFETY: Updating modal hex input text on UI thread.
        unsafe {
            SetWindowTextW(self.edit_hex, txt.as_ptr());
        }
        self.suppress_hex = false;
    }

    fn refresh_sv_buffer(&mut self) {
        let hue_i = (self.h * 2.0).round() as i32;
        if self.sv_cached_hue == hue_i && !self.sv_pixels.is_empty() {
            return;
        }
        self.sv_cached_hue = hue_i;
        let w = self.sv_rect.w.max(1) as usize;
        let h = self.sv_rect.h.max(1) as usize;
        self.sv_pixels.resize(w * h, 0);
        let (hr, hg, hb) = hsv_to_rgb(self.h, 1.0, 1.0);
        let (hrf, hgf, hbf) = (hr as f32, hg as f32, hb as f32);
        for y in 0..h {
            let v = 1.0 - (y as f32 / (h.saturating_sub(1).max(1)) as f32);
            let row = y * w;
            for x in 0..w {
                let s = x as f32 / (w.saturating_sub(1).max(1)) as f32;
                let r = ((255.0 * (1.0 - s) + hrf * s) * v) as u32;
                let g = ((255.0 * (1.0 - s) + hgf * s) * v) as u32;
                let b = ((255.0 * (1.0 - s) + hbf * s) * v) as u32;
                self.sv_pixels[row + x] = (r << 16) | (g << 8) | b;
            }
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> PickerHover {
        if pt_in(x, y, self.sv_rect) {
            return PickerHover::Sv;
        }
        if pt_in(x, y, self.hue_rect) {
            return PickerHover::Hue;
        }
        for (i, &rc) in self.swatch_rects.iter().enumerate() {
            if pt_in(x, y, rc) {
                return PickerHover::Swatch(i);
            }
        }
        if pt_in(x, y, self.btn_cancel) {
            return PickerHover::Cancel;
        }
        if pt_in(x, y, self.btn_apply) {
            return PickerHover::Apply;
        }
        PickerHover::None
    }

    fn update_sv_from_pt(&mut self, x: i32, y: i32) {
        self.s = ((x - self.sv_rect.x) as f32 / self.sv_rect.w.max(1) as f32).clamp(0.0, 1.0);
        self.v = (1.0 - (y - self.sv_rect.y) as f32 / self.sv_rect.h.max(1) as f32).clamp(0.0, 1.0);
        self.sync_hex_edit();
    }

    fn update_hue_from_x(&mut self, x: i32) {
        let ratio = ((x - self.hue_rect.x) as f32 / self.hue_rect.w.max(1) as f32).clamp(0.0, 1.0);
        self.h = ratio * 359.5;
        self.sync_hex_edit();
    }
}

/// Opens a modern MKey-style dark HSV + Hex Color Picker modal dialog.
fn show_color_picker_dialog(
    owner: HWND,
    hinstance: HINSTANCE,
    dpi: u32,
    theme: &ThemeResources,
    initial: COLORREF,
) -> Option<COLORREF> {
    let class_name = to_wide_null("RSearchDarkColorPicker");
    // SAFETY: `WNDCLASSEXW` is a POD C struct.
    let mut wc: WNDCLASSEXW = unsafe { mem::zeroed() };
    wc.cbSize = mem::size_of::<WNDCLASSEXW>() as u32;
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = Some(color_picker_wnd_proc);
    wc.hInstance = hinstance;
    // SAFETY: Shared app logo on dialog caption.
    wc.hIcon = unsafe {
        LoadImageW(hinstance, 101 as *const u16, IMAGE_ICON, 32, 32, LR_DEFAULTCOLOR | LR_SHARED)
    };
    // SAFETY: Shared 16×16 app logo on dialog caption.
    wc.hIconSm = unsafe {
        LoadImageW(hinstance, 101 as *const u16, IMAGE_ICON, 16, 16, LR_DEFAULTCOLOR | LR_SHARED)
    };
    // SAFETY: Standard arrow cursor.
    wc.hCursor = unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) };
    wc.hbrBackground = theme.brush_header;
    wc.lpszClassName = class_name.as_ptr();
    // SAFETY: Registering dialog window class.
    unsafe {
        RegisterClassExW(&wc);
    }

    let dlg_w = scale_px(312, dpi);
    let dlg_h = scale_px(372, dpi);
    let (x, y) = center_over_owner(owner, dlg_w, dlg_h);
    let title = to_wide_null(tr("Chọn màu chủ đề", "Choose Accent Color"));

    // SAFETY: Creating dark modal color picker window.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE | WS_CLIPCHILDREN,
            x,
            y,
            dlg_w,
            dlg_h,
            owner,
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return None;
    }
    apply_dwm_dark_chrome(hwnd);

    // SAFETY: `RECT` is a POD C struct.
    let mut client: RECT = unsafe { mem::zeroed() };
    // SAFETY: Querying client bounds.
    unsafe {
        GetClientRect(hwnd, &mut client);
    }
    let cw = client.right - client.left;
    let ch = client.bottom - client.top;

    let pad = scale_px(16, dpi);
    let inner_w = (cw - pad * 2).max(180);
    let sv_rect = BoxRect::new(pad, pad, inner_w, scale_px(148, dpi));
    let hue_rect = BoxRect::new(pad, sv_rect.bottom() + scale_px(12, dpi), inner_w, scale_px(14, dpi));
    let preview_rect = BoxRect::new(pad, hue_rect.bottom() + scale_px(14, dpi), scale_px(32, dpi), scale_px(32, dpi));
    let hex_frame = BoxRect::new(
        preview_rect.right() + scale_px(10, dpi),
        preview_rect.y,
        inner_w - preview_rect.w - scale_px(10, dpi),
        scale_px(32, dpi),
    );

    let sw_y = preview_rect.bottom() + scale_px(14, dpi);
    let sw_sz = scale_px(22, dpi);
    let sw_gap = ((inner_w - sw_sz * 8) / 7).max(4);
    let mut swatch_rects = [BoxRect::new(0, 0, 0, 0); 8];
    for i in 0..8 {
        swatch_rects[i] = BoxRect::new(pad + (i as i32) * (sw_sz + sw_gap), sw_y, sw_sz, sw_sz);
    }

    let footer_h = scale_px(50, dpi);
    let btn_h = scale_px(30, dpi);
    let btn_y = ch - footer_h + (footer_h - btn_h) / 2;
    let btn_apply = BoxRect::new(cw - pad - scale_px(88, dpi), btn_y, scale_px(88, dpi), btn_h);
    let btn_cancel = BoxRect::new(btn_apply.x - scale_px(8, dpi) - scale_px(72, dpi), btn_y, scale_px(72, dpi), btn_h);

    let (r0, g0, b0) = ((initial & 0xFF) as u8, ((initial >> 8) & 0xFF) as u8, ((initial >> 16) & 0xFF) as u8);
    let (h, s, v) = rgb_to_hsv(r0, g0, b0);
    let init_hex = to_wide_null(&format!("#{r0:02X}{g0:02X}{b0:02X}"));
    let edit_cls = to_wide_null("EDIT");

    // SAFETY: Creating borderless hex input box inside rounded frame.
    let edit_hex = unsafe {
        CreateWindowExW(
            0,
            edit_cls.as_ptr(),
            init_hex.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            hex_frame.x + scale_px(10, dpi),
            hex_frame.y + scale_px(6, dpi),
            hex_frame.w - scale_px(20, dpi),
            scale_px(20, dpi),
            hwnd,
            401 as HMENU,
            hinstance,
            ptr::null(),
        )
    };
    // SAFETY: Setting crisp monospace font on hex input.
    unsafe {
        SendMessageW(edit_hex, WM_SETFONT, theme.font_mono as WPARAM, 1);
    }

    let hw = hue_rect.w.max(1) as usize;
    let hh = hue_rect.h.max(1) as usize;
    let mut hue_pixels = vec![0u32; hw * hh];
    for x in 0..hw {
        let deg = (x as f32 / (hw.saturating_sub(1).max(1)) as f32) * 359.5;
        let (r, g, b) = hsv_to_rgb(deg, 1.0, 1.0);
        let px = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        for y in 0..hh {
            hue_pixels[y * hw + x] = px;
        }
    }

    let mut state = ColorPickerState {
        h,
        s,
        v,
        accepted: false,
        done: false,
        dragging: 0,
        hover: PickerHover::None,
        suppress_hex: false,
        dpi,
        sv_rect,
        hue_rect,
        preview_rect,
        hex_frame,
        swatch_rects,
        btn_cancel,
        btn_apply,
        edit_hex,
        sv_pixels: Vec::new(),
        sv_cached_hue: -1,
        hue_pixels,
        theme,
    };
    state.refresh_sv_buffer();

    // SAFETY: Modal loop with stack-owned `state`; detached before returning.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr::addr_of_mut!(state) as isize);
        EnableWindow(owner, 0);

        let mut msg: MSG = mem::zeroed();
        while !state.done && GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            if msg.message == WM_KEYDOWN {
                let vk = msg.wParam as u16;
                if vk == VK_ESCAPE {
                    state.done = true;
                    break;
                } else if vk == VK_RETURN {
                    state.accepted = true;
                    state.done = true;
                    break;
                }
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        EnableWindow(owner, 1);
        DestroyWindow(hwnd);
        SetForegroundWindow(owner);
    }

    if state.accepted {
        Some(state.current_colorref())
    } else {
        None
    }
}

unsafe extern "system" fn color_picker_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` points to stack-owned `ColorPickerState` while modal runs.
    let ptr_state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ColorPickerState<'_> };
    if ptr_state.is_null() {
        // SAFETY: Default proc fallback.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: Exclusively accessed on UI thread.
    let state = unsafe { &mut *ptr_state };

    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            state.refresh_sv_buffer();
            // SAFETY: Standard `BeginPaint` / `EndPaint` pair on valid `hwnd`.
            unsafe {
                let mut ps: PAINTSTRUCT = mem::zeroed();
                let mut client: RECT = mem::zeroed();
                let screen_hdc = BeginPaint(hwnd, &mut ps);
                if screen_hdc.is_null() {
                    return 0;
                }
                GetClientRect(hwnd, &mut client);
                let cw = (client.right - client.left).max(1);
                let ch = (client.bottom - client.top).max(1);
                let mem_dc = CreateCompatibleDC(screen_hdc);
                let mem_bmp = if !mem_dc.is_null() { CreateCompatibleBitmap(screen_hdc, cw, ch) } else { ptr::null_mut() };
                let use_buf = !mem_dc.is_null() && !mem_bmp.is_null();
                let old_bmp = if use_buf { SelectObject(mem_dc, mem_bmp) } else { ptr::null_mut() };
                let hdc = if use_buf { mem_dc } else { screen_hdc };

                let bg_b = CreateSolidBrush(BG_CANVAS);
                FillRect(hdc, &client, bg_b);
                DeleteObject(bg_b);

                let footer_h = scale_px(50, state.dpi);
                let bar_b = CreateSolidBrush(BG_SIDEBAR);
                let foot_rc = RECT { left: 0, top: ch - footer_h, right: cw, bottom: ch };
                FillRect(hdc, &foot_rc, bar_b);
                DeleteObject(bar_b);

                let div_p = CreatePen(PS_SOLID as i32, 1, BORDER_DIVIDER);
                let old_p = SelectObject(hdc, div_p);
                MoveToEx(hdc, 0, ch - footer_h, ptr::null_mut());
                LineTo(hdc, cw, ch - footer_h);
                SelectObject(hdc, old_p);
                DeleteObject(div_p);

                // Blit 2D Saturation × Value gradient DIB
                let blit_dib = |rect: BoxRect, pixels: &[u32]| {
                    let bmi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: mem::size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: rect.w,
                            biHeight: -rect.h,
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB,
                            biSizeImage: 0,
                            biXPelsPerMeter: 0,
                            biYPelsPerMeter: 0,
                            biClrUsed: 0,
                            biClrImportant: 0,
                        },
                        bmiColors: [mem::zeroed()],
                    };
                    SetDIBitsToDevice(
                        hdc,
                        rect.x,
                        rect.y,
                        rect.w as u32,
                        rect.h as u32,
                        0,
                        0,
                        0,
                        rect.h as u32,
                        pixels.as_ptr().cast::<c_void>(),
                        &bmi,
                        DIB_RGB_COLORS,
                    );
                };

                blit_dib(state.sv_rect, &state.sv_pixels);
                let sv_cx = state.sv_rect.x as f32 + state.s * state.sv_rect.w as f32;
                let sv_cy = state.sv_rect.y as f32 + (1.0 - state.v) * state.sv_rect.h as f32;
                aa_stroke_circle(hdc, sv_cx, sv_cy, 6.5, 2.2, MONO_WHITE);
                aa_stroke_circle(hdc, sv_cx, sv_cy, 7.6, 1.0, rgb(16, 16, 19));

                blit_dib(state.hue_rect, &state.hue_pixels);
                let hue_cx = state.hue_rect.x as f32 + (state.h / 360.0) * state.hue_rect.w as f32;
                let hue_cy = state.hue_rect.y as f32 + state.hue_rect.h as f32 * 0.5;
                aa_fill_circle(hdc, hue_cx, hue_cy, 7.0, MONO_WHITE);
                aa_stroke_circle(hdc, hue_cx, hue_cy, 7.2, 1.2, rgb(24, 24, 28));

                // Live preview swatch + Hex input frame
                let cur_col = state.current_colorref();
                aa_round_rect(hdc, state.preview_rect, scale_px(8, state.dpi) as f32, cur_col, Some(BORDER_CARD));
                aa_round_rect(hdc, state.hex_frame, scale_px(7, state.dpi) as f32, BG_INPUT, Some(BORDER_INPUT));

                // 8 quick modern swatches
                for (i, &col) in PICKER_SWATCHES.iter().enumerate() {
                    let r = state.swatch_rects[i];
                    let scx = r.x as f32 + r.w as f32 * 0.5;
                    let scy = r.y as f32 + r.h as f32 * 0.5;
                    let rad = (r.w as f32 * 0.5) - 2.0;
                    let selected = col == cur_col;
                    let hovered = state.hover == PickerHover::Swatch(i);
                    if selected || hovered {
                        aa_stroke_circle(hdc, scx, scy, rad + 2.2, if selected { 1.8 } else { 1.2 }, if selected { MONO_WHITE } else { rgb(135, 135, 145) });
                    }
                    aa_fill_circle(hdc, scx, scy, rad, col);
                }

                SetBkMode(hdc, TRANSPARENT as i32);
                let dark_c = DlgColors::for_mode(false);
                draw_footer_btn(hdc, state.btn_cancel, tr("Hủy", "Cancel"), false, state.hover == PickerHover::Cancel, MONO_WHITE, state.dpi, state.theme, &dark_c);
                draw_footer_btn(hdc, state.btn_apply, tr("Áp dụng", "Apply"), true, state.hover == PickerHover::Apply, MONO_WHITE, state.dpi, state.theme, &dark_c);

                if use_buf {
                    BitBlt(screen_hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);
                    SelectObject(mem_dc, old_bmp);
                    DeleteObject(mem_bmp);
                    DeleteDC(mem_dc);
                } else if !mem_dc.is_null() {
                    DeleteDC(mem_dc);
                }
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if state.dragging == 1 {
                state.update_sv_from_pt(x, y);
                // SAFETY: Repainting live SV drag.
                unsafe { InvalidateRect(hwnd, ptr::null(), 0); }
                return 0;
            } else if state.dragging == 2 {
                state.update_hue_from_x(x);
                // SAFETY: Repainting live Hue drag.
                unsafe { InvalidateRect(hwnd, ptr::null(), 0); }
                return 0;
            }
            let next = state.hit_test(x, y);
            if next != state.hover {
                state.hover = next;
                // SAFETY: Repainting hover state.
                unsafe { InvalidateRect(hwnd, ptr::null(), 0); }
            }
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            match state.hit_test(x, y) {
                PickerHover::Sv => {
                    state.dragging = 1;
                    state.update_sv_from_pt(x, y);
                    // SAFETY: Capturing mouse during smooth SV gradient drag.
                    unsafe {
                        SetCapture(hwnd);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                PickerHover::Hue => {
                    state.dragging = 2;
                    state.update_hue_from_x(x);
                    // SAFETY: Capturing mouse during smooth Hue slider drag.
                    unsafe {
                        SetCapture(hwnd);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                PickerHover::Swatch(idx) => {
                    let col = PICKER_SWATCHES[idx];
                    let (h, s, v) = rgb_to_hsv((col & 0xFF) as u8, ((col >> 8) & 0xFF) as u8, ((col >> 16) & 0xFF) as u8);
                    state.h = h;
                    state.s = s;
                    state.v = v;
                    state.sync_hex_edit();
                    // SAFETY: Repainting selected swatch.
                    unsafe { InvalidateRect(hwnd, ptr::null(), 0); }
                }
                PickerHover::Cancel => state.done = true,
                PickerHover::Apply => {
                    state.accepted = true;
                    state.done = true;
                }
                PickerHover::None => {}
            }
            0
        }
        WM_LBUTTONUP => {
            if state.dragging != 0 {
                state.dragging = 0;
                // SAFETY: Releasing mouse capture taken during picker drag.
                unsafe { ReleaseCapture(); }
            }
            0
        }
        WM_CAPTURECHANGED => {
            state.dragging = 0;
            0
        }
        WM_SETCURSOR => {
            let hit = (lparam & 0xFFFF) as u16;
            if hit == 1 && state.hover != PickerHover::None {
                // SAFETY: Hand cursor for interactive picker controls.
                unsafe { SetCursor(LoadCursorW(ptr::null_mut(), IDC_HAND)); }
                return 1;
            }
            // SAFETY: Default cursor handling.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as isize;
            let notify = ((wparam >> 16) & 0xFFFF) as u32;
            if id == 401 && notify == EN_CHANGE && !state.suppress_hex {
                let raw = read_edit_text(state.edit_hex);
                let hex = raw.trim().trim_start_matches('#');
                if hex.len() == 6 {
                    if let (Ok(r), Ok(g), Ok(b)) = (
                        u8::from_str_radix(&hex[0..2], 16),
                        u8::from_str_radix(&hex[2..4], 16),
                        u8::from_str_radix(&hex[4..6], 16),
                    ) {
                        let (h, s, v) = rgb_to_hsv(r, g, b);
                        state.h = h;
                        state.s = s;
                        state.v = v;
                        // SAFETY: Repainting live preview from typed hex color.
                        unsafe { InvalidateRect(hwnd, ptr::null(), 0); }
                    }
                }
            }
            0
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as *mut c_void;
            // SAFETY: Valid paint DC provided by Windows for ColorPicker hex input.
            unsafe {
                SetTextColor(hdc, Palette::TEXT_PRIMARY);
                SetBkColor(hdc, rgb(30, 30, 30));
            }
            state.theme.brush_table_hdr as LRESULT
        }
        WM_CLOSE => {
            state.done = true;
            0
        }
        _ => {
            // SAFETY: Forward remaining messages.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

struct OneClickDialogState<'a> {
    mask: u8,
    accepted: bool,
    done: bool,
    hover_row: Option<usize>,
    hover_ok: bool,
    dpi: u32,
    row_rects: [BoxRect; 5],
    btn_ok: BoxRect,
    theme: &'a ThemeResources,
}

/// Opens a compact MKey-style modal to customize which item types open with a single click.
fn show_one_click_dialog(
    owner: HWND,
    hinstance: HINSTANCE,
    dpi: u32,
    theme: &ThemeResources,
    initial_mask: u8,
) -> Option<u8> {
    let class_name = to_wide_null("RSearchOneClickDialog");
    // SAFETY: `WNDCLASSEXW` is a POD C struct.
    let mut wc: WNDCLASSEXW = unsafe { mem::zeroed() };
    wc.cbSize = mem::size_of::<WNDCLASSEXW>() as u32;
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = Some(one_click_wnd_proc);
    wc.hInstance = hinstance;
    // SAFETY: Shared app logo on dialog caption.
    wc.hIcon = unsafe {
        LoadImageW(hinstance, 101 as *const u16, IMAGE_ICON, 32, 32, LR_DEFAULTCOLOR | LR_SHARED)
    };
    // SAFETY: Shared 16×16 app logo on dialog caption.
    wc.hIconSm = unsafe {
        LoadImageW(hinstance, 101 as *const u16, IMAGE_ICON, 16, 16, LR_DEFAULTCOLOR | LR_SHARED)
    };
    // SAFETY: Standard arrow cursor.
    wc.hCursor = unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) };
    wc.hbrBackground = theme.brush_header;
    wc.lpszClassName = class_name.as_ptr();
    // SAFETY: Registering dialog window class.
    unsafe {
        RegisterClassExW(&wc);
    }

    let dlg_w = scale_px(360, dpi);
    let dlg_h = scale_px(336, dpi);
    let (x, y) = center_over_owner(owner, dlg_w, dlg_h);
    let title = to_wide_null(tr("Tùy chỉnh Mở một chạm", "Configure Single-Click Open"));

    // SAFETY: Creating dark modal one-click customization window.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE | WS_CLIPCHILDREN,
            x,
            y,
            dlg_w,
            dlg_h,
            owner,
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return None;
    }
    apply_dwm_dark_chrome(hwnd);

    // SAFETY: `RECT` is a POD C struct.
    let mut client: RECT = unsafe { mem::zeroed() };
    // SAFETY: Querying client bounds.
    unsafe {
        GetClientRect(hwnd, &mut client);
    }
    let cw = client.right - client.left;
    let ch = client.bottom - client.top;

    let pad = scale_px(16, dpi);
    let card_w = (cw - pad * 2).max(200);
    let row_h = scale_px(44, dpi);
    let mut row_rects = [BoxRect::new(0, 0, 0, 0); 5];
    for i in 0..5 {
        row_rects[i] = BoxRect::new(pad, pad + (i as i32) * row_h, card_w, row_h);
    }
    let footer_h = scale_px(50, dpi);
    let btn_h = scale_px(30, dpi);
    let btn_ok = BoxRect::new(
        cw - pad - scale_px(88, dpi),
        ch - footer_h + (footer_h - btn_h) / 2,
        scale_px(88, dpi),
        btn_h,
    );

    let mut state = OneClickDialogState {
        mask: initial_mask,
        accepted: false,
        done: false,
        hover_row: None,
        hover_ok: false,
        dpi,
        row_rects,
        btn_ok,
        theme,
    };

    // SAFETY: Modal loop with stack-owned `state`; detached before returning.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr::addr_of_mut!(state) as isize);
        EnableWindow(owner, 0);

        let mut msg: MSG = mem::zeroed();
        while !state.done && GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            if msg.message == WM_KEYDOWN {
                let vk = msg.wParam as u16;
                if vk == VK_ESCAPE {
                    state.done = true;
                    break;
                } else if vk == VK_RETURN {
                    state.accepted = true;
                    state.done = true;
                    break;
                }
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        EnableWindow(owner, 1);
        DestroyWindow(hwnd);
        SetForegroundWindow(owner);
    }

    if state.accepted {
        Some(state.mask)
    } else {
        None
    }
}

unsafe extern "system" fn one_click_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    const BITS: [u8; 5] = [
        ONE_CLICK_APP,
        ONE_CLICK_FILE,
        ONE_CLICK_FOLDER,
        ONE_CLICK_SETTING,
        ONE_CLICK_WEB_CALC,
    ];
    // SAFETY: `GWLP_USERDATA` points to stack-owned `OneClickDialogState` while modal runs.
    let ptr_state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OneClickDialogState<'_> };
    if ptr_state.is_null() {
        // SAFETY: Default proc fallback.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: Exclusively accessed on UI thread.
    let state = unsafe { &mut *ptr_state };

    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            // SAFETY: Standard `BeginPaint` / `EndPaint` pair on valid `hwnd`.
            unsafe {
                let mut ps: PAINTSTRUCT = mem::zeroed();
                let mut client: RECT = mem::zeroed();
                let screen_hdc = BeginPaint(hwnd, &mut ps);
                if screen_hdc.is_null() {
                    return 0;
                }
                GetClientRect(hwnd, &mut client);
                let cw = (client.right - client.left).max(1);
                let ch = (client.bottom - client.top).max(1);
                let mem_dc = CreateCompatibleDC(screen_hdc);
                let mem_bmp = if !mem_dc.is_null() { CreateCompatibleBitmap(screen_hdc, cw, ch) } else { ptr::null_mut() };
                let use_buf = !mem_dc.is_null() && !mem_bmp.is_null();
                let old_bmp = if use_buf { SelectObject(mem_dc, mem_bmp) } else { ptr::null_mut() };
                let hdc = if use_buf { mem_dc } else { screen_hdc };

                let bg_b = CreateSolidBrush(BG_CANVAS);
                FillRect(hdc, &client, bg_b);
                DeleteObject(bg_b);

                let footer_h = scale_px(50, state.dpi);
                let bar_b = CreateSolidBrush(BG_SIDEBAR);
                let foot_rc = RECT { left: 0, top: ch - footer_h, right: cw, bottom: ch };
                FillRect(hdc, &foot_rc, bar_b);
                DeleteObject(bar_b);

                let div_p = CreatePen(PS_SOLID as i32, 1, BORDER_DIVIDER);
                let old_p = SelectObject(hdc, div_p);
                MoveToEx(hdc, 0, ch - footer_h, ptr::null_mut());
                LineTo(hdc, cw, ch - footer_h);
                SelectObject(hdc, old_p);

                let card = BoxRect::new(
                    state.row_rects[0].x,
                    state.row_rects[0].y,
                    state.row_rects[0].w,
                    state.row_rects[0].h * 5,
                );
                let dark_c = DlgColors::for_mode(false);
                draw_settings_card(hdc, card, state.dpi, &dark_c);
                SetBkMode(hdc, TRANSPARENT as i32);

                let rows: [(&str, &str, u8); 5] = [
                    (tr("Ứng dụng", "Apps"), tr("App Windows, Start Menu, tệp chạy (.exe/.lnk)", "Windows apps, Start Menu, executables (.exe/.lnk)"), ONE_CLICK_APP),
                    (tr("Tệp tin", "Files"), tr("Tài liệu, hình ảnh, video, file nén...", "Documents, images, videos, archives..."), ONE_CLICK_FILE),
                    (tr("Thư mục", "Folders"), tr("Mở nhanh thư mục trong Explorer", "Open folders directly in Explorer"), ONE_CLICK_FOLDER),
                    (tr("Cài đặt Windows", "Windows Settings"), tr("Mở các mục thiết lập hệ thống", "Open Windows system settings"), ONE_CLICK_SETTING),
                    (tr("Web & Máy tính", "Web & Calculator"), tr("Tìm kiếm web, mở URL, copy kết quả tính", "Web search, open URLs, copy math results"), ONE_CLICK_WEB_CALC),
                ];
                for (i, &(lbl, sub, bit)) in rows.iter().enumerate() {
                    draw_toggle_row(
                        hdc,
                        state.row_rects[i],
                        lbl,
                        sub,
                        if (state.mask & bit) != 0 { 1.0 } else { 0.0 },
                        state.hover_row == Some(i),
                        i + 1 < rows.len(),
                        div_p,
                        state.dpi,
                        state.theme,
                        &dark_c,
                    );
                }

                draw_footer_btn(hdc, state.btn_ok, tr("Xong", "Done"), true, state.hover_ok, MONO_WHITE, state.dpi, state.theme, &dark_c);
                DeleteObject(div_p);

                if use_buf {
                    BitBlt(screen_hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);
                    SelectObject(mem_dc, old_bmp);
                    DeleteObject(mem_bmp);
                    DeleteDC(mem_dc);
                } else if !mem_dc.is_null() {
                    DeleteDC(mem_dc);
                }
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let next_row = state.row_rects.iter().position(|&r| pt_in(x, y, r));
            let next_ok = pt_in(x, y, state.btn_ok);
            if next_row != state.hover_row || next_ok != state.hover_ok {
                state.hover_row = next_row;
                state.hover_ok = next_ok;
                // SAFETY: Repainting hover state.
                unsafe { InvalidateRect(hwnd, ptr::null(), 0); }
            }
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if let Some(i) = state.row_rects.iter().position(|&r| pt_in(x, y, r)) {
                state.mask ^= BITS[i];
                // SAFETY: Repainting toggled one-click category switch.
                unsafe { InvalidateRect(hwnd, ptr::null(), 0); }
            } else if pt_in(x, y, state.btn_ok) {
                state.accepted = true;
                state.done = true;
            }
            0
        }
        WM_SETCURSOR => {
            let hit = (lparam & 0xFFFF) as u16;
            if hit == 1 && (state.hover_row.is_some() || state.hover_ok) {
                // SAFETY: Hand cursor for interactive controls.
                unsafe { SetCursor(LoadCursorW(ptr::null_mut(), IDC_HAND)); }
                return 1;
            }
            // SAFETY: Default cursor handling.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            state.accepted = true;
            state.done = true;
            0
        }
        _ => {
            // SAFETY: Forward remaining messages.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

struct RenameDialogState {
    edit: HWND,
    result: Option<String>,
    done: bool,
    theme: *const ThemeResources,
}

/// Opens a compact dark-themed Rename dialog (`F2`) pre-selecting the filename stem.
pub fn show_rename_dialog(
    owner: HWND,
    hinstance: HINSTANCE,
    dpi: u32,
    theme: &ThemeResources,
    current_name: &str,
) -> Option<String> {
    let class_name = to_wide_null("RSearchRenameDialog");
    // SAFETY: `WNDCLASSEXW` is a POD C struct.
    let mut wc: WNDCLASSEXW = unsafe { mem::zeroed() };
    wc.cbSize = mem::size_of::<WNDCLASSEXW>() as u32;
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = Some(rename_wnd_proc);
    wc.hInstance = hinstance;
    // SAFETY: Shared app logo on rename dialog caption (no handle leak).
    wc.hIcon = unsafe {
        LoadImageW(hinstance, 101 as *const u16, IMAGE_ICON, 32, 32, LR_DEFAULTCOLOR | LR_SHARED)
    };
    // SAFETY: Shared 16×16 app logo on rename dialog caption.
    wc.hIconSm = unsafe {
        LoadImageW(hinstance, 101 as *const u16, IMAGE_ICON, 16, 16, LR_DEFAULTCOLOR | LR_SHARED)
    };
    // SAFETY: Standard arrow cursor.
    wc.hCursor = unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) };
    wc.hbrBackground = theme.brush_header;
    wc.lpszClassName = class_name.as_ptr();
    // SAFETY: Registering rename dialog class.
    unsafe {
        RegisterClassExW(&wc);
    }

    let dlg_w = scale_px(420, dpi);
    let dlg_h = scale_px(155, dpi);
    let (x, y) = center_over_owner(owner, dlg_w, dlg_h);

    let title = to_wide_null(tr("Đổi tên", "Rename"));
    // SAFETY: Creating modal rename popup window.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x,
            y,
            dlg_w,
            dlg_h,
            owner,
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return None;
    }

    apply_dwm_dark_chrome(hwnd);

    let pad = scale_px(16, dpi);
    let edit_cls = to_wide_null("EDIT");
    let btn_cls = to_wide_null("BUTTON");
    let wide_name = to_wide_null(current_name);

    // SAFETY: Creating edit control for the new filename.
    let edit = unsafe {
        CreateWindowExW(
            0,
            edit_cls.as_ptr(),
            wide_name.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32,
            pad,
            scale_px(18, dpi),
            dlg_w - pad * 2 - scale_px(16, dpi),
            scale_px(28, dpi),
            hwnd,
            100 as HMENU,
            hinstance,
            ptr::null(),
        )
    };

    let stem_len = current_name
        .rfind('.')
        .map(|dot| current_name[..dot].encode_utf16().count())
        .unwrap_or_else(|| current_name.encode_utf16().count());

    // SAFETY: Setting font, focusing edit box, and selecting the stem before the extension.
    unsafe {
        SendMessageW(edit, WM_SETFONT, theme.font_ui as WPARAM, 1);
        SetFocus(edit);
        SendMessageW(edit, EM_SETSEL, 0, stem_len as LPARAM);
    }

    let btn_y = scale_px(64, dpi);
    let btn_h = scale_px(30, dpi);
    let btn_w = scale_px(88, dpi);
    let ok_w = to_wide_null(tr("Đổi tên", "Rename"));
    let cancel_w = to_wide_null(tr("Hủy", "Cancel"));

    // SAFETY: Creating OK and Cancel buttons.
    let h_ok = unsafe {
        CreateWindowExW(
            0,
            btn_cls.as_ptr(),
            ok_w.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            dlg_w - pad - scale_px(16, dpi) - btn_w * 2 - scale_px(8, dpi),
            btn_y,
            btn_w,
            btn_h,
            hwnd,
            ID_OK as HMENU,
            hinstance,
            ptr::null(),
        )
    };
    // SAFETY: Creating Cancel button.
    let h_cancel = unsafe {
        CreateWindowExW(
            0,
            btn_cls.as_ptr(),
            cancel_w.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
            dlg_w - pad - scale_px(16, dpi) - btn_w,
            btn_y,
            btn_w,
            btn_h,
            hwnd,
            ID_CANCEL as HMENU,
            hinstance,
            ptr::null(),
        )
    };
    apply_window_theme(h_ok, "DarkMode_Explorer");
    apply_window_theme(h_cancel, "DarkMode_Explorer");
    // SAFETY: Setting button fonts.
    unsafe {
        SendMessageW(h_ok, WM_SETFONT, theme.font_ui as WPARAM, 1);
        SendMessageW(h_cancel, WM_SETFONT, theme.font_ui as WPARAM, 1);
    }

    let mut dlg_state = RenameDialogState {
        edit,
        result: None,
        done: false,
        theme: theme as *const ThemeResources,
    };

    // SAFETY: Modal loop with stack-owned `dlg_state`; detached before returning.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr::addr_of_mut!(dlg_state) as isize);
        EnableWindow(owner, 0);

        let mut msg: MSG = mem::zeroed();
        while !dlg_state.done && GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            if msg.message == WM_KEYDOWN {
                let vk = msg.wParam as u16;
                if vk == VK_RETURN {
                    dlg_state.result = Some(read_edit_text(dlg_state.edit));
                    dlg_state.done = true;
                    break;
                } else if vk == VK_ESCAPE {
                    dlg_state.done = true;
                    break;
                }
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        EnableWindow(owner, 1);
        DestroyWindow(hwnd);
        SetForegroundWindow(owner);
    }

    dlg_state.result
}

unsafe extern "system" fn rename_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` points to stack-owned `RenameDialogState`.
    let ptr_state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RenameDialogState };
    if ptr_state.is_null() {
        // SAFETY: Default proc fallback.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: Exclusively accessed on the UI thread.
    let state = unsafe { &mut *ptr_state };
    // SAFETY: `state.theme` outlives the modal loop.
    let theme = unsafe { &*state.theme };

    match msg {
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as isize;
            let notify = ((wparam >> 16) & 0xFFFF) as u32;
            if notify == BN_CLICKED {
                if id == ID_OK {
                    state.result = Some(read_edit_text(state.edit));
                    state.done = true;
                } else if id == ID_CANCEL {
                    state.done = true;
                }
            }
            0
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as *mut c_void;
            // SAFETY: Valid paint DC.
            unsafe {
                SetTextColor(hdc, Palette::TEXT_PRIMARY);
                SetBkColor(hdc, Palette::INPUT_BG);
            }
            theme.brush_input as LRESULT
        }
        WM_CLOSE => {
            state.done = true;
            0
        }
        _ => {
            // SAFETY: Forward remaining messages.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn read_edit_text(hwnd_edit: HWND) -> String {
    // SAFETY: `hwnd_edit` is a valid edit control.
    let len = unsafe { GetWindowTextLengthW(hwnd_edit) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    // SAFETY: `buf` has capacity `len + 1`.
    let copied = unsafe { GetWindowTextW(hwnd_edit, buf.as_mut_ptr(), buf.len() as i32) };
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..copied as usize])
}

/// Centers a dialog cleanly inside the active monitor's work area (`rcWork`).
fn center_on_monitor(owner: HWND, w: i32, h: i32) -> (i32, i32) {
    // SAFETY: Querying monitor work area for `owner` with properly sized `MONITORINFO`.
    unsafe {
        let hmon = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_null() {
            let mut mi: MONITORINFO = mem::zeroed();
            mi.cbSize = mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) != 0 {
                let work = mi.rcWork;
                let x = work.left + ((work.right - work.left) - w) / 2;
                let y = work.top + ((work.bottom - work.top) - h) / 2;
                return (x.max(work.left + 12), y.max(work.top + 12));
            }
        }
    }
    center_over_owner(owner, w, h)
}

fn center_over_owner(owner: HWND, w: i32, h: i32) -> (i32, i32) {
    // SAFETY: `RECT` is a POD C struct.
    let mut rc: RECT = unsafe { mem::zeroed() };
    // SAFETY: Querying owner screen bounds.
    if unsafe { GetWindowRect(owner, &mut rc) } != 0 {
        let x = rc.left + ((rc.right - rc.left) - w) / 2;
        let y = rc.top + ((rc.bottom - rc.top) - h) / 2;
        return (x.max(20), y.max(20));
    }
    (200, 160)
}

/// Opens a native Win32 Save/Open File dialog for `.ini` configuration export/import.
fn pick_ini_file(owner: HWND, save: bool) -> Option<String> {
    let mut file_buf = [0u16; 1024];
    if save {
        let def = to_wide_null("rsearch-settings.ini");
        let n = def.len().min(file_buf.len());
        file_buf[..n].copy_from_slice(&def[..n]);
    }
    // Filter string must be double-null terminated.
    let mut filter: Vec<u16> = "RSearch Config (*.ini)\0*.ini\0Tất cả tệp (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let def_ext = to_wide_null("ini");
    let title = to_wide_null(if save {
        "Xuất cấu hình RSearch"
    } else {
        "Nhập cấu hình RSearch"
    });
    // SAFETY: `OPENFILENAMEW` is a POD C struct; all string pointers stay valid for the dialog call.
    let mut ofn: OPENFILENAMEW = unsafe { mem::zeroed() };
    ofn.lStructSize = mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_mut_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrDefExt = def_ext.as_ptr();
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = if save {
        OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR
    } else {
        OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR
    };

    // SAFETY: Calling standard Win32 common file dialog with valid `OPENFILENAMEW`.
    let ok = unsafe {
        if save {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        }
    };
    if ok == 0 {
        return None;
    }
    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    if len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&file_buf[..len]))
}

/// Opens a native Win32 folder picker (`SHBrowseForFolderW`) and returns the chosen path.
fn pick_folder(owner: HWND, title: &str) -> Option<String> {
    let title_w = to_wide_null(title);
    let mut display_buf = [0u16; 260];
    // SAFETY: `BROWSEINFOW` is a POD C struct; buffers stay valid for the synchronous call.
    let mut bi: BROWSEINFOW = unsafe { mem::zeroed() };
    bi.hwndOwner = owner;
    bi.pszDisplayName = display_buf.as_mut_ptr();
    bi.lpszTitle = title_w.as_ptr();
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;

    // SAFETY: `SHBrowseForFolderW` returns an owned PIDL freed via `CoTaskMemFree`.
    let pidl = unsafe { SHBrowseForFolderW(&mut bi) };
    if pidl.is_null() {
        return None;
    }
    let mut path_buf = [0u16; 1024];
    // SAFETY: `pidl` is non-null; `path_buf` has 1024 UTF-16 code units; PIDL freed right after.
    let ok = unsafe {
        let res = SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr());
        CoTaskMemFree(pidl.cast::<c_void>());
        res
    };
    if ok == 0 {
        return None;
    }
    let len = path_buf.iter().position(|&c| c == 0).unwrap_or(path_buf.len());
    if len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&path_buf[..len]))
}
