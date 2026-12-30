use rune::{canvas_with, col, el, row, text, Color, Cursor, El, ScrollSpec, Shape, Tx};

use crate::domain::VoidNote;
use crate::ui::app::RustNotesApp;
use crate::ui::fonts::ui_text_style;

#[derive(Clone, Debug, Default)]
pub struct VoidModalState {
    pub open: bool,
    pub confirm_empty: bool,
    pub selected_idx: usize,
}

/// Centered cosmic nebula modal matching AntiNote's "THE VOID" recovery view.
pub fn view_void_modal(
    void_notes: &[VoidNote],
    state: &VoidModalState,
    win_w: f32,
    win_h: f32,
) -> Option<El> {
    if !state.open {
        return None;
    }

    let compact = win_w < 520.0 || win_h < 360.0;
    let pad = if compact { 10.0 } else { 16.0 };
    let panel_w = (win_w - pad * 2.0).clamp(280.0, 470.0);
    let panel_h = (win_h - pad * 2.0).clamp(220.0, 400.0);

    let fg_bright = Color::srgb_u8(232, 224, 240);
    let fg_mid = Color::srgb_u8(168, 152, 184);
    let fg_dim = Color::srgb_u8(130, 116, 148);
    let hairline = Color::srgba_u8(170, 120, 200, 44);
    let card_bg = Color::srgba_u8(26, 18, 36, 195);
    let card_border = Color::srgba_u8(180, 130, 215, 36);
    let danger_c = Color::srgb_u8(226, 98, 118);

    let nebula_bg = canvas_with(move |[w, h], _scale| {
        let cx = w * 0.5;
        let cy = h * 0.5;
        let radius_scale = (w.min(h) / 300.0).clamp(0.55, 1.0);
        let lobes: [([f32; 2], f32, Color); 5] = [
            ([-55.0, -25.0], 145.0, Color::srgba_u8(92, 22, 118, 42)),
            ([62.0, -15.0], 135.0, Color::srgba_u8(84, 18, 110, 36)),
            ([-25.0, 75.0], 155.0, Color::srgba_u8(104, 24, 130, 44)),
            ([50.0, 68.0], 120.0, Color::srgba_u8(74, 14, 98, 34)),
            ([0.0, 0.0], 92.0, Color::srgba_u8(6, 4, 10, 195)),
        ];
        let mut sh = Shape::new();
        for ([ox, oy], r, c) in lobes {
            let sr = r * radius_scale;
            let x = cx + ox * radius_scale - sr;
            let y = cy + oy * radius_scale - sr;
            sh = sh.rounded_rect([x, y, sr * 2.0, sr * 2.0], sr, c);
        }
        sh
    })
    .key("void-nebula-bg")
    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));

    let soul_label = if void_notes.len() == 1 {
        "1 lost soul".to_owned()
    } else {
        format!("{} lost souls", void_notes.len())
    };

    let bar_h = if compact { 38.0 } else { 44.0 };
    let header = row()
        .key("void-header")
        .w_full()
        .h(bar_h)
        .px(if compact { 14.0 } else { 18.0 })
        .items_center()
        .justify_between()
        .border_sides([0.0, 0.0, 1.0, 0.0], hairline)
        .child(
            text("T H E   V O I D")
                .font(ui_text_style(13.0, true).mono())
                .color(fg_bright),
        )
        .child(
            text(soul_label)
                .font(ui_text_style(11.0, false).mono())
                .color(fg_dim),
        );

    let body = if void_notes.is_empty() {
        col()
            .key("void-empty-state")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(20.0)
            .gap(6.0)
            .justify_center()
            .items_center()
            .child(
                text("The Void is quiet.")
                    .font(ui_text_style(13.5, true).mono())
                    .color(fg_bright),
            )
            .child(
                text("Deleted notes rest here until restored or expired.")
                    .font(ui_text_style(11.0, false))
                    .color(fg_mid)
                    .wrap(),
            )
    } else {
        let mut list_col = col()
            .key("void-list")
            .w_full()
            .padding(if compact { 10.0 } else { 14.0 })
            .gap(8.0);
        let selected_idx = state.selected_idx.min(void_notes.len().saturating_sub(1));
        for (idx, vn) in void_notes.iter().enumerate() {
            let is_selected = idx == selected_idx;
            let row_bg = if is_selected {
                Color::srgba_u8(52, 32, 74, 225)
            } else {
                card_bg
            };
            let row_border = if is_selected {
                Color::srgba_u8(196, 148, 235, 135)
            } else {
                card_border
            };
            let title = vn
                .content
                .lines()
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().chars().take(46).collect::<String>())
                .unwrap_or_else(|| "(Empty note)".to_owned());
            let stamp = vn.deleted_at.format("%b %d · %H:%M").to_string();
            let id_restore = vn.id.clone();
            let id_destroy = vn.id.clone();

            let item = row()
                .key(format!("void-item-{}", vn.id.as_str()))
                .w_full()
                .px(12.0)
                .py(9.0)
                .gap(10.0)
                .items_center()
                .justify_between()
                .radius(8.0)
                .fill(row_bg)
                .border(1.0, row_border)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(title)
                                .font(ui_text_style(12.5, true).mono())
                                .color(fg_bright)
                                .truncate(),
                        )
                        .child(
                            text(stamp)
                                .font(ui_text_style(10.5, false).mono())
                                .color(fg_dim),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .child(
                            el()
                                .key(format!("void-restore-{}", vn.id.as_str()))
                                .role("button")
                                .label("Restore note")
                                .px(10.0)
                                .py(4.0)
                                .radius(6.0)
                                .fill(Color::srgba_u8(120, 74, 166, 95))
                                .hover(Color::srgba_u8(140, 88, 192, 130))
                                .cursor(Cursor::Pointer)
                                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                                    s.restore_from_void(&id_restore, tx.t());
                                    if !s.void_modal.open {
                                        s.focus_active_editor(tx);
                                    }
                                })
                                .child(
                                    text("Restore")
                                        .font(ui_text_style(11.5, true))
                                        .color(fg_bright),
                                ),
                        )
                        .child(
                            el()
                                .key(format!("void-destroy-{}", vn.id.as_str()))
                                .role("button")
                                .label("Delete forever")
                                .px(8.0)
                                .py(4.0)
                                .radius(6.0)
                                .fill(Color::srgba_u8(110, 32, 48, 85))
                                .hover(Color::srgba_u8(145, 40, 62, 125))
                                .cursor(Cursor::Pointer)
                                .on_press(move |s: &mut RustNotesApp, tx: &mut Tx| {
                                    s.destroy_void_note(&id_destroy, tx.t());
                                })
                                .child(
                                    text("Destroy")
                                        .font(ui_text_style(11.5, false))
                                        .color(danger_c),
                                ),
                        ),
                );
            list_col = list_col.child(item);
        }

        col()
            .key("void-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(list_col)
    };

    let body_wrap = col()
        .key("void-body-wrap")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_soft(0.0)
        .child(nebula_bg)
        .child(body);

    let mut footer_left = row().gap(8.0).items_center();
    if !void_notes.is_empty() {
        if state.confirm_empty {
            footer_left = footer_left
                .child(
                    el()
                        .key("void-confirm-empty")
                        .role("button")
                        .label("Confirm empty void")
                        .px(10.0)
                        .py(5.0)
                        .radius(6.0)
                        .fill(Color::srgba_u8(180, 42, 62, 180))
                        .hover(Color::srgba_u8(206, 52, 74, 210))
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                            s.empty_void_all(tx.t());
                        })
                        .child(
                            text("Confirm Empty Void")
                                .font(ui_text_style(11.5, true))
                                .color(fg_bright),
                        ),
                )
                .child(
                    el()
                        .key("void-cancel-empty")
                        .role("button")
                        .label("Cancel")
                        .px(8.0)
                        .py(5.0)
                        .radius(6.0)
                        .fill(card_bg)
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut RustNotesApp| {
                            s.void_modal.confirm_empty = false;
                        })
                        .child(text("Cancel").font(ui_text_style(11.5, false)).color(fg_mid)),
                );
        } else {
            footer_left = footer_left.child(
                el()
                    .key("void-empty-btn")
                    .role("button")
                    .label("Empty Void")
                    .px(10.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(Color::srgba_u8(110, 32, 48, 85))
                    .hover(Color::srgba_u8(145, 40, 62, 125))
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut RustNotesApp| {
                        s.void_modal.confirm_empty = true;
                    })
                    .child(
                        text("Empty Void")
                            .font(ui_text_style(11.5, false))
                            .color(danger_c),
                    ),
            );
        }
    }

    let footer = row()
        .key("void-footer")
        .w_full()
        .h(bar_h)
        .px(if compact { 12.0 } else { 16.0 })
        .items_center()
        .justify_between()
        .border_sides([1.0, 0.0, 0.0, 0.0], hairline)
        .child(footer_left)
        .child(
            el()
                .key("void-close-btn")
                .role("button")
                .label("Close Void")
                .px(12.0)
                .py(5.0)
                .radius(6.0)
                .fill(card_bg)
                .hover(Color::srgba_u8(48, 34, 66, 220))
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                    s.void_modal.open = false;
                    s.void_modal.confirm_empty = false;
                    s.focus_active_editor(tx);
                })
                .child(text("Close").font(ui_text_style(11.5, true)).color(fg_bright)),
        );

    let panel = col()
        .key("void-modal-panel")
        .w(panel_w)
        .h(panel_h)
        .max_w_frac(1.0)
        .max_h_frac(1.0)
        .radius(14.0)
        .fill(Color::srgb_u8(6, 4, 10))
        .border(1.0, Color::srgba_u8(255, 255, 255, 30))
        .shadow(10.0, 28.0, Color::srgba_u8(0, 0, 0, 150))
        .clip_rounded(14.0)
        .on_press(|_: &mut RustNotesApp| {})
        .child(header)
        .child(body_wrap)
        .child(footer);

    Some(
        el()
            .key("void-modal-backdrop")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .w_full()
            .h_full()
            .padding(pad)
            .center()
            .fill(Color::srgba_u8(0, 0, 0, 165))
            .on_press(|s: &mut RustNotesApp, tx: &mut Tx| {
                s.void_modal.open = false;
                s.void_modal.confirm_empty = false;
                s.focus_active_editor(tx);
            })
            .child(panel),
    )
}
