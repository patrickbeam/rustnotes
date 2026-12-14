pub mod app;
pub mod editor;
pub mod find_bar;
pub mod fonts;
pub mod paper;
pub mod search_pane;
pub mod settings_ui;
pub mod slot_bar;
pub mod theme;
pub mod timer_view;
pub mod void_modal;

#[derive(Clone, Copy, Debug, Default)]
pub struct OverlayDismissCtx {
    pub opened_this_frame: bool,
    pub had_popup_open: bool,
    pub trigger_rect: Option<eframe::egui::Rect>,
}

pub fn pointer_pressed_outside(
    ctx: &eframe::egui::Context,
    surface_rect: eframe::egui::Rect,
    trigger_rect: Option<eframe::egui::Rect>,
) -> bool {
    ctx.input(|i| {
        if !i.pointer.any_pressed() {
            return false;
        }
        let Some(pos) = i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()) else {
            return false;
        };
        if surface_rect.contains(pos) {
            return false;
        }
        if trigger_rect.is_some_and(|r| r.contains(pos)) {
            return false;
        }
        true
    })
}
