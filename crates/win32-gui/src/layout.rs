/// Axis-aligned pixel rectangle `(x, y, width, height)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoxRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl BoxRect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(self) -> i32 {
        self.x + self.w
    }

    pub const fn bottom(self) -> i32 {
        self.y + self.h
    }
}

pub const DEFAULT_COL_WEIGHTS: [u16; 4] = [340, 440, 95, 125];
pub const MAX_VISIBLE_FLOW_ROWS: usize = 8;

/// Layout flags controlling the Flow Launcher floating palette geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutFlags {
    pub show_filters: bool,
    pub show_preview: bool,
    pub show_status_bar: bool,
    pub show_settings_btn: bool,
    pub expanded: bool,
    pub visible_rows: usize,
    pub max_rows: usize,
    pub icon_size: i32,
    pub search_width: i32,
    pub preview_width: i32,
}

impl Default for LayoutFlags {
    fn default() -> Self {
        Self {
            show_filters: true,
            show_preview: false,
            show_status_bar: true,
            show_settings_btn: false,
            expanded: false,
            visible_rows: 0,
            max_rows: MAX_VISIBLE_FLOW_ROWS,
            icon_size: 28,
            search_width: 740,
            preview_width: 0,
        }
    }
}

/// Flow Launcher-inspired floating command palette geometry:
/// - Compact 60px hero search bar when idle
/// - Smoothly expands downward for up to 8 rich 2-line result rows + optional Preview drawer
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiLayout {
    pub total_w: i32,
    pub total_h: i32,
    pub search_band: BoxRect,
    pub search_icon: BoxRect,
    pub search_edit: BoxRect,
    pub clear_btn: BoxRect,
    pub drive_btn: BoxRect,
    pub settings_btn: BoxRect,
    pub filter_band: BoxRect,
    pub cat_tabs: [BoxRect; 8],
    pub match_badge: BoxRect,
    pub results_area: BoxRect,
    pub row_height: i32,
    pub preview_pane: BoxRect,
    pub footer_band: BoxRect,
}

const CAT_BASE_WIDTHS: [i32; 8] = [48, 60, 56, 62, 46, 62, 54, 62];

#[inline]
pub fn scale_px(base: i32, dpi: u32) -> i32 {
    let eff_dpi = dpi.clamp(96, 384) as i64;
    ((base as i64 * eff_dpi + 48) / 96) as i32
}

/// Computes exact Flow Launcher floating window dimensions & sub-regions for `(dpi, flags)`.
pub fn compute_flow_layout(dpi: u32, flags: LayoutFlags) -> UiLayout {
    let show_preview = flags.expanded && flags.show_preview;
    let base_search_w = flags.search_width.clamp(480, 1440);
    // Keep search bar width constant when Preview is enabled (split cleanly inside `total_w`
    // like Spotlight / Raycast instead of stretching the window sideways).
    let total_w = scale_px(base_search_w, dpi);

    // Band 0: Full 54px minimalist search bar (no Settings gear — open via `/cài đặt` or `Ctrl+P`)
    let search_h = scale_px(54, dpi);
    let search_band = BoxRect::new(0, 0, total_w, search_h);
    let search_icon = BoxRect::new(scale_px(14, dpi), 0, scale_px(28, dpi), search_h);

    let pad_r = scale_px(12, dpi);
    let btn_h = scale_px(28, dpi);
    let btn_y = (search_h - btn_h) / 2;

    let settings_btn = if flags.show_settings_btn {
        let settings_w = scale_px(30, dpi);
        BoxRect::new(total_w - pad_r - settings_w, btn_y, settings_w, btn_h)
    } else {
        BoxRect::new(0, 0, 0, 0)
    };

    let drive_w = scale_px(60, dpi);
    let drive_right = if flags.show_settings_btn {
        settings_btn.x - scale_px(6, dpi)
    } else {
        total_w - pad_r
    };
    let drive_btn = BoxRect::new(drive_right - drive_w, btn_y, drive_w, btn_h);

    let clear_w = scale_px(26, dpi);
    let clear_btn = BoxRect::new(
        drive_btn.x - scale_px(4, dpi) - clear_w,
        btn_y,
        clear_w,
        btn_h,
    );

    let edit_x = search_icon.right() + scale_px(4, dpi);
    let edit_h = scale_px(24, dpi);
    let edit_y = (search_h - edit_h) / 2;
    let edit_w = (clear_btn.x - scale_px(6, dpi) - edit_x).max(scale_px(120, dpi));
    let search_edit = BoxRect::new(edit_x, edit_y, edit_w, edit_h);

    // Band 1: Optional compact category filter strip (only when expanded)
    let filter_h = if flags.expanded && flags.show_filters {
        scale_px(32, dpi)
    } else {
        0
    };
    let filter_band = BoxRect::new(0, search_band.bottom(), total_w, filter_h);

    let mut cx = scale_px(14, dpi);
    let mut cat_tabs = [BoxRect::new(0, 0, 0, 0); 8];
    for i in 0..8 {
        let tw = scale_px(CAT_BASE_WIDTHS[i], dpi);
        cat_tabs[i] = BoxRect::new(cx, filter_band.y, tw, filter_h);
        cx += tw + scale_px(2, dpi);
    }
    let match_x = cx + scale_px(6, dpi);
    let match_badge = BoxRect::new(
        match_x,
        filter_band.y,
        if filter_h > 0 {
            (total_w - scale_px(14, dpi) - match_x).max(0)
        } else {
            0
        },
        filter_h,
    );

    // Band 2: Rich 2-line virtual result rows + optional right Preview Drawer
    let base_row_h = (flags.icon_size.clamp(16, 44) + 22).max(46);
    let row_height = scale_px(base_row_h, dpi);
    let pad_y = scale_px(6, dpi);
    let cap_rows = flags.max_rows.clamp(4, 20);
    let vis_rows = if flags.expanded {
        flags.visible_rows.clamp(1, cap_rows)
    } else {
        0
    };
    let content_h = if flags.expanded {
        let rows_h = (vis_rows as i32) * row_height + pad_y * 2;
        if show_preview {
            rows_h.max(scale_px(320, dpi))
        } else {
            rows_h
        }
    } else {
        0
    };

    let preview_w = if show_preview {
        let min_list_w = scale_px(260, dpi);
        let min_pw = scale_px(180, dpi);
        let max_pw = (total_w - min_list_w).max(min_pw);
        if flags.preview_width > 0 {
            scale_px(flags.preview_width, dpi).clamp(min_pw, max_pw)
        } else {
            let ideal = ((total_w as f32) * 0.38).round() as i32;
            ideal.clamp(scale_px(220, dpi), scale_px(360, dpi)).min(max_pw)
        }
    } else {
        0
    };
    let list_w = total_w - preview_w;
    let results_area = BoxRect::new(0, filter_band.bottom(), list_w, content_h);
    let preview_pane = BoxRect::new(list_w, filter_band.bottom(), preview_w, content_h);

    // Band 3: Minimal 26px footer (only when expanded & enabled)
    let footer_h = if flags.expanded && flags.show_status_bar {
        scale_px(26, dpi)
    } else {
        0
    };
    let footer_band = BoxRect::new(0, results_area.bottom(), total_w, footer_h);
    let total_h = footer_band.bottom();

    UiLayout {
        total_w,
        total_h,
        search_band,
        search_icon,
        search_edit,
        clear_btn,
        drive_btn,
        settings_btn,
        filter_band,
        cat_tabs,
        match_badge,
        results_area,
        row_height,
        preview_pane,
        footer_band,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_flow_layout_compact_and_expanded() {
        let compact = compute_flow_layout(96, LayoutFlags::default());
        assert_eq!(compact.total_w, 740);
        assert_eq!(compact.total_h, 54);
        assert!(compact.search_edit.right() < compact.clear_btn.x);
        assert!(compact.clear_btn.right() < compact.drive_btn.x);
        assert_eq!(compact.settings_btn.w, 0);

        let expanded = compute_flow_layout(
            144,
            LayoutFlags {
                show_filters: true,
                show_preview: true,
                show_status_bar: true,
                show_settings_btn: true,
                expanded: true,
                visible_rows: 6,
                max_rows: MAX_VISIBLE_FLOW_ROWS,
                icon_size: 28,
                search_width: 800,
                preview_width: 0,
            },
        );
        assert!(expanded.total_h > compact.total_h);
        assert_eq!(expanded.total_w, scale_px(800, 144));
        assert_eq!(expanded.results_area.right(), expanded.preview_pane.x);
        assert_eq!(expanded.results_area.bottom(), expanded.footer_band.y);
    }
}
