use chrono::{DateTime, Local, Timelike};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimerCommand {
    Stopwatch,
    Countdown {
        duration_secs: u64,
        title: Option<String>,
    },
    CountdownToClock {
        hour: u32,
        minute: u32,
        title: Option<String>,
    },
    Pomodoro {
        work_secs: u64,
        rest_secs: u64,
        title: Option<String>,
    },
    PauseResume,
    Restart,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PomodoroPhase {
    Work,
    Rest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerStatus {
    Idle,
    Running,
    Paused,
    Finished,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimerAlert {
    pub title: String,
    pub is_pomodoro: bool,
    pub phase_just_finished: Option<PomodoroPhase>,
    pub duration_secs: u64,
}

fn split_title(rest: &str) -> (&str, Option<String>) {
    let bytes = rest.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b':' {
            let next_is_digit = bytes.get(idx + 1).is_some_and(u8::is_ascii_digit);
            if !next_is_digit {
                let spec = rest[..idx].trim();
                let raw_title = rest[idx + 1..].trim();
                let title = if raw_title.is_empty() {
                    None
                } else {
                    Some(raw_title.to_string())
                };
                return (spec, title);
            }
        }
    }
    (rest.trim(), None)
}

fn parse_ampm_clock(spec: &str) -> Option<(u32, u32)> {
    let lower = spec.trim().to_ascii_lowercase();
    let (body, is_pm) = if let Some(b) = lower.strip_suffix("am") {
        (b.trim(), false)
    } else {
        let b = lower.strip_suffix("pm")?;
        (b.trim(), true)
    };

    let (hour_12, minute) = if let Some((h_str, m_str)) = body.split_once(':') {
        let h: u32 = h_str.parse().ok()?;
        let m: u32 = m_str.parse().ok()?;
        (h, m)
    } else {
        let h: u32 = body.parse().ok()?;
        (h, 0)
    };

    if !(1..=12).contains(&hour_12) || minute >= 60 {
        return None;
    }

    let hour_24 = match (hour_12, is_pm) {
        (12, false) => 0,
        (12, true) => 12,
        (h, false) => h,
        (h, true) => h + 12,
    };
    Some((hour_24, minute))
}

fn parse_duration_token_secs(token: &str) -> Option<u64> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.contains(':') {
        let parts: Vec<&str> = trimmed.split(':').collect();
        if parts.len() == 2 {
            let mins: u64 = parts[0].parse().ok()?;
            let secs: u64 = parts[1].parse().ok()?;
            if secs >= 60 {
                return None;
            }
            return Some(mins * 60 + secs);
        }
        if parts.len() == 3 {
            let hrs: u64 = parts[0].parse().ok()?;
            let mins: u64 = parts[1].parse().ok()?;
            let secs: u64 = parts[2].parse().ok()?;
            if mins >= 60 || secs >= 60 {
                return None;
            }
            return Some(hrs * 3600 + mins * 60 + secs);
        }
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(val_str) = lower.strip_suffix('s') {
        let val: f64 = val_str.parse().ok()?;
        if !val.is_finite() || val < 0.0 {
            return None;
        }
        return Some(val.round() as u64);
    }
    if let Some(val_str) = lower.strip_suffix('m') {
        let val: f64 = val_str.parse().ok()?;
        if !val.is_finite() || val < 0.0 {
            return None;
        }
        return Some((val * 60.0).round() as u64);
    }
    if let Some(val_str) = lower.strip_suffix('h') {
        let val: f64 = val_str.parse().ok()?;
        if !val.is_finite() || val < 0.0 {
            return None;
        }
        return Some((val * 3600.0).round() as u64);
    }

    let mins: f64 = trimmed.parse().ok()?;
    if !mins.is_finite() || mins < 0.0 {
        return None;
    }
    Some((mins * 60.0).round() as u64)
}

pub fn parse_timer_command(line: &str) -> Option<TimerCommand> {
    let trimmed = line.trim();
    if trimmed.len() < 5 || !trimmed[..5].eq_ignore_ascii_case("timer") {
        return None;
    }
    let after_kw = &trimmed[5..];
    if !after_kw.is_empty() && !after_kw.starts_with(char::is_whitespace) {
        return None;
    }

    let rest = after_kw.trim();
    if rest.is_empty() {
        return Some(TimerCommand::Stopwatch);
    }

    let (spec, title) = split_title(rest);
    if spec.is_empty() {
        return Some(TimerCommand::Stopwatch);
    }

    let lower = spec.to_ascii_lowercase();
    match lower.as_str() {
        "p" | "pause" | "resume" => return Some(TimerCommand::PauseResume),
        "r" | "restart" | "reset" => return Some(TimerCommand::Restart),
        "s" | "stop" | "0" => return Some(TimerCommand::Stop),
        "pomo" | "pomodoro" => {
            return Some(TimerCommand::Pomodoro {
                work_secs: 25 * 60,
                rest_secs: 5 * 60,
                title,
            });
        }
        _ => {}
    }

    if let Some((hour, minute)) = parse_ampm_clock(spec) {
        return Some(TimerCommand::CountdownToClock {
            hour,
            minute,
            title,
        });
    }

    let tokens: Vec<&str> = spec.split_whitespace().collect();
    if tokens.len() == 2 {
        let work_secs = parse_duration_token_secs(tokens[0])?;
        let rest_secs = parse_duration_token_secs(tokens[1])?;
        if work_secs == 0 || rest_secs == 0 {
            return None;
        }
        return Some(TimerCommand::Pomodoro {
            work_secs,
            rest_secs,
            title,
        });
    }
    if tokens.len() > 2 {
        return None;
    }

    // Distinguish 24-hour clock time (e.g. 21:15) from mm:ss countdown (e.g. 3:30)
    if let Some((left, right)) = spec.split_once(':') {
        if !right.contains(':') && right.len() == 2 {
            if let (Ok(h), Ok(m)) = (left.parse::<u32>(), right.parse::<u32>()) {
                if (13..=23).contains(&h) && m < 60 {
                    return Some(TimerCommand::CountdownToClock {
                        hour: h,
                        minute: m,
                        title,
                    });
                }
            }
        }
    }

    let duration_secs = parse_duration_token_secs(spec)?;
    if duration_secs == 0 {
        Some(TimerCommand::Stop)
    } else {
        Some(TimerCommand::Countdown {
            duration_secs,
            title,
        })
    }
}

#[derive(Clone, Debug)]
enum TimerMode {
    None,
    Stopwatch {
        elapsed_secs: f64,
    },
    Countdown {
        total_secs: f64,
        remaining_secs: f64,
    },
    Pomodoro {
        work_secs: f64,
        rest_secs: f64,
        phase: PomodoroPhase,
        remaining_secs: f64,
    },
}

#[derive(Clone, Debug)]
pub struct TimerState {
    status: TimerStatus,
    mode: TimerMode,
    title: Option<String>,
}

impl Default for TimerState {
    fn default() -> Self {
        Self {
            status: TimerStatus::Idle,
            mode: TimerMode::None,
            title: None,
        }
    }
}

fn format_clock(total_secs: u64) -> String {
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

impl TimerState {
    pub fn status(&self) -> TimerStatus {
        self.status
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn pomodoro_phase(&self) -> Option<PomodoroPhase> {
        if self.status == TimerStatus::Idle {
            return None;
        }
        match self.mode {
            TimerMode::Pomodoro { phase, .. } => Some(phase),
            _ => None,
        }
    }

    pub fn is_stopwatch(&self) -> bool {
        self.status != TimerStatus::Idle && matches!(self.mode, TimerMode::Stopwatch { .. })
    }

    pub fn execute(&mut self, cmd: TimerCommand, now_local: DateTime<Local>) {
        match cmd {
            TimerCommand::Stopwatch => {
                self.status = TimerStatus::Running;
                self.mode = TimerMode::Stopwatch { elapsed_secs: 0.0 };
                self.title = None;
            }
            TimerCommand::Countdown {
                duration_secs,
                title,
            } => {
                if duration_secs == 0 {
                    self.stop();
                    return;
                }
                let secs = duration_secs as f64;
                self.status = TimerStatus::Running;
                self.mode = TimerMode::Countdown {
                    total_secs: secs,
                    remaining_secs: secs,
                };
                self.title = title;
            }
            TimerCommand::CountdownToClock {
                hour,
                minute,
                title,
            } => {
                let now_secs = now_local.num_seconds_from_midnight() as i64;
                let target_secs = (hour * 3600 + minute * 60) as i64;
                let mut diff = target_secs - now_secs;
                if diff <= 0 {
                    diff += 24 * 3600;
                }
                let secs = diff as f64;
                self.status = TimerStatus::Running;
                self.mode = TimerMode::Countdown {
                    total_secs: secs,
                    remaining_secs: secs,
                };
                self.title = title;
            }
            TimerCommand::Pomodoro {
                work_secs,
                rest_secs,
                title,
            } => {
                self.status = TimerStatus::Running;
                self.mode = TimerMode::Pomodoro {
                    work_secs: work_secs as f64,
                    rest_secs: rest_secs as f64,
                    phase: PomodoroPhase::Work,
                    remaining_secs: work_secs as f64,
                };
                self.title = title;
            }
            TimerCommand::PauseResume => self.toggle_pause(),
            TimerCommand::Restart => self.restart(),
            TimerCommand::Stop => self.stop(),
        }
    }

    pub fn tick(&mut self, dt_secs: f64) -> Option<TimerAlert> {
        if self.status != TimerStatus::Running || dt_secs <= 0.0 || !dt_secs.is_finite() {
            return None;
        }

        match &mut self.mode {
            TimerMode::None => None,
            TimerMode::Stopwatch { elapsed_secs } => {
                *elapsed_secs += dt_secs;
                None
            }
            TimerMode::Countdown {
                total_secs,
                remaining_secs,
            } => {
                *remaining_secs -= dt_secs;
                if *remaining_secs <= 0.0 {
                    *remaining_secs = 0.0;
                    self.status = TimerStatus::Finished;
                    Some(TimerAlert {
                        title: self
                            .title
                            .clone()
                            .unwrap_or_else(|| "Timer".to_string()),
                        is_pomodoro: false,
                        phase_just_finished: None,
                        duration_secs: total_secs.round() as u64,
                    })
                } else {
                    None
                }
            }
            TimerMode::Pomodoro {
                work_secs,
                rest_secs,
                phase,
                remaining_secs,
            } => {
                *remaining_secs -= dt_secs;
                if *remaining_secs <= 0.0 {
                    let finished = *phase;
                    let finished_secs = match finished {
                        PomodoroPhase::Work => {
                            *phase = PomodoroPhase::Rest;
                            *remaining_secs = *rest_secs;
                            *work_secs
                        }
                        PomodoroPhase::Rest => {
                            *phase = PomodoroPhase::Work;
                            *remaining_secs = *work_secs;
                            *rest_secs
                        }
                    };
                    let default_title = match finished {
                        PomodoroPhase::Work => "Pomodoro Work",
                        PomodoroPhase::Rest => "Pomodoro Rest",
                    };
                    Some(TimerAlert {
                        title: self
                            .title
                            .clone()
                            .unwrap_or_else(|| default_title.to_string()),
                        is_pomodoro: true,
                        phase_just_finished: Some(finished),
                        duration_secs: finished_secs.round() as u64,
                    })
                } else {
                    None
                }
            }
        }
    }

    pub fn toggle_pause(&mut self) {
        match self.status {
            TimerStatus::Running => self.status = TimerStatus::Paused,
            TimerStatus::Paused => self.status = TimerStatus::Running,
            TimerStatus::Idle | TimerStatus::Finished => {}
        }
    }

    pub fn restart(&mut self) {
        match &mut self.mode {
            TimerMode::None => {}
            TimerMode::Stopwatch { elapsed_secs } => {
                *elapsed_secs = 0.0;
                self.status = TimerStatus::Running;
            }
            TimerMode::Countdown {
                total_secs,
                remaining_secs,
            } => {
                *remaining_secs = *total_secs;
                self.status = TimerStatus::Running;
            }
            TimerMode::Pomodoro {
                work_secs,
                phase,
                remaining_secs,
                ..
            } => {
                *phase = PomodoroPhase::Work;
                *remaining_secs = *work_secs;
                self.status = TimerStatus::Running;
            }
        }
    }

    pub fn stop(&mut self) {
        self.status = TimerStatus::Idle;
        self.mode = TimerMode::None;
        self.title = None;
    }

    pub fn display_clock(&self) -> String {
        match self.mode {
            TimerMode::None => "00:00".to_string(),
            TimerMode::Stopwatch { elapsed_secs } => format_clock(elapsed_secs.floor().max(0.0) as u64),
            TimerMode::Countdown { remaining_secs, .. }
            | TimerMode::Pomodoro { remaining_secs, .. } => {
                format_clock(remaining_secs.ceil().max(0.0) as u64)
            }
        }
    }

    pub fn progress_fraction(&self) -> Option<f32> {
        match self.mode {
            TimerMode::None | TimerMode::Stopwatch { .. } => None,
            TimerMode::Countdown {
                total_secs,
                remaining_secs,
            } => {
                if total_secs <= 0.0 {
                    Some(1.0)
                } else {
                    Some(((total_secs - remaining_secs) / total_secs).clamp(0.0, 1.0) as f32)
                }
            }
            TimerMode::Pomodoro {
                work_secs,
                rest_secs,
                phase,
                remaining_secs,
            } => {
                let total = match phase {
                    PomodoroPhase::Work => work_secs,
                    PomodoroPhase::Rest => rest_secs,
                };
                if total <= 0.0 {
                    Some(1.0)
                } else {
                    Some(((total - remaining_secs) / total).clamp(0.0, 1.0) as f32)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn parses_all_antinote_timer_syntaxes() {
        assert_eq!(parse_timer_command("timer"), Some(TimerCommand::Stopwatch));
        assert_eq!(
            parse_timer_command("timer 3.5"),
            Some(TimerCommand::Countdown {
                duration_secs: 210,
                title: None,
            })
        );
        assert_eq!(
            parse_timer_command("timer 3:30"),
            Some(TimerCommand::Countdown {
                duration_secs: 210,
                title: None,
            })
        );
        assert_eq!(
            parse_timer_command("timer 9AM"),
            Some(TimerCommand::CountdownToClock {
                hour: 9,
                minute: 0,
                title: None,
            })
        );
        assert_eq!(
            parse_timer_command("timer 21:15"),
            Some(TimerCommand::CountdownToClock {
                hour: 21,
                minute: 15,
                title: None,
            })
        );
        assert_eq!(
            parse_timer_command("timer 5: Errands: bank, post office"),
            Some(TimerCommand::Countdown {
                duration_secs: 300,
                title: Some("Errands: bank, post office".into()),
            })
        );
        assert_eq!(
            parse_timer_command("timer 5 1"),
            Some(TimerCommand::Pomodoro {
                work_secs: 300,
                rest_secs: 60,
                title: None,
            })
        );
        assert_eq!(
            parse_timer_command("timer pomo"),
            Some(TimerCommand::Pomodoro {
                work_secs: 1500,
                rest_secs: 300,
                title: None,
            })
        );
        assert_eq!(parse_timer_command("timer p"), Some(TimerCommand::PauseResume));
        assert_eq!(parse_timer_command("timer r"), Some(TimerCommand::Restart));
        assert_eq!(parse_timer_command("timer s"), Some(TimerCommand::Stop));
        assert_eq!(parse_timer_command("timer 0"), Some(TimerCommand::Stop));
        assert_eq!(parse_timer_command("timers 5"), None);
    }

    #[test]
    fn timer_state_lifecycle_countdown_pomodoro_and_stopwatch() {
        let now = Local.with_ymd_and_hms(2026, 6, 1, 8, 0, 0).unwrap();
        let mut state = TimerState::default();
        assert_eq!(state.status(), TimerStatus::Idle);

        state.execute(
            TimerCommand::Countdown {
                duration_secs: 60,
                title: Some("Tea".into()),
            },
            now,
        );
        assert_eq!(state.status(), TimerStatus::Running);
        assert_eq!(state.title(), Some("Tea"));
        assert_eq!(state.display_clock(), "01:00");
        assert_eq!(state.tick(30.0), None);
        assert_eq!(state.display_clock(), "00:30");
        assert!((state.progress_fraction().unwrap() - 0.5).abs() < 1e-5);

        state.toggle_pause();
        assert_eq!(state.status(), TimerStatus::Paused);
        assert_eq!(state.tick(30.0), None);
        state.toggle_pause();
        let alert = state.tick(30.0).unwrap();
        assert_eq!(alert.title, "Tea");
        assert!(!alert.is_pomodoro);
        assert_eq!(state.status(), TimerStatus::Finished);

        // Pomodoro transitions Work -> Rest -> Work
        state.execute(
            TimerCommand::Pomodoro {
                work_secs: 10,
                rest_secs: 5,
                title: None,
            },
            now,
        );
        assert_eq!(state.pomodoro_phase(), Some(PomodoroPhase::Work));
        let work_done = state.tick(10.0).unwrap();
        assert_eq!(work_done.phase_just_finished, Some(PomodoroPhase::Work));
        assert_eq!(state.pomodoro_phase(), Some(PomodoroPhase::Rest));
        assert_eq!(state.status(), TimerStatus::Running);

        let rest_done = state.tick(5.0).unwrap();
        assert_eq!(rest_done.phase_just_finished, Some(PomodoroPhase::Rest));
        assert_eq!(state.pomodoro_phase(), Some(PomodoroPhase::Work));

        // Countdown to clock (9:00 AM from 8:00 AM = 3600s)
        state.execute(
            TimerCommand::CountdownToClock {
                hour: 9,
                minute: 0,
                title: None,
            },
            now,
        );
        assert_eq!(state.display_clock(), "1:00:00");

        // Stopwatch
        state.execute(TimerCommand::Stopwatch, now);
        assert!(state.is_stopwatch());
        assert_eq!(state.progress_fraction(), None);
        assert_eq!(state.tick(65.0), None);
        assert_eq!(state.display_clock(), "01:05");
        state.restart();
        assert_eq!(state.display_clock(), "00:00");
        state.stop();
        assert_eq!(state.status(), TimerStatus::Idle);
    }
}
