use rune::tok::motion;
use rune::{canvas_with, el, row, Color, Cursor, El, LineCap, Shape, Tx};

use crate::domain::{Note, Settings, SlotIndex};
use crate::ui::app::RustNotesApp;
use crate::ui::theme::{hex_to_color, ThemePalette};

#[derive(Clone, Debug, Default)]
pub struct SlotBarState {
    pub last_activity_secs: f64,
    pub hovered: bool,
}

impl SlotBarState {
    pub fn touch(&mut self, now_secs: f64) {
        self.last_activity_secs = now_secs;
    }

    pub fn opacity(&self, now_secs: f64, always_show: bool) -> f32 {
        if always_show || self.hovered {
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
        0 => PlanetGlyph { radius: 2.2, ring: PlanetRing::None, has_spot: false },
        1 => PlanetGlyph { radius: 3.1, ring: PlanetRing::None, has_spot: false },
        2 => PlanetGlyph { radius: 3.7, ring: PlanetRing::None, has_spot: false },
        3 => PlanetGlyph { radius: 2.9, ring: PlanetRing::None, has_spot: false },
        4 => PlanetGlyph { radius: 6.0, ring: PlanetRing::None, has_spot: true },
        5 => PlanetGlyph { radius: 4.5, ring: PlanetRing::Saturn, has_spot: false },
        6 => PlanetGlyph { radius: 3.5, ring: PlanetRing::Uranus, has_spot: false },
        7 => PlanetGlyph { radius: 3.7, ring: PlanetRing::None, has_spot: false },
        _ => PlanetGlyph { radius: 1.7, ring: PlanetRing::None, has_spot: false },
    }
}

/// Floating monochrome solar-system planet pill matching AntiNote's Slotted bar.
pub fn view_slot_bar(
    active_slot: SlotIndex,
    slotted_notes: &[Note],
    settings: &Settings,
    theme: &ThemePalette,
    state: &SlotBarState,
    now_secs: f64,
    hidden_while_editing: bool,
) -> Option<El> {
    let base_alpha = state.opacity(now_secs, settings.always_show_slot_bar);
    if base_alpha <= 0.01 {
        return None;
    }
    let alpha = if hidden_while_editing { 0.0 } else { base_alpha };

    let (bg, border, inactive_c, active_c, spot_cut) = if theme.is_dark_theme {
        let hi = hex_to_color(&theme.type_highlight);
        (
            Color::srgba_u8(45, 50, 51, 224),
            Color::srgba_u8(255, 255, 255, 28),
            Color::srgba_u8(116, 126, 126, 235),
            hi,
            Color::srgba_u8(45, 50, 51, 235),
        )
    } else {
        let hi = hex_to_color(&theme.type_highlight);
        let sub = hex_to_color(&theme.type_subtle);
        let bg_fade = hex_to_color(&theme.background_fade);
        (
            bg_fade.alpha(0.92),
            Color::srgba_u8(0, 0, 0, 26),
            sub.alpha(0.75),
            hi,
            bg_fade,
        )
    };

    let mut pill = row()
        .key("slot-bar-pill")
        .h(36.0)
        .px(10.0)
        .gap(2.0)
        .items_center()
        .justify_center()
        .radius(18.0)
        .fill(bg)
        .border(1.0, border)
        .shadow(4.0, 14.0, Color::srgba_u8(0, 0, 0, 72))
        .opacity(alpha)
        .motion(motion::SNAPPY)
        .on_hover_change(|s: &mut RustNotesApp, hovered, tx| {
            s.slot_bar.hovered = hovered;
            if hovered {
                s.slot_bar.touch(tx.t());
            }
        });

    for slot in SlotIndex::ALL {
        let is_active = slot == active_slot;
        let has_content = slotted_notes
            .get(slot.get() as usize)
            .is_some_and(|n| !n.is_empty());
        let glyph = planet_glyph(slot);
        let planet_color = if is_active {
            active_c
        } else if has_content {
            inactive_c.mix(active_c, 0.35)
        } else {
            inactive_c
        };
        let label = format!("Slot {} ({})", slot.get() + 1, slot.planet_name());

        let icon_canvas = canvas_with(move |[w, h], _scale| {
            let cx = w * 0.5;
            let cy = h * 0.5;
            let r = glyph.radius;
            let mut sh = Shape::new();
            match glyph.ring {
                PlanetRing::Saturn => {
                    sh = sh.line(
                        [cx - r * 1.95, cy + r * 0.45],
                        [cx + r * 1.95, cy - r * 0.45],
                        1.4,
                        LineCap::Round,
                        planet_color.alpha(0.85),
                    );
                }
                PlanetRing::Uranus => {
                    sh = sh.line(
                        [cx - r * 0.55, cy - r * 1.75],
                        [cx + r * 0.55, cy + r * 1.75],
                        1.2,
                        LineCap::Round,
                        planet_color.alpha(0.8),
                    );
                }
                PlanetRing::None => {}
            }
            sh = sh.rounded_rect([cx - r, cy - r, r * 2.0, r * 2.0], r, planet_color);
            if glyph.has_spot {
                sh = sh.rounded_rect([cx + 1.0, cy + 0.5, 2.2, 2.2], 1.1, spot_cut);
            }
            sh
        })
        .size(22.0, 22.0);

        let slot_btn = el()
            .key(format!("slot-btn-{}", slot.get()))
            .role("button")
            .label(label)
            .size(24.0, 24.0)
            .radius(12.0)
            .center()
            .cursor(Cursor::Pointer)
            .fill(if is_active {
                active_c.alpha(0.14)
            } else {
                Color::TRANSPARENT
            })
            .hover(active_c.alpha(0.10))
            .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                s.select_slot(slot, tx);
            })
            .child(icon_canvas);

        pill = pill.child(slot_btn);
    }

    Some(
        row()
            .key("slot-bar-anchor")
            .w_full()
            .py(4.0)
            .shrink_by(0.0)
            .justify_center()
            .hit()
            .wheel_passes_below()
            .on_hover_change(|s: &mut RustNotesApp, hovered, tx| {
                s.on_slot_bar_hover_change(hovered, tx.t());
            })
            .child(pill),
    )
}
