use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};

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

/// Paint Japanese/Korean stationery paper ruling or dot grid behind the note canvas.
pub fn paint_paper_background(
    painter: &egui::Painter,
    rect: Rect,
    paper: PaperType,
    opacity: PaperOpacity,
    theme: &ThemePalette,
    line_height: f32,
    scroll_offset_y: f32,
) {
    if matches!(paper, PaperType::Blank) || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }

    let step = line_height.max(14.0);
    let color: Color32 = theme.grid_color(opacity);
    let clipped = painter.with_clip_rect(rect);

    match paper {
        PaperType::Blank => {}
        PaperType::Lines => {
            let stroke = Stroke::new(1.0_f32, color);
            for y in repeating_positions(rect.top(), rect.bottom(), step, scroll_offset_y) {
                let snapped_y = y.round() + 0.5;
                clipped.line_segment(
                    [Pos2::new(rect.left(), snapped_y), Pos2::new(rect.right(), snapped_y)],
                    stroke,
                );
            }
        }
        PaperType::Dots => {
            let ys = repeating_positions(rect.top(), rect.bottom(), step, scroll_offset_y);
            let xs = repeating_positions(rect.left(), rect.right(), step, 0.0);
            let radius = 1.25;
            for &y in &ys {
                for &x in &xs {
                    clipped.circle_filled(Pos2::new(x, y), radius, color);
                }
            }
        }
        PaperType::SmallGrid => {
            paint_square_grid(&clipped, rect, step * 0.75, scroll_offset_y, color);
        }
        PaperType::LargeGrid => {
            paint_square_grid(&clipped, rect, step * 1.5, scroll_offset_y, color);
        }
    }
}

fn paint_square_grid(
    painter: &egui::Painter,
    rect: Rect,
    spacing: f32,
    scroll_offset_y: f32,
    color: Color32,
) {
    let stroke = Stroke::new(1.0_f32, color);
    for y in repeating_positions(rect.top(), rect.bottom(), spacing, scroll_offset_y) {
        let snapped_y = y.round() + 0.5;
        painter.line_segment(
            [Pos2::new(rect.left(), snapped_y), Pos2::new(rect.right(), snapped_y)],
            stroke,
        );
    }
    for x in repeating_positions(rect.left(), rect.right(), spacing, 0.0) {
        let snapped_x = x.round() + 0.5;
        painter.line_segment(
            [Pos2::new(snapped_x, rect.top()), Pos2::new(snapped_x, rect.bottom())],
            stroke,
        );
    }
}

/// Helper to compute consistent stationery line spacing from font size.
pub fn paper_line_height(font_px: f32) -> f32 {
    (font_px * 1.48).max(16.0)
}

/// Draw a subtle hairline divider matching the theme.
pub fn paint_hairline(painter: &egui::Painter, from: Pos2, to: Pos2, color: Color32) {
    let _ = Vec2::ZERO;
    painter.line_segment([from, to], Stroke::new(1.0_f32, color));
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
