use rune::{canvas_with, el, Color, El, LineCap, Shape};

use crate::domain::{PaperOpacity, PaperType};
use crate::ui::theme::ThemePalette;

/// Compute repeating stationery line coordinates in `[min_pos, max_pos]`
/// aligned to `spacing` and shifted by `-scroll_offset`.
pub fn repeating_positions(
    min_pos: f32,
    max_pos: f32,
    spacing: f32,
    scroll_offset: f32,
) -> Vec<f32> {
    if spacing <= 1.0 || max_pos <= min_pos {
        return Vec::new();
    }
    let phase = scroll_offset.rem_euclid(spacing);
    let mut pos = min_pos + (spacing - phase);
    if (pos - min_pos) > spacing {
        pos -= spacing;
    }
    let mut out = Vec::new();
    let max_count = ((max_pos - min_pos) / spacing).ceil() as usize + 2;
    let mut count = 0;
    while pos <= max_pos && count < max_count {
        if pos >= min_pos {
            out.push(pos);
        }
        pos += spacing;
        count += 1;
    }
    out
}

/// Build a Rune vector canvas painting Japanese/Korean stationery paper ruling or dot grid.
pub fn paper_canvas(
    key: &str,
    paper: PaperType,
    opacity: PaperOpacity,
    theme: &ThemePalette,
    line_height: f32,
    scroll_offset_y: f32,
) -> El {
    if matches!(paper, PaperType::Blank) {
        return el().key(key).w_full().h_full();
    }
    let step = line_height.max(14.0);
    let color = theme.grid_color(opacity);
    canvas_with(move |[w, h], _scale| build_paper_shape(w, h, paper, step, scroll_offset_y, color))
        .key(key)
        .w_full()
        .h_full()
}

fn build_paper_shape(
    w: f32,
    h: f32,
    paper: PaperType,
    step: f32,
    scroll_offset_y: f32,
    color: Color,
) -> Shape {
    if w <= 0.0 || h <= 0.0 {
        return Shape::new();
    }
    let mut shape = Shape::new();
    match paper {
        PaperType::Blank => {}
        PaperType::Lines => {
            for y in repeating_positions(0.0, h, step, scroll_offset_y) {
                let sy = y.round() + 0.5;
                shape = shape.line([0.0, sy], [w, sy], 1.0, LineCap::Butt, color);
            }
        }
        PaperType::Dots => {
            let ys = repeating_positions(0.0, h, step, scroll_offset_y);
            let xs = repeating_positions(0.0, w, step, 0.0);
            let r = 1.25;
            for &y in &ys {
                for &x in &xs {
                    shape = shape.rounded_rect([x - r, y - r, r * 2.0, r * 2.0], r, color);
                }
            }
        }
        PaperType::SmallGrid => {
            shape = build_square_grid(w, h, step * 0.75, scroll_offset_y, color);
        }
        PaperType::LargeGrid => {
            shape = build_square_grid(w, h, step * 1.5, scroll_offset_y, color);
        }
    }
    shape
}

fn build_square_grid(w: f32, h: f32, spacing: f32, scroll_offset_y: f32, color: Color) -> Shape {
    let mut shape = Shape::new();
    for y in repeating_positions(0.0, h, spacing, scroll_offset_y) {
        let sy = y.round() + 0.5;
        shape = shape.line([0.0, sy], [w, sy], 1.0, LineCap::Butt, color);
    }
    for x in repeating_positions(0.0, w, spacing, 0.0) {
        let sx = x.round() + 0.5;
        shape = shape.line([sx, 0.0], [sx, h], 1.0, LineCap::Butt, color);
    }
    shape
}

/// Helper to compute consistent stationery line spacing from font size.
pub fn paper_line_height(font_px: f32) -> f32 {
    (font_px * 1.48).max(16.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeating_positions_tracks_spacing_and_scroll_offset() {
        let p0 = repeating_positions(0.0, 100.0, 25.0, 0.0);
        assert_eq!(p0, vec![25.0, 50.0, 75.0, 100.0]);

        let p_scrolled = repeating_positions(0.0, 100.0, 25.0, 10.0);
        assert_eq!(p_scrolled, vec![15.0, 40.0, 65.0, 90.0]);

        let p_wrap = repeating_positions(0.0, 100.0, 25.0, 35.0);
        assert_eq!(p_wrap, p_scrolled);
    }

    #[test]
    fn repeating_positions_handles_degenerate_bounds() {
        assert!(repeating_positions(10.0, 10.0, 20.0, 0.0).is_empty());
        assert!(repeating_positions(0.0, 100.0, 0.5, 0.0).is_empty());
    }
}
