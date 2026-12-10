use eframe::egui::{self, CornerRadius, Frame, Key, Margin, RichText, Stroke};

use crate::domain::{NoteId, VoidNote};
use crate::ui::theme::{hex_to_color32, ThemePalette};

#[derive(Clone, Debug, Default)]
pub struct VoidModalState {
    pub open: bool,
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
    theme: &ThemePalette,
    state: &mut VoidModalState,
) -> VoidModalAction {
    if !state.open {
        return VoidModalAction::None;
    }

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        state.open = false;
        state.confirm_empty = false;
        return VoidModalAction::None;
    }

    let mut action = VoidModalAction::None;
    let mut keep_open = state.open;

    let bg = hex_to_color32(&theme.background);
    let fade = hex_to_color32(&theme.background_fade);
    let border = hex_to_color32(&theme.type_hyper_light);
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let accent = hex_to_color32(&theme.accent1_main);
    let restore_accent = hex_to_color32(&theme.accent3_main);

    egui::Window::new("The Void")
        .open(&mut keep_open)
        .collapsible(false)
        .resizable(true)
        .default_width(420.0)
        .default_height(380.0)
        .frame(
            Frame::window(&ctx.style())
                .fill(bg)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(14)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{} deleted note(s)", void_notes.len()))
                        .size(12.5)
                        .color(subtle),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !void_notes.is_empty() {
                        if state.confirm_empty {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Confirm Empty")
                                            .size(12.0)
                                            .color(hex_to_color32(&theme.type_reverse)),
                                    )
                                    .fill(accent)
                                    .corner_radius(CornerRadius::same(6)),
                                )
                                .clicked()
                            {
                                action = VoidModalAction::EmptyAll;
                                state.confirm_empty = false;
                            }
                            if ui.small_button("Cancel").clicked() {
                                state.confirm_empty = false;
                            }
                        } else if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Empty The Void").size(12.0).color(accent),
                                )
                                .fill(fade)
                                .corner_radius(CornerRadius::same(6)),
                            )
                            .clicked()
                        {
                            state.confirm_empty = true;
                        }
                    }
                });
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            if void_notes.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(48.0);
                    ui.label(RichText::new("The Void is empty.").size(14.0).color(subtle));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Deleted ephemeral notes rest here until recovered or purged.")
                            .size(11.5)
                            .color(hex_to_color32(&theme.type_light)),
                    );
                });
            } else {
                egui::ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        for item in void_notes {
                            Frame::new()
                                .fill(fade)
                                .stroke(Stroke::new(1.0_f32, border))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let first_line = item
                                            .content
                                            .lines()
                                            .find(|l| !l.trim().is_empty())
                                            .unwrap_or("(empty note)");
                                        let title: String = first_line.chars().take(48).collect();
                                        ui.label(RichText::new(title).strong().color(fg));

                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new("Destroy")
                                                                .size(11.5)
                                                                .color(accent),
                                                        )
                                                        .small(),
                                                    )
                                                    .clicked()
                                                {
                                                    action =
                                                        VoidModalAction::Destroy(item.id.clone());
                                                }
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new("Restore")
                                                                .size(11.5)
                                                                .color(restore_accent),
                                                        )
                                                        .small(),
                                                    )
                                                    .clicked()
                                                {
                                                    action =
                                                        VoidModalAction::Restore(item.id.clone());
                                                }
                                            },
                                        );
                                    });

                                    let preview: String = item
                                        .content
                                        .lines()
                                        .skip(1)
                                        .take(2)
                                        .collect::<Vec<_>>()
                                        .join(" · ")
                                        .chars()
                                        .take(90)
                                        .collect();
                                    if !preview.is_empty() {
                                        ui.label(RichText::new(preview).size(11.5).color(subtle));
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "Deleted {}",
                                            item.deleted_at.format("%Y-%m-%d %H:%M UTC")
                                        ))
                                        .size(10.5)
                                        .color(hex_to_color32(&theme.type_light)),
                                    );
                                });
                            ui.add_space(6.0);
                        }
                    });
            }
        });

    state.open = keep_open;
    if !state.open {
        state.confirm_empty = false;
    }

    action
}
