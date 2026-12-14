use std::ffi::c_void;
use std::mem;
use std::ptr;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC,
    DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect, LineTo, MoveToEx, RoundRect,
    ScreenToClient, SelectObject, SetBkMode, SetTextColor, DT_CALCRECT, DT_LEFT, DT_NOPREFIX,
    DT_RIGHT, DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ChildWindowFromPoint, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, LoadCursorW,
    PostMessageW, RegisterClassExW, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    CS_DROPSHADOW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, IDC_ARROW, MSG, SM_CXSCREEN,
    SM_CYSCREEN, SW_SHOWNOACTIVATE, WM_ACTIVATEAPP, WM_CANCELMODE, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::layout::scale_px;
use crate::shell::to_wide_null;
use crate::theme::{rgb, ThemeResources};

/// Single entry inside a [`FluentMenu`].
pub struct FluentMenuItem {
    pub id: usize,
    pub label: String,
    pub shortcut: String,
    pub checked: bool,
    pub is_sep: bool,
    pub danger: bool,
}

impl FluentMenuItem {
    pub fn item(id: usize, label: impl Into<String>, shortcut: impl Into<String>, checked: bool) -> Self {
        Self {
            id,
            label: label.into(),
            shortcut: shortcut.into(),
            checked,
            is_sep: false,
            danger: false,
        }
    }

    pub fn danger(id: usize, label: impl Into<String>, shortcut: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            shortcut: shortcut.into(),
            checked: false,
            is_sep: false,
            danger: true,
        }
    }

    pub fn separator() -> Self {
        Self {
            id: 0,
            label: String::new(),
            shortcut: String::new(),
            checked: false,
            is_sep: true,
            danger: false,
        }
    }
}

struct FluentMenuState<'a> {
    items: &'a [FluentMenuItem],
    row_rects: Vec<RECT>,
    hover_idx: Option<usize>,
    selected_id: usize,
    dismiss_click_screen: Option<POINT>,
    done: bool,
    dpi: u32,
    width: i32,
    height: i32,
    theme: &'a ThemeResources,
}

/// Shows a Windows 11 Fluent Dark rounded popup menu at screen coordinates `(screen_x, screen_y)`
/// and returns the chosen command ID (or `0` if dismissed).
///
/// If the user dismisses the menu by left-clicking directly on another chrome control of `owner`
/// (outside `trigger_rect_client`), that click is re-posted to `owner` so switching menus takes 1 click.
pub fn show_fluent_menu(
    owner: HWND,
    hinstance: HINSTANCE,
    screen_x: i32,
    screen_y: i32,
    dpi: u32,
    theme: &ThemeResources,
    items: &[FluentMenuItem],
    trigger_rect_client: Option<RECT>,
) -> usize {
    if items.is_empty() {
        return 0;
    }

    let class_name = to_wide_null("RSearchFluentPopupMenu");
    // SAFETY: `WNDCLASSEXW` is a POD C struct; registering is idempotent.
    let mut wc: WNDCLASSEXW = unsafe { mem::zeroed() };
    wc.cbSize = mem::size_of::<WNDCLASSEXW>() as u32;
    wc.style = CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW;
    wc.lpfnWndProc = Some(fluent_menu_wnd_proc);
    wc.hInstance = hinstance;
    // SAFETY: Standard arrow cursor.
    wc.hCursor = unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) };
    wc.lpszClassName = class_name.as_ptr();
    // SAFETY: Registering popup menu window class.
    unsafe {
        RegisterClassExW(&wc);
    }

    let pad_y = scale_px(5, dpi);
    let pad_x = scale_px(5, dpi);
    let item_h = scale_px(28, dpi);
    let sep_h = scale_px(9, dpi);

    // Measure ideal width from longest label + shortcut.
    let max_label_chars = items
        .iter()
        .filter(|i| !i.is_sep)
        .map(|i| i.label.chars().count())
        .max()
        .unwrap_or(12);
    let max_short_chars = items
        .iter()
        .filter(|i| !i.is_sep)
        .map(|i| i.shortcut.chars().count())
        .max()
        .unwrap_or(0);

    let est_w = scale_px(
        (48 + (max_label_chars as i32) * 7 + if max_short_chars > 0 { 24 + (max_short_chars as i32) * 7 } else { 12 })
            .clamp(170, 320),
        dpi,
    );

    let mut y = pad_y;
    let mut row_rects = Vec::with_capacity(items.len());
    for item in items {
        let h = if item.is_sep { sep_h } else { item_h };
        row_rects.push(RECT {
            left: pad_x,
            top: y,
            right: est_w - pad_x,
            bottom: y + h,
        });
        y += h;
    }
    let total_h = y + pad_y;

    // Clamp menu inside primary screen bounds so it never overflows off-screen.
    // SAFETY: `GetSystemMetrics` queries primary screen dimensions.
    let (scr_w, scr_h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let x = screen_x.min((scr_w - est_w - 8).max(4)).max(4);
    let y_pos = if screen_y + total_h > scr_h - 8 {
        (screen_y - total_h).max(4)
    } else {
        screen_y.max(4)
    };

    // SAFETY: Creating borderless topmost Fluent popup window.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            ptr::null(),
            WS_POPUP,
            x,
            y_pos,
            est_w,
            total_h,
            owner,
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return 0;
    }

    // Apply Windows 11 native rounded corners and subtle border via DWM.
    let corner_pref: u32 = DWMWCP_ROUND as u32;
    let border_col = rgb(58, 58, 58);
    // SAFETY: `hwnd` is a valid popup window; DWM attributes use 4-byte stack values.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            ptr::addr_of!(corner_pref).cast::<c_void>(),
            mem::size_of::<u32>() as u32,
        );
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            ptr::addr_of!(border_col).cast::<c_void>(),
            mem::size_of::<u32>() as u32,
        );
    }

    let mut state = FluentMenuState {
        items,
        row_rects,
        hover_idx: None,
        selected_id: 0,
        dismiss_click_screen: None,
        done: false,
        dpi,
        width: est_w,
        height: total_h,
        theme,
    };

    // SAFETY: `state` lives on stack for the entire popup modal loop and is detached before returning.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr::addr_of_mut!(state) as isize);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetCapture(hwnd);

        let mut msg: MSG = mem::zeroed();
        while !state.done && GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            if msg.message == WM_KEYDOWN {
                match msg.wParam as u16 {
                    VK_ESCAPE => {
                        state.done = true;
                        break;
                    }
                    VK_RETURN => {
                        if let Some(i) = state.hover_idx {
                            if !state.items[i].is_sep {
                                state.selected_id = state.items[i].id;
                            }
                        }
                        state.done = true;
                        break;
                    }
                    VK_DOWN => {
                        state.hover_idx = next_selectable(state.items, state.hover_idx, true);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        continue;
                    }
                    VK_UP => {
                        state.hover_idx = next_selectable(state.items, state.hover_idx, false);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        continue;
                    }
                    _ => {}
                }
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if GetCapture() != hwnd && !state.done {
                state.done = true;
            }
        }

        if GetCapture() == hwnd {
            ReleaseCapture();
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        DestroyWindow(hwnd);

        // Forward left-click on another toolbar/chrome item directly to `owner` for 1-click switching.
        if state.selected_id == 0 {
            if let Some(mut pt) = state.dismiss_click_screen {
                if ScreenToClient(owner, &mut pt) != 0 {
                    let mut owner_rc: RECT = mem::zeroed();
                    if GetClientRect(owner, &mut owner_rc) != 0
                        && pt.x >= owner_rc.left
                        && pt.x < owner_rc.right
                        && pt.y >= owner_rc.top
                        && pt.y < owner_rc.bottom
                    {
                        let hit_same_trigger = trigger_rect_client.is_some_and(|tr| {
                            pt.x >= tr.left && pt.x < tr.right && pt.y >= tr.top && pt.y < tr.bottom
                        });
                        if !hit_same_trigger && ChildWindowFromPoint(owner, pt) == owner {
                            let lp = (((pt.y as u16) as usize) << 16 | ((pt.x as u16) as usize))
                                as LPARAM;
                            PostMessageW(owner, WM_LBUTTONDOWN, 1, lp);
                        }
                    }
                }
            }
        }
    }

    state.selected_id
}

fn next_selectable(items: &[FluentMenuItem], cur: Option<usize>, down: bool) -> Option<usize> {
    let n = items.len();
    if n == 0 {
        return None;
    }
    let start = match cur {
        Some(i) => {
            if down {
                (i + 1) % n
            } else {
                (i + n - 1) % n
            }
        }
        None => {
            if down { 0 } else { n - 1 }
        }
    };
    for step in 0..n {
        let idx = if down {
            (start + step) % n
        } else {
            (start + n - step) % n
        };
        if !items[idx].is_sep {
            return Some(idx);
        }
    }
    None
}

fn hit_test_row(state: &FluentMenuState<'_>, x: i32, y: i32) -> Option<usize> {
    if x < 0 || y < 0 || x >= state.width || y >= state.height {
        return None;
    }
    for (i, rc) in state.row_rects.iter().enumerate() {
        if !state.items[i].is_sep && x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom {
            return Some(i);
        }
    }
    None
}

fn paint_fluent_menu(hwnd: HWND, state: &FluentMenuState<'_>) {
    // SAFETY: `PAINTSTRUCT` is a POD C struct.
    let mut ps: PAINTSTRUCT = unsafe { mem::zeroed() };
    // SAFETY: Standard `BeginPaint`/`EndPaint` pair on `hwnd`.
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.is_null() {
        return;
    }

    let w = state.width;
    let h = state.height;
    let dpi = state.dpi;
    let theme = state.theme;

    // SAFETY: Double-buffered GDI paint; all temporary brushes/bitmaps cleaned up before `EndPaint`.
    unsafe {
        let mem_dc = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old_bmp = SelectObject(mem_dc, bmp);

        let bg_brush = CreateSolidBrush(if theme.is_light {
            rgb(249, 249, 251)
        } else {
            rgb(36, 36, 36)
        });
        let hover_brush = CreateSolidBrush(if theme.is_light {
            rgb(232, 236, 244)
        } else {
            rgb(52, 52, 52)
        });
        let full_rc = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        FillRect(mem_dc, &full_rc, bg_brush);

        SetBkMode(mem_dc, TRANSPARENT as i32);
        let radius = scale_px(5, dpi);
        let check_gutter = scale_px(26, dpi);
        let right_pad = scale_px(10, dpi);

        for (i, item) in state.items.iter().enumerate() {
            let rc = state.row_rects[i];
            if item.is_sep {
                let mid_y = (rc.top + rc.bottom) / 2;
                let old_pen = SelectObject(mem_dc, theme.pen_border);
                MoveToEx(mem_dc, rc.left + scale_px(6, dpi), mid_y, ptr::null_mut());
                LineTo(mem_dc, rc.right - scale_px(6, dpi), mid_y);
                SelectObject(mem_dc, old_pen);
                continue;
            }

            let hovered = state.hover_idx == Some(i);
            if hovered {
                let ob = SelectObject(mem_dc, hover_brush);
                let op = SelectObject(mem_dc, theme.pen_border);
                RoundRect(mem_dc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
                SelectObject(mem_dc, ob);
                SelectObject(mem_dc, op);
            }

            if item.checked {
                let old_f = SelectObject(mem_dc, theme.font_ui_semibold);
                SetTextColor(mem_dc, theme.accent_color);
                let mut chk_rc = RECT {
                    left: rc.left + scale_px(4, dpi),
                    top: rc.top,
                    right: rc.left + check_gutter,
                    bottom: rc.bottom,
                };
                let chk_w = to_wide_null("✓");
                DrawTextW(
                    mem_dc,
                    chk_w.as_ptr(),
                    (chk_w.len().saturating_sub(1)) as i32,
                    &mut chk_rc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(mem_dc, old_f);
            }

            let mut short_w = 0;
            if !item.shortcut.is_empty() {
                let old_f = SelectObject(mem_dc, theme.font_small);
                let sw = to_wide_null(&item.shortcut);
                let mut calc = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                DrawTextW(
                    mem_dc,
                    sw.as_ptr(),
                    (sw.len().saturating_sub(1)) as i32,
                    &mut calc,
                    DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
                );
                short_w = calc.right + scale_px(12, dpi);
                let mut src = RECT {
                    left: (rc.right - right_pad - short_w).max(rc.left + check_gutter),
                    top: rc.top,
                    right: rc.right - right_pad,
                    bottom: rc.bottom,
                };
                SetTextColor(mem_dc, theme.col_text_muted);
                DrawTextW(
                    mem_dc,
                    sw.as_ptr(),
                    (sw.len().saturating_sub(1)) as i32,
                    &mut src,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(mem_dc, old_f);
            }

            let old_f = SelectObject(mem_dc, theme.font_small);
            SetTextColor(
                mem_dc,
                if item.danger {
                    rgb(248, 113, 113) // soft Fluent rose for destructive actions
                } else if hovered || item.checked {
                    theme.col_text_primary
                } else {
                    theme.col_text_secondary
                },
            );
            let mut lrc = RECT {
                left: rc.left + check_gutter,
                top: rc.top,
                right: (rc.right - right_pad - short_w).max(rc.left + check_gutter + 20),
                bottom: rc.bottom,
            };
            let lw = to_wide_null(&item.label);
            DrawTextW(
                mem_dc,
                lw.as_ptr(),
                (lw.len().saturating_sub(1)) as i32,
                &mut lrc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(mem_dc, old_f);
        }

        BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        DeleteObject(bg_brush);
        DeleteObject(hover_brush);
        SelectObject(mem_dc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(mem_dc);
        EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn fluent_menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` points to stack-owned `FluentMenuState` while modal loop runs.
    let ptr_state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut FluentMenuState<'_> };
    if ptr_state.is_null() {
        // SAFETY: Default proc fallback.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: Exclusively accessed on the UI thread.
    let state = unsafe { &mut *ptr_state };

    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_fluent_menu(hwnd, state);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let next = hit_test_row(state, x, y);
            if next != state.hover_idx {
                state.hover_idx = next;
                // SAFETY: Triggering repaint of menu hover state.
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if x < 0 || y < 0 || x >= state.width || y >= state.height {
                if msg == WM_LBUTTONDOWN {
                    // SAFETY: Querying cursor screen position to allow 1-click menu switching.
                    let mut pt: POINT = unsafe { mem::zeroed() };
                    // SAFETY: `pt` is writable.
                    if unsafe { GetCursorPos(&mut pt) } != 0 {
                        state.dismiss_click_screen = Some(pt);
                    }
                }
                state.done = true;
            }
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            // Only select & close when releasing inside a menu row; ignore the initial mouse-up
            // from the trigger button click that opened this popup outside its bounds.
            if let Some(idx) = hit_test_row(state, x, y) {
                state.selected_id = state.items[idx].id;
                state.done = true;
            }
            0
        }
        WM_CANCELMODE | WM_ACTIVATEAPP => {
            state.done = true;
            0
        }
        _ => {
            // SAFETY: Forward remaining messages.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
