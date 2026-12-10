use eframe::egui::{self, Color32, CornerRadius, Order, Pos2, Rect, Sense, Stroke, Vec2};

use crate::domain::{Note, Settings, SlotIndex};
use crate::ui::theme::{hex_to_color32, ThemePalette};

#[derive(Clone, Debug)]
pub struct SlotBarState {
    pub last_activity_secs: f64,
}

impl Default for SlotBarState {
    fn default() -> Self {
        Self {
            last_activity_secs: 0.0,
        }
    }
}

impl SlotBarState {
    pub fn touch(&mut self, now_secs: f64) {
        self.last_activity_secs = now_secs;
    }

    pub fn opacity(&self, now_secs: f64, hovered: bool, always_show: bool) -> f32 {
        if always_show || hovered {
            return 1.0;
        }
        let elapsed = (now_secs - self.last_activity_secs).max(0.0);
        if elapsed <= 2.2 {
            1.0
        } else if elapsed <= 2.8 {
            1.0 - ((elapsed - 2.2) / 0.6) as f32
        } else {
            0.0
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PlanetVisual {
    color: Color32,
    radius: f32,
    has_ring: bool,
}

fn planet_visual(slot: SlotIndex) -> PlanetVisual {
    match slot.get() {
        0 => PlanetVisual {
            // Mercury
            color: Color32::from_rgb(165, 160, 152),
            radius: 4.5,
            has_ring: false,
        },
        1 => PlanetVisual {
            // Venus
            color: Color32::from_rgb(225, 184, 118),
            radius: 5.5,
            has_ring: false,
        },
        2 => PlanetVisual {
            // Earth
            color: Color32::from_rgb(88, 150, 198),
            radius: 6.0,
            has_ring: false,
        },
        3 => PlanetVisual {
            // Mars
            color: Color32::from_rgb(206, 102, 74),
            radius: 5.0,
            has_ring: false,
        },
        4 => PlanetVisual {
            // Jupiter
            color: Color32::from_rgb(208, 152, 104),
            radius: 7.5,
            has_ring: false,
        },
        5 => PlanetVisual {
            // Saturn
            color: Color32::from_rgb(218, 194, 134),
            radius: 6.5,
            has_ring: true,
        },
        6 => PlanetVisual {
            // Uranus
            color: Color32::from_rgb(132, 198, 206),
            radius: 5.8,
            has_ring: false,
        },
        7 => PlanetVisual {
            // Neptune
            color: Color32::from_rgb(84, 118, 196),
            radius: 5.8,
            has_ring: false,
        },
        _ => PlanetVisual {
            // Pluto
            color: Color32::from_rgb(184, 164, 154),
            radius: 4.0,
            has_ring: false,
        },
    }
}

/// Floating Japanese/Korean stationery planet pill bar for the 9 permanent slots.
pub fn render_slot_bar(
    ctx: &egui::Context,
    anchor_rect: Rect,
    active_slot: SlotIndex,
    slotted_notes: &[Note],
    settings: &Settings,
    theme: &ThemePalette,
    state: &mut SlotBarState,
) -> Option<SlotIndex> {
    let now_secs = ctx.input(|i| i.time);
    let pill_width = 256.0_f32.min((anchor_rect.width() - 24.0).max(180.0));
    let pill_height = 30.0;
    let bar_rect = Rect::from_center_size(
        Pos2::new(anchor_rect.center().x, anchor_rect.bottom() - 22.0),
        Vec2::new(pill_width, pill_height),
    );

    // Reveal if pointer approaches the bottom edge of the note canvas.
    let pointer_near = ctx.input(|i| {
        i.pointer
            .hover_pos()
            .is_some_and(|p| bar_rect.expand2(Vec2::new(24.0, 22.0)).contains(p))
    });
    if pointer_near {
        state.touch(now_secs);
    }

    let alpha = state.opacity(now_secs, pointer_near, settings.always_show_slot_bar);
    if alpha <= 0.01 {
        return None;
    }
    if !settings.always_show_slot_bar && alpha < 1.0 {
        ctx.request_repaint();
    } else if !settings.always_show_slot_bar && !pointer_near {
        ctx.request_repaint_after(std::time::Duration::from_millis(120));
    }

    let mut chosen: Option<SlotIndex> = None;

    egui::Area::new(egui::Id::new("rustnotes_slot_bar"))
        .fixed_pos(bar_rect.min)
        .order(Order::Foreground)
        .show(ctx, |ui| {
            let (rect, _resp) =
                ui.allocate_exact_size(Vec2::new(pill_width, pill_height), Sense::hover());

            let bg_base = hex_to_color32(&theme.background_fade);
            let border_base = hex_to_color32(&theme.type_hyper_light);
            let ring_accent = hex_to_color32(&theme.accent1_main);

            let bg = Color32::from_rgba_unmultiplied(
                bg_base.r(),
                bg_base.g(),
                bg_base.b(),
                (235.0 * alpha) as u8,
            );
            let border = Color32::from_rgba_unmultiplied(
                border_base.r(),
                border_base.g(),
                border_base.b(),
                (220.0 * alpha) as u8,
            );

            let painter = ui.painter();
            painter.rect_filled(rect, CornerRadius::same(15), bg);
            painter.rect_stroke(
                rect,
                CornerRadius::same(15),
                Stroke::new(1.0_f32, border),
                egui::StrokeKind::Inside,
            );

            let slot_w = (rect.width() - 16.0) / SlotIndex::COUNT as f32;
            for (idx, slot) in SlotIndex::ALL.iter().enumerate() {
                let cx = rect.left() + 8.0 + slot_w * (idx as f32 + 0.5);
                let cy = rect.center().y;
                let cell = Rect::from_center_size(Pos2::new(cx, cy), Vec2::new(slot_w, pill_height));
                let id = ui.make_persistent_id(("slot_planet", idx));
                let resp = ui.interact(cell, id, Sense::click());

                let vis = planet_visual(*slot);
                let is_active = *slot == active_slot;
                let planet_color = Color32::from_rgba_unmultiplied(
                    vis.color.r(),
                    vis.color.g(),
                    vis.color.b(),
                    (255.0 * alpha) as u8,
                );

                if is_active {
                    let halo = Color32::from_rgba_unmultiplied(
                        ring_accent.r(),
                        ring_accent.g(),
                        ring_accent.b(),
                        (210.0 * alpha) as u8,
                    );
                    painter.circle_stroke(Pos2::new(cx, cy), vis.radius + 3.5, Stroke::new(1.5_f32, halo));
                } else if resp.hovered() {
                    let hover_ring = Color32::from_rgba_unmultiplied(
                        ring_accent.r(),
                        ring_accent.g(),
                        ring_accent.b(),
                        (120.0 * alpha) as u8,
                    );
                    painter.circle_stroke(
                        Pos2::new(cx, cy),
                        vis.radius + 2.5,
                        Stroke::new(1.0_f32, hover_ring),
                    );
                }

                if vis.has_ring {
                    let ring_c = Color32::from_rgba_unmultiplied(
                        vis.color.r(),
                        vis.color.g(),
                        vis.color.b(),
                        (190.0 * alpha) as u8,
                    );
                    painter.line_segment(
                        [
                            Pos2::new(cx - vis.radius - 3.5, cy + 2.0),
                            Pos2::new(cx + vis.radius + 3.5, cy - 2.0),
                        ],
                        Stroke::new(1.3_f32, ring_c),
                    );
                }

                painter.circle_filled(Pos2::new(cx, cy), vis.radius, planet_color);

                let title = slotted_notes
                    .get(idx)
                    .map(|n| {
                        let fl = n.first_line().trim();
                        if fl.is_empty() {
                            slot.default_title()
                        } else {
                            fl
                        }
                    })
                    .unwrap_or_else(|| slot.default_title());
                let tooltip = format!(
                    "{} — {} (Ctrl+{})",
                    slot.planet_name(),
                    title,
                    slot.shortcut_number()
                );
                let resp = resp.on_hover_text(tooltip);

                if resp.clicked() {
                    chosen = Some(*slot);
                    state.touch(now_secs);
                }
            }
        });

    chosen
}
