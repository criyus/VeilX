use veil_core::{
    IslandState, LogicalSize, MonitorInfo, PillKind, DEFAULT_TOP_MARGIN_PX, MAX_TOP_MARGIN_PX,
};

/// Standard Windows 100% scale DPI.
pub const DEFAULT_DPI: u32 = 96;

/// Default vertical offset in logical pixels for the fixed external canvas HWND (`0` sits flush at `target.y`).
pub const DEFAULT_TOP_MARGIN_LOGICAL: u32 = 0;

/// Default visual vertical offset (in logical pixels) of the island shell inside the transparent fixed canvas.
/// Matches `AppearanceConfig::default().top_margin_px` (`3px`).
pub const ISLAND_TOP_OFFSET_LOGICAL: u32 = DEFAULT_TOP_MARGIN_PX as u32;

/// Standard logical width (in px at 96 DPI) for the `Collapsed` pill (`Minimal`, `Clock`, `Weather`).
pub const COLLAPSED_WIDTH_STANDARD_LOGICAL: u32 = 126;
/// Wide logical width (in px at 96 DPI) for the `Collapsed` pill when `ClockAndWeather` is active.
pub const COLLAPSED_WIDTH_WIDE_LOGICAL: u32 = 164;

/// Returns the logical width (`126px` or `164px`) for the `Collapsed` pill.
pub const fn collapsed_logical_width(wide: bool) -> u32 {
    if wide {
        COLLAPSED_WIDTH_WIDE_LOGICAL
    } else {
        COLLAPSED_WIDTH_STANDARD_LOGICAL
    }
}

/// Clamps a user-configured shell top margin in logical pixels to the safe range `0..=16`.
pub const fn clamp_top_margin_px(margin_px: u8) -> u8 {
    if margin_px > MAX_TOP_MARGIN_PX {
        MAX_TOP_MARGIN_PX
    } else {
        margin_px
    }
}

const COLLAPSED_TRIGGER_PADDING_LOGICAL: u32 = 8;
const EXPANDED_HYSTERESIS_PADDING_LOGICAL: u32 = 12;
const EXPANDED_CORNER_RADIUS_LOGICAL: u32 = 24;
const PILL_CORNER_RADIUS_LOGICAL: u32 = 18;
const DROP_ZONE_CORNER_RADIUS_LOGICAL: u32 = 20;
const GAME_STRIP_CORNER_RADIUS_LOGICAL: u32 = 10;

/// Win32 window style bitmask for `WS_CAPTION` (`0x00C0_0000`).
pub const STYLE_WS_CAPTION: u32 = 0x00C0_0000;
/// Win32 window style bitmask for `WS_THICKFRAME` (`0x0004_0000`).
pub const STYLE_WS_THICKFRAME: u32 = 0x0004_0000;

/// Axis-aligned rectangle in physical screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    /// Creates a new screen rectangle.
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Returns rectangle width in physical pixels (clamped at 0).
    pub const fn width(&self) -> i32 {
        let diff = self.right - self.left;
        if diff > 0 {
            diff
        } else {
            0
        }
    }

    /// Returns rectangle height in physical pixels (clamped at 0).
    pub const fn height(&self) -> i32 {
        let diff = self.bottom - self.top;
        if diff > 0 {
            diff
        } else {
            0
        }
    }

    /// Returns `true` if physical point `(x, y)` lies inside `[left, right) x [top, bottom)`.
    pub const fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// Scales a logical pixel measurement (defined at 96 DPI) to physical pixels at `dpi`.
pub fn scale_logical(logical_px: u32, dpi: u32) -> i32 {
    let effective_dpi = if dpi == 0 { DEFAULT_DPI } else { dpi };
    let scaled = (u64::from(logical_px) * u64::from(effective_dpi) + 48) / u64::from(DEFAULT_DPI);
    i32::try_from(scaled).unwrap_or(i32::MAX)
}

/// Computes the physical top-center overlay rectangle within `work_area`.
pub fn compute_top_center_rect(
    work_area: ScreenRect,
    logical_size: LogicalSize,
    dpi: u32,
    top_margin_logical: u32,
) -> ScreenRect {
    let phys_w = scale_logical(logical_size.width, dpi);
    let phys_h = scale_logical(logical_size.height, dpi);
    let top_margin = scale_logical(top_margin_logical, dpi);

    let left = work_area.left + (work_area.width() - phys_w) / 2;
    let top = work_area.top + top_margin;

    ScreenRect::new(left, top, left + phys_w, top + phys_h)
}

/// Converts a [`MonitorInfo`] virtual-desktop geometry into a physical [`ScreenRect`].
pub const fn monitor_info_bounds(target: &MonitorInfo) -> ScreenRect {
    ScreenRect::new(
        target.x,
        target.y,
        target.x.saturating_add(target.width),
        target.y.saturating_add(target.height),
    )
}

/// Computes the physical top-center canvas rectangle for a specific [`MonitorInfo`] using
/// its per-monitor `dpi_scale`:
/// - `canvas_phys_w = (logical_size.width as f32 * dpi_scale).round()`
/// - `canvas_phys_h = (logical_size.height as f32 * dpi_scale).round()`
/// - `X = target.x + (target.width - canvas_phys_w) / 2`
/// - `Y = target.y + scaled_top_margin` (`target.y` when `top_margin_logical == 0`)
pub fn compute_monitor_canvas_rect(
    target: &MonitorInfo,
    logical_size: LogicalSize,
    top_margin_logical: u32,
) -> ScreenRect {
    let dpi_scale = if target.dpi_scale.is_finite() && target.dpi_scale > 0.0 {
        target.dpi_scale.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let phys_w = (logical_size.width as f32 * dpi_scale).round() as i32;
    let phys_h = (logical_size.height as f32 * dpi_scale).round() as i32;
    let top_margin = (top_margin_logical as f32 * dpi_scale).round() as i32;

    let left = target.x + (target.width - phys_w) / 2;
    let top = target.y + top_margin;

    ScreenRect::new(left, top, left + phys_w, top + phys_h)
}

/// Computes the cursor hover trigger region in physical screen coordinates using
/// [`IslandState::logical_size`].
pub fn compute_hover_trigger_rect(
    work_area: ScreenRect,
    state: &IslandState,
    dpi: u32,
    top_margin_logical: u32,
) -> ScreenRect {
    compute_hover_trigger_rect_with_sizer(
        work_area,
        state,
        dpi,
        top_margin_logical,
        IslandState::logical_size,
    )
}

/// Computes the cursor hover trigger region using a custom state-to-logical-size mapper.
///
/// The trigger region always reaches `work_area.top` so slamming the pointer to the
/// top-center edge activates hover, and applies hysteresis when expanded so moving
/// inside the expanded card does not flicker `HoverLeave`.
pub fn compute_hover_trigger_rect_with_sizer<F>(
    work_area: ScreenRect,
    state: &IslandState,
    dpi: u32,
    top_margin_logical: u32,
    size_for_state: F,
) -> ScreenRect
where
    F: Fn(&IslandState) -> LogicalSize,
{
    let (base_size, padding_logical) = match state {
        IslandState::Expanded(_) | IslandState::DropZone => {
            (size_for_state(state), EXPANDED_HYSTERESIS_PADDING_LOGICAL)
        }
        IslandState::Pill(_) => (size_for_state(state), COLLAPSED_TRIGGER_PADDING_LOGICAL),
        IslandState::Collapsed | IslandState::GameStrip | IslandState::Hidden => (
            size_for_state(&IslandState::Collapsed),
            COLLAPSED_TRIGGER_PADDING_LOGICAL,
        ),
    };

    let overlay_rect = compute_top_center_rect(work_area, base_size, dpi, top_margin_logical);
    let pad = scale_logical(padding_logical, dpi);

    ScreenRect::new(
        overlay_rect.left - pad,
        work_area.top,
        overlay_rect.right + pad,
        overlay_rect.bottom + pad,
    )
}

/// Computes the physical corner radius in pixels for rendering and hit-testing.
pub fn corner_radius_px(state: &IslandState, width: i32, height: i32, dpi: u32) -> i32 {
    let max_radius = (width.min(height)) / 2;
    if max_radius <= 0 {
        return 0;
    }

    let desired = match state {
        IslandState::Collapsed => max_radius,
        IslandState::Pill(PillKind::AssistantAnswer) => scale_logical(22, dpi),
        IslandState::Pill(_) => scale_logical(PILL_CORNER_RADIUS_LOGICAL, dpi),
        IslandState::Expanded(_) => scale_logical(EXPANDED_CORNER_RADIUS_LOGICAL, dpi),
        IslandState::DropZone => scale_logical(DROP_ZONE_CORNER_RADIUS_LOGICAL, dpi),
        IslandState::GameStrip => scale_logical(GAME_STRIP_CORNER_RADIUS_LOGICAL, dpi),
        IslandState::Hidden => 0,
    };

    desired.clamp(0, max_radius)
}

/// Returns `true` when client-space point `(x, y)` lies inside the rounded rectangle.
pub fn is_point_in_rounded_rect(x: i32, y: i32, width: i32, height: i32, radius: i32) -> bool {
    if width <= 0 || height <= 0 || x < 0 || y < 0 || x >= width || y >= height {
        return false;
    }

    let r = radius.clamp(0, width.min(height) / 2);
    if r == 0 {
        return true;
    }

    let cx = if x < r {
        r
    } else if x >= width - r {
        width - r - 1
    } else {
        return true;
    };

    let cy = if y < r {
        r
    } else if y >= height - r {
        height - r - 1
    } else {
        return true;
    };

    let dx = i64::from(x - cx);
    let dy = i64::from(y - cy);
    let radius_i64 = i64::from(r);
    dx * dx + dy * dy <= radius_i64 * radius_i64
}

/// Determines whether a client-space cursor position belongs to an active interactive
/// region (`HTCLIENT`) or a passive region (`HTTRANSPARENT`) in `WM_NCHITTEST`.
pub fn is_interactive_hit(
    state: &IslandState,
    client_x: i32,
    client_y: i32,
    width: i32,
    height: i32,
    dpi: u32,
) -> bool {
    match state {
        // Hidden, Collapsed, and GameStrip are passive: clicks pass through to underlying windows
        // (especially fullscreen games in GameStrip) while hover handles expansion when appropriate.
        IslandState::Hidden | IslandState::Collapsed | IslandState::GameStrip => false,
        IslandState::Expanded(_) | IslandState::Pill(_) | IslandState::DropZone => {
            let radius = corner_radius_px(state, width, height, dpi);
            is_point_in_rounded_rect(client_x, client_y, width, height, radius)
        }
    }
}

/// Evaluates whether a foreground window rectangle covering `monitor_rect` represents
/// a borderless/exclusive fullscreen window rather than a standard decorated maximized window.
pub const fn is_fullscreen_rect(
    window_rect: ScreenRect,
    monitor_rect: ScreenRect,
    window_style: u32,
) -> bool {
    let covers_monitor = window_rect.left <= monitor_rect.left
        && window_rect.top <= monitor_rect.top
        && window_rect.right >= monitor_rect.right
        && window_rect.bottom >= monitor_rect.bottom;

    if !covers_monitor {
        return false;
    }

    let has_standard_chrome = (window_style & STYLE_WS_CAPTION) == STYLE_WS_CAPTION
        && (window_style & STYLE_WS_THICKFRAME) == STYLE_WS_THICKFRAME;

    !has_standard_chrome
}

#[cfg(test)]
mod tests {
    use veil_core::ActiveTab;

    use super::*;

    #[test]
    fn dpi_scaling_rounds_accurately() {
        assert_eq!(scale_logical(160, 96), 160);
        assert_eq!(scale_logical(32, 96), 32);
        assert_eq!(scale_logical(160, 144), 240);
        assert_eq!(scale_logical(420, 192), 840);
        assert_eq!(scale_logical(160, 0), 160);
    }

    #[test]
    fn top_center_positioning_centers_on_work_area() {
        let work = ScreenRect::new(0, 0, 1920, 1040);
        let collapsed = compute_top_center_rect(
            work,
            IslandState::Collapsed.logical_size(),
            96,
            DEFAULT_TOP_MARGIN_LOGICAL,
        );
        assert_eq!(collapsed, ScreenRect::new(880, 0, 1040, 32));

        let expanded = compute_top_center_rect(
            work,
            IslandState::Expanded(ActiveTab::Media).logical_size(),
            144,
            DEFAULT_TOP_MARGIN_LOGICAL,
        );
        // At 150% DPI: 420->630, 160->240, flush top margin 0; (1920 - 630)/2 = 645
        assert_eq!(expanded, ScreenRect::new(645, 0, 1275, 240));

        // Visual 3px logical top offset scales cleanly at 100% (3px) and 150% (5px) DPI.
        let collapsed_offset = compute_top_center_rect(
            work,
            IslandState::Collapsed.logical_size(),
            96,
            ISLAND_TOP_OFFSET_LOGICAL,
        );
        assert_eq!(collapsed_offset, ScreenRect::new(880, 3, 1040, 35));

        let expanded_offset = compute_top_center_rect(
            work,
            IslandState::Expanded(ActiveTab::Media).logical_size(),
            144,
            ISLAND_TOP_OFFSET_LOGICAL,
        );
        assert_eq!(expanded_offset, ScreenRect::new(645, 5, 1275, 245));
    }

    #[test]
    fn hit_test_returns_passive_for_collapsed_and_rounded_corners() {
        assert!(!is_interactive_hit(
            &IslandState::Collapsed,
            80,
            16,
            160,
            32,
            96
        ));

        let expanded = IslandState::Expanded(ActiveTab::Media);
        // Center of expanded card is interactive.
        assert!(is_interactive_hit(&expanded, 210, 80, 420, 160, 96));
        // Outer top-left corner pixel outside the 24px rounded arc is passive (HTTRANSPARENT).
        assert!(!is_interactive_hit(&expanded, 0, 0, 420, 160, 96));
        assert!(!is_interactive_hit(&expanded, 419, 159, 420, 160, 96));
    }

    #[test]
    fn fullscreen_rect_distinguishes_borderless_from_standard_window() {
        let monitor = ScreenRect::new(0, 0, 1920, 1080);
        let borderless_style = 0x8000_0000; // WS_POPUP
        assert!(is_fullscreen_rect(monitor, monitor, borderless_style));

        let standard_maximized_style = STYLE_WS_CAPTION | STYLE_WS_THICKFRAME;
        assert!(!is_fullscreen_rect(
            monitor,
            monitor,
            standard_maximized_style
        ));

        let partial = ScreenRect::new(0, 0, 1920, 1040);
        assert!(!is_fullscreen_rect(partial, monitor, borderless_style));
    }

    #[test]
    fn monitor_canvas_rect_handles_negative_coordinates_and_per_monitor_dpi() {
        let left_hidpi = MonitorInfo {
            device_name: r"\\.\DISPLAY2".to_owned(),
            label: "DISPLAY2 (2560×1440)".to_owned(),
            x: -2560,
            y: -120,
            width: 2560,
            height: 1440,
            dpi_scale: 1.5,
            is_primary: false,
        };
        let canvas = LogicalSize::new(500, 230);

        // At 150% DPI: 500 -> 750, 230 -> 345; left = -2560 + (2560 - 750)/2 = -1655
        let rect_zero_margin =
            compute_monitor_canvas_rect(&left_hidpi, canvas, DEFAULT_TOP_MARGIN_LOGICAL);
        assert_eq!(rect_zero_margin, ScreenRect::new(-1655, -120, -905, 225));

        // With 3 logical px offset at 150% DPI -> 5 physical px: top = -120 + 5 = -115
        let rect_with_offset =
            compute_monitor_canvas_rect(&left_hidpi, canvas, ISLAND_TOP_OFFSET_LOGICAL);
        assert_eq!(rect_with_offset, ScreenRect::new(-1655, -115, -905, 230));
    }
}
