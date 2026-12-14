use std::process::Command;

use rune::{col, el, row, text, Color, Cursor, El};

use crate::domain::Settings;
use crate::engine::timer::{PomodoroPhase, TimerAlert, TimerState, TimerStatus};
use crate::ui::app::RustNotesApp;
use crate::ui::fonts::ui_text_style;
use crate::ui::theme::{hex_to_color, ThemePalette};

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
                Some(PomodoroPhase::Work) => format!("{} - Work complete", alert.title),
                Some(PomodoroPhase::Rest) => format!("{} - Break complete", alert.title),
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
pub fn view_timer_pill(timer: &TimerState, theme: &ThemePalette) -> Option<El> {
    if timer.status() == TimerStatus::Idle {
        return None;
    }

    let accent = match timer.pomodoro_phase() {
        Some(PomodoroPhase::Work) => hex_to_color(&theme.accent1_main),
        Some(PomodoroPhase::Rest) => hex_to_color(&theme.accent3_main),
        None => match timer.status() {
            TimerStatus::Finished => hex_to_color(&theme.accent5_main),
            TimerStatus::Paused => hex_to_color(&theme.type_subtle),
            _ => hex_to_color(&theme.accent2_main),
        },
    };
    let bg = hex_to_color(&theme.background_fade);
    let fg = hex_to_color(&theme.type_main);

    let mut label = timer.display_clock();
    if let Some(title) = timer.title() {
        label.push_str(" · ");
        label.push_str(title);
    }
    if timer.status() == TimerStatus::Paused {
        label.push_str(" (paused)");
    }

    let mut pill = row()
        .key("timer-pill")
        .px(10.0)
        .py(3.0)
        .gap(6.0)
        .items_center()
        .radius(12.0)
        .fill(bg)
        .border(1.0, accent);

    if let Some(phase) = timer.pomodoro_phase() {
        let phase_text = match phase {
            PomodoroPhase::Work => "Work",
            PomodoroPhase::Rest => "Rest",
        };
        pill = pill.child(text(phase_text).font(ui_text_style(10.5, true)).color(accent));
    }

    pill = pill
        .child(
            el()
                .key("timer-pill-toggle")
                .role("button")
                .label("Pause or resume timer")
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut RustNotesApp| {
                    s.timer.toggle_pause();
                })
                .child(text(label).font(ui_text_style(11.5, true)).color(fg)),
        )
        .child(
            el()
                .key("timer-pill-expand")
                .role("button")
                .label("Expand timer")
                .cursor(Cursor::Pointer)
                .px(3.0)
                .radius(4.0)
                .hover(accent.alpha(0.16))
                .on_press(|s: &mut RustNotesApp| {
                    s.timer_ui.fullscreen = true;
                })
                .child(text("⤢").font(ui_text_style(11.0, false)).color(accent)),
        )
        .child(
            el()
                .key("timer-pill-stop")
                .role("button")
                .label("Stop timer")
                .cursor(Cursor::Pointer)
                .px(3.0)
                .radius(4.0)
                .hover(accent.alpha(0.16))
                .on_press(|s: &mut RustNotesApp| {
                    s.timer.stop();
                    s.timer_ui.fullscreen = false;
                    s.timer_ui.alert_banner = None;
                })
                .child(text("×").font(ui_text_style(12.0, true)).color(fg.alpha(0.75))),
        );

    Some(pill)
}

/// Full-window calm stationery timer canvas.
pub fn view_fullscreen_timer(
    timer: &TimerState,
    theme: &ThemePalette,
    ui_state: &TimerUiState,
) -> El {
    let bg = hex_to_color(&theme.background);
    let fg = hex_to_color(&theme.type_main);
    let subtle = hex_to_color(&theme.type_subtle);
    let accent = match timer.pomodoro_phase() {
        Some(PomodoroPhase::Rest) => hex_to_color(&theme.accent3_main),
        _ => hex_to_color(&theme.accent1_main),
    };
    let track = hex_to_color(&theme.type_hyper_light);
    let ctrl_bg = hex_to_color(&theme.background_fade);

    let mut content = col()
        .key("timer-fullscreen-inner")
        .items_center()
        .gap(14.0);

    if let Some(alert) = &ui_state.alert_banner {
        let msg = if alert.is_pomodoro {
            match alert.phase_just_finished {
                Some(PomodoroPhase::Work) => format!("{} - Work block complete", alert.title),
                Some(PomodoroPhase::Rest) => format!("{} - Break complete", alert.title),
                None => format!("{} complete", alert.title),
            }
        } else {
            format!("{} - Time's up", alert.title)
        };
        content = content.child(
            el()
                .key("timer-alert-banner")
                .px(14.0)
                .py(6.0)
                .radius(8.0)
                .fill(hex_to_color(&theme.accent1_tertiary))
                .child(text(msg).font(ui_text_style(13.0, true)).color(fg)),
        );
    }

    let title = timer.title().unwrap_or("Timer");
    content = content.child(text(title).font(ui_text_style(15.0, true)).color(subtle));

    if let Some(phase) = timer.pomodoro_phase() {
        let phase_label = match phase {
            PomodoroPhase::Work => "FOCUS BLOCK",
            PomodoroPhase::Rest => "BREAK",
        };
        content = content.child(
            text(phase_label)
                .font(ui_text_style(11.0, true))
                .color(accent),
        );
    }

    content = content.child(
        text(timer.display_clock())
            .font(ui_text_style(52.0, true).mono())
            .color(fg),
    );

    if let Some(frac) = timer.progress_fraction() {
        let bar_w = 240.0;
        let fill_w = (bar_w * frac.clamp(0.0, 1.0)).max(0.0);
        content = content.child(
            el()
                .key("timer-progress-track")
                .size(bar_w, 6.0)
                .radius(3.0)
                .fill(track)
                .child(
                    el()
                        .key("timer-progress-fill")
                        .size(fill_w, 6.0)
                        .radius(3.0)
                        .fill(accent),
                ),
        );
    }

    let pause_label = if timer.status() == TimerStatus::Paused {
        "Resume"
    } else {
        "Pause"
    };

    let btn = |key: &str, label: &str, fill: Color, border: Color, txt: Color| {
        el()
            .key(key)
            .role("button")
            .label(label)
            .px(14.0)
            .py(7.0)
            .radius(8.0)
            .fill(fill)
            .border(1.0, border)
            .hover(fill.mix(accent, 0.14))
            .cursor(Cursor::Pointer)
            .child(text(label).font(ui_text_style(13.0, true)).color(txt))
    };

    let controls = row()
        .key("timer-controls")
        .gap(10.0)
        .mt(8.0)
        .child(
            btn("timer-btn-pause", pause_label, accent.alpha(0.18), accent, fg).on_press(
                |s: &mut RustNotesApp| {
                    s.timer.toggle_pause();
                    s.timer_ui.alert_banner = None;
                },
            ),
        )
        .child(
            btn("timer-btn-restart", "Restart", ctrl_bg, track, fg).on_press(
                |s: &mut RustNotesApp| {
                    s.timer.restart();
                    s.timer_ui.alert_banner = None;
                },
            ),
        )
        .child(
            btn("timer-btn-stop", "Stop", ctrl_bg, track, fg).on_press(|s: &mut RustNotesApp| {
                s.timer.stop();
                s.timer_ui.fullscreen = false;
                s.timer_ui.alert_banner = None;
            }),
        )
        .child(
            btn("timer-btn-min", "Minimize", ctrl_bg, track, subtle).on_press(
                |s: &mut RustNotesApp| {
                    s.timer_ui.fullscreen = false;
                    s.timer_ui.alert_banner = None;
                },
            ),
        );

    content = content.child(controls);

    col()
        .key("timer-fullscreen-root")
        .w_full()
        .h_full()
        .center()
        .fill(bg)
        .child(content)
}
