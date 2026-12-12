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
struct PlanetGlyph {
    radius: f32,
    ring: PlanetRing,
    has_spot: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlanetRing {
    None,
    Saturn,
    Uranus,
}

fn planet_glyph(slot: SlotIndex) -> PlanetGlyph {
    match slot.get() {
        0 => PlanetGlyph { radius: 2.2, ring: PlanetRing::None, has_spot: false },   // Mercury
        1 => PlanetGlyph { radius: 3.1, ring: PlanetRing::None, has_spot: false },   // Venus
        2 => PlanetGlyph { radius: 3.7, ring: PlanetRing::None, has_spot: false },   // Earth
        3 => PlanetGlyph { radius: 2.9, ring: PlanetRing::None, has_spot: false },   // Mars
        4 => PlanetGlyph { radius: 6.0, ring: PlanetRing::None, has_spot: true },    // Jupiter
        5 => PlanetGlyph { radius: 4.5, ring: PlanetRing::Saturn, has_spot: false }, // Saturn
        6 => PlanetGlyph { radius: 3.5, ring: PlanetRing::Uranus, has_spot: false }, // Uranus
        7 => PlanetGlyph { radius: 3.7, ring: PlanetRing::None, has_spot: false },   // Neptune
        _ => PlanetGlyph { radius: 1.7, ring: PlanetRing::None, has_spot: false },   // Pluto
    }
}

/// Floating monochrome solar-system planet pill matching Antinote's Slotted bar.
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
    let pill_width = 248.0_f32.min((anchor_rect.width() - 28.0).max(180.0));
    let pill_height = 36.0;
    let bar_rect = Rect::from_center_size(
        Pos2::new(anchor_rect.center().x, anchor_rect.bottom() - 26.0),
        Vec2::new(pill_width, pill_height),
    );

    let pointer_near = ctx.input(|i| {
        i.pointer
            .hover_pos()
            .is_some_and(|p| bar_rect.expand2(Vec2::new(28.0, 24.0)).contains(p))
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

            let (bg, border, inactive_c, hover_c, active_c, spot_cut) = if theme.is_dark_theme {
                let hi = hex_to_color32(&theme.type_highlight);
                (
                    Color32::from_rgba_unmultiplied(45, 50, 51, (220.0 * alpha) as u8),
                    Color32::from_rgba_unmultiplied(255, 255, 255, (24.0 * alpha) as u8),
                    Color32::from_rgba_unmultiplied(112, 122, 122, (235.0 * alpha) as u8),
                    Color32::from_rgba_unmultiplied(178, 192, 194, (245.0 * alpha) as u8),
                    Color32::from_rgba_unmultiplied(hi.r(), hi.g(), hi.b(), (255.0 * alpha) as u8),
                    Color32::from_rgba_unmultiplied(45, 50, 51, (220.0 * alpha) as u8),
                )
            } else {
                let bg_b = hex_to_color32(&theme.background_fade);
                let br_b = hex_to_color32(&theme.type_hyper_light);
                let in_b = hex_to_color32(&theme.type_light);
                let hv_b = hex_to_color32(&theme.type_subtle);
                let ac_b = hex_to_color32(&theme.accent2_main);
                (
                    Color32::from_rgba_unmultiplied(bg_b.r(), bg_b.g(), bg_b.b(), (238.0 * alpha) as u8),
                    Color32::from_rgba_unmultiplied(br_b.r(), br_b.g(), br_b.b(), (215.0 * alpha) as u8),
                    Color32::from_rgba_unmultiplied(in_b.r(), in_b.g(), in_b.b(), (220.0 * alpha) as u8),
                    Color32::from_rgba_unmultiplied(hv_b.r(), hv_b.g(), hv_b.b(), (245.0 * alpha) as u8),
                    Color32::from_rgba_unmultiplied(ac_b.r(), ac_b.g(), ac_b.b(), (255.0 * alpha) as u8),
                    Color32::from_rgba_unmultiplied(bg_b.r(), bg_b.g(), bg_b.b(), (238.0 * alpha) as u8),
                )
            };

            let painter = ui.painter();
            // Soft ambient halo shadow behind capsule
            painter.rect_filled(
                rect.expand(4.0),
                CornerRadius::same(22),
                Color32::from_rgba_unmultiplied(0, 0, 0, (28.0 * alpha) as u8),
            );
            painter.rect_filled(rect, CornerRadius::same(18), bg);
            painter.rect_stroke(
                rect,
                CornerRadius::same(18),
                Stroke::new(1.0_f32, border),
                egui::StrokeKind::Inside,
            );

            let pad_x = 18.0;
            let slot_w = (rect.width() - pad_x * 2.0) / SlotIndex::COUNT as f32;
            for (idx, slot) in SlotIndex::ALL.iter().enumerate() {
                let cx = rect.left() + pad_x + slot_w * (idx as f32 + 0.5);
                let cy = rect.center().y;
                let cell = Rect::from_center_size(Pos2::new(cx, cy), Vec2::new(slot_w, pill_height));
                let id = ui.make_persistent_id(("slot_planet", idx));
                let resp = ui.interact(cell, id, Sense::click());

                let glyph = planet_glyph(*slot);
                let is_active = *slot == active_slot;
                let color = if is_active {
                    active_c
                } else if resp.hovered() {
                    hover_c
                } else {
                    inactive_c
                };

                // Optional subtle active glow
                if is_active {
                    painter.circle_filled(
                        Pos2::new(cx, cy),
                        glyph.radius + 3.0,
                        Color32::from_rgba_unmultiplied(
                            active_c.r(),
                            active_c.g(),
                            active_c.b(),
                            (40.0 * alpha) as u8,
                        ),
                    );
                }

                // Back ring segments for Saturn & Uranus
                match glyph.ring {
                    PlanetRing::Saturn => {
                        painter.line_segment(
                            [
                                Pos2::new(cx - glyph.radius - 4.2, cy + 2.1),
                                Pos2::new(cx + glyph.radius + 4.2, cy - 2.1),
                            ],
                            Stroke::new(1.6_f32, color),
                        );
                    }
                    PlanetRing::Uranus => {
                        painter.line_segment(
                            [
                                Pos2::new(cx - 2.0, cy - glyph.radius - 2.2),
                                Pos2::new(cx + 2.0, cy + glyph.radius + 2.2),
                            ],
                            Stroke::new(1.0_f32, color),
                        );
                    }
                    PlanetRing::None => {}
                }

                painter.circle_filled(Pos2::new(cx, cy), glyph.radius, color);

                if glyph.has_spot {
                    painter.circle_filled(
                        Pos2::new(cx + glyph.radius * 0.35, cy + glyph.radius * 0.25),
                        1.4,
                        spot_cut,
                    );
                }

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
                    "{} · {} (Cmd+{})",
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
