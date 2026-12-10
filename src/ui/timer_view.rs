use std::process::Command;

use eframe::egui::{self, Align, Color32, CornerRadius, Frame, Key, Layout, Margin, RichText, Stroke, Vec2};

use crate::domain::Settings;
use crate::engine::timer::{PomodoroPhase, TimerAlert, TimerState, TimerStatus};
use crate::ui::theme::{hex_to_color32, ThemePalette};

#[derive(Clone, Debug, Default)]
pub struct TimerUiState {
    pub fullscreen: bool,
    pub alert_banner: Option<TimerAlert>,
    pub last_tick_secs: Option<f64>,
}

/// Fire desktop notification and optional fullscreen alert when a timer finishes.
pub fn fire_timer_alert(alert: &TimerAlert, settings: &Settings, ui_state: &mut TimerUiState) {
    if settings.timer_finish_fullscreen {
        ui_state.alert_banner = Some(alert.clone());
        ui_state.fullscreen = true;
    }

    if settings.timer_finish_notification {
        let summary = if alert.is_pomodoro {
            match alert.phase_just_finished {
                Some(PomodoroPhase::Work) => format!("{} — Work complete", alert.title),
                Some(PomodoroPhase::Rest) => format!("{} — Break complete", alert.title),
                None => alert.title.clone(),
            }
        } else {
            format!("{} finished", alert.title)
        };
        let body = format!("Elapsed {}s", alert.duration_secs);
        #[cfg(target_os = "macos")]
        {
            let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
            let script = format!(
                "display notification \"{}\" with title \"RustNotes\" subtitle \"{}\"",
                esc(&body),
                esc(&summary)
            );
            let _ = Command::new("osascript").arg("-e").arg(script).spawn();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let _ = Command::new("notify-send")
                .arg("-a")
                .arg("RustNotes")
                .arg(summary)
                .arg(body)
                .spawn();
        }
    }
}

/// Compact clickable timer pill rendered in the center of the top bar.
pub fn render_timer_pill(
    ui: &mut egui::Ui,
    timer: &mut TimerState,
    theme: &ThemePalette,
    ui_state: &mut TimerUiState,
) {
    if timer.status() == TimerStatus::Idle {
        return;
    }

    let accent = match timer.pomodoro_phase() {
        Some(PomodoroPhase::Work) => hex_to_color32(&theme.accent1_main),
        Some(PomodoroPhase::Rest) => hex_to_color32(&theme.accent3_main),
        None => match timer.status() {
            TimerStatus::Finished => hex_to_color32(&theme.accent5_main),
            TimerStatus::Paused => hex_to_color32(&theme.type_subtle),
            _ => hex_to_color32(&theme.accent2_main),
        },
    };
    let bg = hex_to_color32(&theme.background_fade);
    let fg = hex_to_color32(&theme.type_main);

    Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, accent))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;

                if let Some(phase) = timer.pomodoro_phase() {
                    let phase_text = match phase {
                        PomodoroPhase::Work => "Work",
                        PomodoroPhase::Rest => "Rest",
                    };
                    ui.label(RichText::new(phase_text).size(10.5).strong().color(accent));
                }

                let mut label = timer.display_clock();
                if let Some(title) = timer.title() {
                    label.push_str(" · ");
                    label.push_str(title);
                }
                if timer.status() == TimerStatus::Paused {
                    label.push_str(" (paused)");
                }

                let resp = ui
                    .add(
                        egui::Label::new(RichText::new(label).size(11.5).strong().color(fg))
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text("Click to pause/resume · Double-click to stop");

                if resp.double_clicked() {
                    timer.stop();
                    ui_state.fullscreen = false;
                    ui_state.alert_banner = None;
                } else if resp.clicked() {
                    timer.toggle_pause();
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("⤢").size(11.0).color(accent))
                            .frame(false),
                    )
                    .on_hover_text("Expand timer")
                    .clicked()
                {
                    ui_state.fullscreen = true;
                }
            });
        });
}

/// Full-window calm stationery timer canvas.
pub fn render_fullscreen_timer(
    ui: &mut egui::Ui,
    timer: &mut TimerState,
    theme: &ThemePalette,
    ui_state: &mut TimerUiState,
) {
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        timer.stop();
        ui_state.fullscreen = false;
        ui_state.alert_banner = None;
        return;
    }

    let bg = hex_to_color32(&theme.background);
    let fg = hex_to_color32(&theme.type_main);
    let subtle = hex_to_color32(&theme.type_subtle);
    let accent = match timer.pomodoro_phase() {
        Some(PomodoroPhase::Rest) => hex_to_color32(&theme.accent3_main),
        _ => hex_to_color32(&theme.accent1_main),
    };
    let track = hex_to_color32(&theme.type_hyper_light);

    Frame::new().fill(bg).show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            ui.add_space((ui.available_height() * 0.22).max(24.0));

            if let Some(alert) = &ui_state.alert_banner {
                Frame::new()
                    .fill(hex_to_color32(&theme.accent1_tertiary))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(14, 6))
                    .show(ui, |ui| {
                        let msg = if alert.is_pomodoro {
                            match alert.phase_just_finished {
                                Some(PomodoroPhase::Work) => {
                                    format!("{} — Work block complete", alert.title)
                                }
                                Some(PomodoroPhase::Rest) => {
                                    format!("{} — Break complete", alert.title)
                                }
                                None => format!("{} complete", alert.title),
                            }
                        } else {
                            format!("{} — Time's up", alert.title)
                        };
                        ui.label(RichText::new(msg).size(14.0).strong().color(accent));
                    });
                ui.add_space(14.0);
            }

            if let Some(phase) = timer.pomodoro_phase() {
                let badge = match phase {
                    PomodoroPhase::Work => "POMODORO · WORK",
                    PomodoroPhase::Rest => "POMODORO · REST",
                };
                ui.label(RichText::new(badge).size(12.0).strong().color(accent));
                ui.add_space(4.0);
            }

            if let Some(title) = timer.title() {
                ui.label(RichText::new(title).size(18.0).color(subtle));
                ui.add_space(6.0);
            }

            ui.label(
                RichText::new(timer.display_clock())
                    .size(64.0)
                    .monospace()
                    .strong()
                    .color(fg),
            );

            ui.add_space(16.0);

            if let Some(frac) = timer.progress_fraction() {
                let bar_w = (ui.available_width() - 80.0).clamp(160.0, 320.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 6.0), egui::Sense::hover());
                let painter = ui.painter();
                painter.rect_filled(rect, CornerRadius::same(3), track);
                let fill_rect = egui::Rect::from_min_size(
                    rect.min,
                    Vec2::new((rect.width() * frac).max(0.0), rect.height()),
                );
                painter.rect_filled(fill_rect, CornerRadius::same(3), accent);
                ui.add_space(22.0);
            }

            ui.horizontal(|ui| {
                let pause_label = match timer.status() {
                    TimerStatus::Paused => "Resume",
                    TimerStatus::Running => "Pause",
                    _ => "Start Again",
                };
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(pause_label)
                                .size(13.0)
                                .color(hex_to_color32(&theme.type_reverse)),
                        )
                        .fill(accent)
                        .corner_radius(CornerRadius::same(8))
                        .min_size(Vec2::new(84.0, 30.0)),
                    )
                    .clicked()
                {
                    if timer.status() == TimerStatus::Finished {
                        timer.restart();
                        ui_state.alert_banner = None;
                    } else {
                        timer.toggle_pause();
                    }
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("Restart").size(13.0).color(fg))
                            .fill(hex_to_color32(&theme.background_fade))
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(72.0, 30.0)),
                    )
                    .clicked()
                {
                    timer.restart();
                    ui_state.alert_banner = None;
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("Stop").size(13.0).color(fg))
                            .fill(hex_to_color32(&theme.background_fade))
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(62.0, 30.0)),
                    )
                    .clicked()
                {
                    timer.stop();
                    ui_state.fullscreen = false;
                    ui_state.alert_banner = None;
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("Minimize").size(13.0).color(subtle))
                            .fill(Color32::TRANSPARENT)
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(72.0, 30.0)),
                    )
                    .clicked()
                {
                    ui_state.fullscreen = false;
                    ui_state.alert_banner = None;
                }
            });

            ui.add_space(12.0);
            ui.label(
                RichText::new("Press Esc to stop timer")
                    .size(11.0)
                    .color(subtle),
            );
        });
    });
}
