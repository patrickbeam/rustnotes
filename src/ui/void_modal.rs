use eframe::egui::{
    self, Color32, CornerRadius, FontId, Frame, Key, Margin, Order, Pos2, Rect, RichText, Sense,
    Stroke, Vec2,
};

use crate::domain::{NoteId, VoidNote};
use crate::ui::pointer_pressed_outside;
use crate::ui::theme::ThemePalette;

#[derive(Clone, Debug, Default)]
pub struct VoidModalState {
    pub confirm_empty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoidModalAction {
    None,
    Restore(NoteId),
    Destroy(NoteId),
    EmptyAll,
}

pub fn render_void_modal(
    ctx: &egui::Context,
    void_notes: &[VoidNote],
    _theme: &ThemePalette,
    state: &mut VoidModalState,
    opened_this_frame: bool,
) -> (VoidModalAction, bool) {
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        state.confirm_empty = false;
        return (VoidModalAction::None, true);
    }

    let mut action = VoidModalAction::None;
    let mut closed = false;
    let screen = ctx.screen_rect();

    egui::Area::new(egui::Id::new("void_modal_backdrop"))
        .fixed_pos(screen.min)
        .order(Order::Middle)
        .show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            ui.painter()
                .rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha(135));
        });

    let modal_w = 470.0_f32.min((screen.width() - 32.0).max(300.0));
    let modal_h = 400.0_f32.min((screen.height() - 48.0).max(280.0));
    let fg_bright = Color32::from_rgb(232, 224, 240);
    let fg_mid = Color32::from_rgb(168, 152, 184);
    let fg_dim = Color32::from_rgb(112, 98, 128);
    let hairline = Color32::from_rgba_unmultiplied(170, 120, 200, 38);

    let panel_pos = Pos2::new(
        (screen.center().x - modal_w * 0.5).max(screen.left() + 8.0),
        (screen.center().y - modal_h * 0.5).max(screen.top() + 8.0),
    );
    let panel_resp = egui::Area::new(egui::Id::new("void_modal_panel"))
        .fixed_pos(panel_pos)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let (outer_rect, _) =
                ui.allocate_exact_size(Vec2::new(modal_w, modal_h), Sense::hover());

            // Paint cosmic pitch-black + swirling deep-purple nebula background
            let p = ui.painter_at(outer_rect);
            p.rect_filled(
                outer_rect,
                CornerRadius::same(14),
                Color32::from_rgb(6, 4, 10),
            );
            let center = outer_rect.center();
            let lobes = [
                (Vec2::new(-55.0, -25.0), 145.0, Color32::from_rgba_unmultiplied(92, 22, 118, 34)),
                (Vec2::new(62.0, -15.0), 135.0, Color32::from_rgba_unmultiplied(84, 18, 110, 30)),
                (Vec2::new(-25.0, 75.0), 155.0, Color32::from_rgba_unmultiplied(104, 24, 130, 36)),
                (Vec2::new(50.0, 68.0), 120.0, Color32::from_rgba_unmultiplied(74, 14, 98, 28)),
                (Vec2::new(0.0, 0.0), 92.0, Color32::from_rgba_unmultiplied(6, 4, 10, 185)),
            ];
            for (offset, radius, color) in lobes {
                p.circle_filled(center + offset, radius, color);
            }
            p.rect_stroke(
                outer_rect,
                CornerRadius::same(14),
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 24)),
                egui::StrokeKind::Inside,
            );

            // Top bar (44px)
            let top_rect = Rect::from_min_size(outer_rect.min, Vec2::new(modal_w, 44.0));
            p.line_segment(
                [top_rect.left_bottom(), top_rect.right_bottom()],
                Stroke::new(1.0_f32, hairline),
            );
            p.text(
                Pos2::new(top_rect.left() + 18.0, top_rect.center().y),
                egui::Align2::LEFT_CENTER,
                "T H E   V O I D",
                FontId::monospace(13.5),
                fg_bright,
            );
            let soul_label = if void_notes.len() == 1 {
                "1 lost soul".to_owned()
            } else {
                format!("{} lost souls", void_notes.len())
            };
            p.text(
                Pos2::new(top_rect.right() - 18.0, top_rect.center().y),
                egui::Align2::RIGHT_CENTER,
                soul_label,
                FontId::monospace(11.0),
                fg_dim,
            );

            // Center body
            let body_rect = Rect::from_min_max(
                Pos2::new(outer_rect.left() + 16.0, top_rect.bottom() + 10.0),
                Pos2::new(outer_rect.right() - 16.0, outer_rect.bottom() - 52.0),
            );
            let mut body_ui = ui.new_child(egui::UiBuilder::new().max_rect(body_rect));
            if void_notes.is_empty() {
                body_ui.vertical_centered(|ui| {
                    ui.add_space((body_rect.height() * 0.28).max(20.0));
                    let (star_rect, _) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
                    paint_void_sparkles(ui.painter(), star_rect.center(), fg_mid);
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("The Void is empty")
                            .font(FontId::monospace(13.5))
                            .color(fg_mid),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Deleted notes will drift here")
                            .font(FontId::monospace(11.5))
                            .color(fg_dim),
                    );
                });
            } else {
                egui::ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(&mut body_ui, |ui| {
                        for item in void_notes {
                            Frame::new()
                                .fill(Color32::from_rgba_unmultiplied(24, 16, 32, 200))
                                .stroke(Stroke::new(1.0_f32, hairline))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(12, 8))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let first_line = item
                                            .content
                                            .lines()
                                            .find(|l| !l.trim().is_empty())
                                            .unwrap_or("(empty note)");
                                        let title: String = first_line.chars().take(38).collect();
                                        ui.label(
                                            RichText::new(title)
                                                .font(FontId::monospace(12.5))
                                                .color(fg_bright),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new("Destroy")
                                                                .font(FontId::monospace(11.0))
                                                                .color(Color32::from_rgb(220, 96, 110)),
                                                        )
                                                        .fill(Color32::TRANSPARENT)
                                                        .stroke(Stroke::NONE),
                                                    )
                                                    .clicked()
                                                {
                                                    action = VoidModalAction::Destroy(item.id.clone());
                                                }
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new("Restore")
                                                                .font(FontId::monospace(11.0))
                                                                .color(Color32::from_rgb(155, 198, 211)),
                                                        )
                                                        .fill(Color32::TRANSPARENT)
                                                        .stroke(Stroke::NONE),
                                                    )
                                                    .clicked()
                                                {
                                                    action = VoidModalAction::Restore(item.id.clone());
                                                }
                                            },
                                        );
                                    });
                                    ui.label(
                                        RichText::new(format!(
                                            "Drifted {}",
                                            item.deleted_at.format("%b %d, %H:%M UTC")
                                        ))
                                        .font(FontId::monospace(10.0))
                                        .color(fg_dim),
                                    );
                                });
                            ui.add_space(6.0);
                        }
                    });
            }

            // Bottom bar (44px)
            let bot_rect = Rect::from_min_max(
                Pos2::new(outer_rect.left(), outer_rect.bottom() - 44.0),
                outer_rect.max,
            );
            p.line_segment(
                [bot_rect.left_top(), bot_rect.right_top()],
                Stroke::new(1.0_f32, hairline),
            );
            let mut bot_ui = ui.new_child(
                egui::UiBuilder::new().max_rect(bot_rect.shrink2(Vec2::new(16.0, 6.0))),
            );
            bot_ui.horizontal_centered(|ui| {
                if void_notes.is_empty() {
                    ui.label(
                        RichText::new("Empty The Void")
                            .font(FontId::monospace(11.5))
                            .color(Color32::from_rgb(88, 76, 100)),
                    );
                } else if state.confirm_empty {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Confirm Empty")
                                    .font(FontId::monospace(11.5))
                                    .color(Color32::from_rgb(235, 105, 118)),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                        )
                        .clicked()
                    {
                        action = VoidModalAction::EmptyAll;
                        state.confirm_empty = false;
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Cancel")
                                    .font(FontId::monospace(11.5))
                                    .color(fg_dim),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                        )
                        .clicked()
                    {
                        state.confirm_empty = false;
                    }
                } else if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Empty The Void")
                                .font(FontId::monospace(11.5))
                                .color(fg_mid),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE),
                    )
                    .clicked()
                {
                    state.confirm_empty = true;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Return")
                                    .font(FontId::monospace(11.5))
                                    .color(fg_bright),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                        )
                        .clicked()
                    {
                        closed = true;
                        state.confirm_empty = false;
                    }
                });
            });
        });

    if !closed
        && !opened_this_frame
        && pointer_pressed_outside(ctx, panel_resp.response.rect, None)
    {
        closed = true;
        state.confirm_empty = false;
    }

    (action, closed)
}

fn paint_void_sparkles(p: &egui::Painter, c: Pos2, color: Color32) {
    // Primary 4-point diamond star
    let draw_star = |center: Pos2, r_outer: f32, r_inner: f32| {
        let pts = vec![
            Pos2::new(center.x, center.y - r_outer),
            Pos2::new(center.x + r_inner, center.y - r_inner),
            Pos2::new(center.x + r_outer, center.y),
            Pos2::new(center.x + r_inner, center.y + r_inner),
            Pos2::new(center.x, center.y + r_outer),
            Pos2::new(center.x - r_inner, center.y + r_inner),
            Pos2::new(center.x - r_outer, center.y),
            Pos2::new(center.x - r_inner, center.y - r_inner),
        ];
        p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    };
    draw_star(Pos2::new(c.x + 3.0, c.y + 3.0), 15.0, 3.2);
    draw_star(Pos2::new(c.x - 11.0, c.y - 10.0), 6.0, 1.5);
    draw_star(Pos2::new(c.x - 2.0, c.y - 16.0), 3.8, 1.0);
}
