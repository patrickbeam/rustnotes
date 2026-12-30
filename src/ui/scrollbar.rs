use rune::{col, el, Color, El, Live, ScrollPos};

use crate::ui::theme::{hex_to_color, ThemePalette};

/// Compute scrollbar `(track_rect, thumb_rect, visible)` inside a viewport.
pub fn compute_vertical_scrollbar_metrics(
    vp_w: f32,
    vp_h: f32,
    max_y: f32,
    offset_y: f32,
) -> ([f32; 4], [f32; 4], bool) {
    if max_y <= 1.0 || vp_h <= 20.0 || vp_w <= 12.0 {
        return ([0.0; 4], [0.0; 4], false);
    }
    let pad_v = 4.0_f32;
    let bar_w = 5.0_f32;
    let bar_x = (vp_w - bar_w - 3.0).max(0.0);
    let track_h = (vp_h - pad_v * 2.0).max(16.0);
    let total_h = vp_h + max_y;
    let min_thumb = 24.0_f32.min(track_h);
    let thumb_h = ((vp_h / total_h) * track_h).clamp(min_thumb, track_h);
    let frac = (offset_y / max_y).clamp(0.0, 1.0);
    let thumb_y = pad_v + frac * (track_h - thumb_h);
    (
        [bar_x, pad_v, bar_w, track_h],
        [bar_x, thumb_y, bar_w, thumb_h],
        true,
    )
}

/// Compute scrollbar `(track_rect, thumb_rect, visible)` from a Rune [`ScrollPos`].
pub fn compute_vertical_scrollbar_geometry(pos: ScrollPos) -> ([f32; 4], [f32; 4], bool) {
    let vp_w = pos.drawn[0].max(pos.viewport[0]);
    let vp_h = pos.drawn[1].max(pos.viewport[1]);
    compute_vertical_scrollbar_metrics(vp_w, vp_h, pos.max[1], pos.offset[1])
}

/// Theme-aware `(thumb_color, track_color)` for vertical scrollbar overlays.
pub fn scrollbar_colors_for_theme(theme: &ThemePalette) -> (Color, Color) {
    let fg = hex_to_color(&theme.type_main);
    if theme.is_dark_theme {
        (fg.alpha(0.42), Color::srgba_u8(255, 255, 255, 20))
    } else {
        (fg.alpha(0.38), Color::srgba_u8(0, 0, 0, 18))
    }
}

/// Wrap a vertical scroll container with a subtle, passive right-edge scrollbar track & thumb
/// driven by `on_scroll_offset` (`Live::snap`, zero idle animation frames) and optional edge fade.
pub fn with_vertical_scrollbar(
    key_prefix: &str,
    mut scroll_el: El,
    thumb_color: Color,
    track_color: Color,
    edge_fade_px: f32,
) -> El {
    let track_rect = Live::new([0.0_f32; 4]);
    let thumb_rect = Live::new([0.0_f32; 4]);
    let visible = Live::new(0.0_f32);

    let track_w = track_rect.clone();
    let thumb_w = thumb_rect.clone();
    let vis_w = visible.clone();

    if edge_fade_px > 0.0 {
        scroll_el = scroll_el.scroll_edge_fade(edge_fade_px);
    }
    scroll_el = scroll_el.chain_scroll_offset(move |pos: ScrollPos| {
        let (tr, th, show) = compute_vertical_scrollbar_geometry(pos);
        track_w.snap(tr);
        thumb_w.snap(th);
        vis_w.snap(if show { 1.0 } else { 0.0 });
    });

    col()
        .key(format!("{key_prefix}-sb-wrap"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(scroll_el)
        .child(
            el()
                .key(format!("{key_prefix}-sb-track"))
                .absolute(0.0, 0.0)
                .live_rect(&track_rect)
                .live_opacity(&visible)
                .radius(3.0)
                .fill(track_color),
        )
        .child(
            el()
                .key(format!("{key_prefix}-sb-thumb"))
                .absolute(0.0, 0.0)
                .live_rect(&thumb_rect)
                .live_opacity(&visible)
                .radius(3.0)
                .fill(thumb_color),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollbar_hides_when_content_fits_and_tracks_position_when_overflowing() {
        let (_, _, show_fit) = compute_vertical_scrollbar_metrics(400.0, 300.0, 0.0, 0.0);
        assert!(!show_fit);

        let (track, thumb_top, show_top) =
            compute_vertical_scrollbar_metrics(400.0, 200.0, 600.0, 0.0);
        assert!(show_top);
        assert_eq!(track[2], 5.0);
        assert!((track[0] - 392.0).abs() < 0.01);
        assert!((thumb_top[1] - 4.0).abs() < 0.01);
        assert!(thumb_top[3] >= 24.0 && thumb_top[3] < track[3]);

        let (_, thumb_bot, show_bot) =
            compute_vertical_scrollbar_metrics(400.0, 200.0, 600.0, 600.0);
        assert!(show_bot);
        assert!(((thumb_bot[1] + thumb_bot[3]) - (track[1] + track[3])).abs() < 0.5);
    }
}
