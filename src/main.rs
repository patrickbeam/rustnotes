use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use rune::{App, AppHandle, AppSpec, Titlebar};
use rustnotes::domain::Settings;
use rustnotes::integrations::{
    execute_url_action, parse_antinote_url, UrlAction, UrlActionOutcome,
};
use rustnotes::storage::{create_backup, NoteStore};
use rustnotes::ui::app::{
    on_key_capture, on_modifiers, poll, scene_bullets, scene_math, scene_search, scene_settings,
    scene_void, view, AppLaunchConfig, IpcRequest, RustNotesApp,
};
use rustnotes::ui::fonts::{APP_FAMILIES, APP_FONTS};

#[derive(Clone, Debug, Default)]
struct CliArgs {
    data_dir: Option<PathBuf>,
    url: Option<String>,
    reset_settings: bool,
    debug: bool,
    demo: bool,
    exit_after_ms: Option<u64>,
    show_help: bool,
    rune_args: Vec<String>,
}

fn parse_cli_args<I: IntoIterator<Item = String>>(iter: I) -> Result<CliArgs, String> {
    let mut args = CliArgs::default();
    let mut it = iter.into_iter();
    if let Some(bin) = it.next() {
        args.rune_args.push(bin);
    }
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--data-dir" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--data-dir requires a path argument".to_owned())?;
                args.data_dir = Some(PathBuf::from(val));
            }
            "--url" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--url requires an antinote:// URL".to_owned())?;
                args.url = Some(val);
            }
            "--reset-settings" => args.reset_settings = true,
            "--debug" => args.debug = true,
            "--demo" => args.demo = true,
            "--exit-after-ms" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--exit-after-ms requires milliseconds".to_owned())?;
                let ms: u64 = val
                    .parse()
                    .map_err(|_| format!("Invalid --exit-after-ms value '{val}'"))?;
                args.exit_after_ms = Some(ms);
            }
            "-h" | "--help" => args.show_help = true,
            // Forward Rune's built-in headless tooling flags (`--snap`, `--tree`, `--scene`, etc.)
            "--snap" | "--tree" | "--scene" | "--size" | "--scale" | "--at" | "--script"
            | "--frames" | "--every" | "--strip" | "--video" | "--trace" | "--window" => {
                args.rune_args.push(arg);
                if let Some(val) = it.next() {
                    args.rune_args.push(val);
                }
            }
            "--settle" | "--list-scenes" | "--list-windows" | "--keys" | "--pointer"
            | "--realtime" | "--dark" | "--light" | "--chrome" => {
                args.rune_args.push(arg);
            }
            other if other.starts_with("antinote://") => {
                args.url = Some(other.to_owned());
            }
            other => {
                return Err(format!("Unknown argument: '{other}' (run with --help)"));
            }
        }
    }
    Ok(args)
}

fn default_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("rustnotes")
}

/// Normalize AntiNote v2 alias query params (like `searchTerm=...`) before URL parsing.
fn normalize_url_aliases(raw: &str) -> String {
    if let Ok(mut parsed) = url::Url::parse(raw.trim()) {
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(k, v)| {
                let key = if k.eq_ignore_ascii_case("searchterm") {
                    "term".to_owned()
                } else {
                    k.into_owned()
                };
                (key, v.into_owned())
            })
            .collect();
        if !pairs.is_empty() {
            parsed.query_pairs_mut().clear().extend_pairs(pairs);
            return parsed.to_string();
        }
    }
    raw.to_owned()
}

fn try_send_ipc_url(sock_path: &Path, raw_url: &str) -> Option<String> {
    let mut stream = UnixStream::connect(sock_path).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    writeln!(stream, "{raw_url}").ok()?;
    let _ = stream.flush();
    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    let _ = reader.read_line(&mut reply);
    Some(reply.trim().to_owned())
}

fn spawn_ipc_server(
    sock_path: PathBuf,
    data_dir: PathBuf,
    tx: mpsc::Sender<IpcRequest>,
    handle: AppHandle<RustNotesApp>,
) {
    if sock_path.exists() {
        let _ = std::fs::remove_file(&sock_path);
    }
    let Ok(listener) = UnixListener::bind(&sock_path) else {
        return;
    };

    thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(stream) = conn else {
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let normalized = normalize_url_aliases(line.trim());
            let mut stream = reader.into_inner();
            match parse_antinote_url(&normalized) {
                Ok(action) => {
                    let (reply_tx, reply_rx) = mpsc::channel();
                    let claimed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let is_window_only = matches!(
                        action,
                        UrlAction::Open
                            | UrlAction::Hotkey
                            | UrlAction::TogglePin
                            | UrlAction::ReloadDb
                    );
                    if tx
                        .send(IpcRequest {
                            action,
                            reply: Some(reply_tx),
                            claimed: claimed.clone(),
                        })
                        .is_ok()
                    {
                        handle.update(|_, tx| {
                            tx.request_poll();
                        });
                        let resp = match reply_rx.recv_timeout(Duration::from_millis(350)) {
                            Ok(reply) => reply,
                            Err(_) if !is_window_only => {
                                if !claimed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                                    let fallback = execute_url_offline(&data_dir, &normalized)
                                        .unwrap_or_else(|e| {
                                            format!(
                                                r#"{{"error":{}}}"#,
                                                serde_json::to_string(&e).unwrap_or_default()
                                            )
                                        });
                                    let _ = tx.send(IpcRequest {
                                        action: UrlAction::ReloadDb,
                                        reply: None,
                                        claimed: std::sync::Arc::new(
                                            std::sync::atomic::AtomicBool::new(false),
                                        ),
                                    });
                                    handle.update(|_, tx| {
                                        tx.request_poll();
                                    });
                                    fallback
                                } else {
                                    reply_rx
                                        .recv_timeout(Duration::from_secs(1))
                                        .unwrap_or_else(|_| r#"{"status":"ok"}"#.to_owned())
                                }
                            }
                            Err(_) => r#"{"status":"queued"}"#.to_owned(),
                        };
                        let _ = writeln!(stream, "{resp}");
                        let _ = stream.flush();
                    }
                }
                Err(err) => {
                    let _ = writeln!(stream, r#"{{"error":{:?}}}"#, err);
                    let _ = stream.flush();
                }
            }
        }
    });
}

fn execute_url_offline(data_dir: &Path, raw_url: &str) -> Result<String, String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("Failed to create data directory: {e}"))?;
    let mut store = NoteStore::open(&data_dir.join("notes.db"))
        .map_err(|e| format!("Failed to open DB: {e}"))?;
    let normalized = normalize_url_aliases(raw_url);
    let action = parse_antinote_url(&normalized).map_err(|e| e.to_string())?;
    let outcome = execute_url_action(&action, &mut store)?;
    match outcome {
        UrlActionOutcome::Opened => Ok(r#"{"status":"opened"}"#.to_owned()),
        UrlActionOutcome::NoteChanged(id) => {
            Ok(format!(r#"{{"status":"ok","id":"{}"}}"#, id.as_str()))
        }
        UrlActionOutcome::TogglePin => {
            let mut s = store.load_settings().unwrap_or_default();
            s.pinned = !s.pinned;
            let _ = store.save_settings(&s);
            Ok(format!(r#"{{"status":"ok","pinned":{}}}"#, s.pinned))
        }
        UrlActionOutcome::ToggleVisibility => Ok(r#"{"status":"ok","visible":true}"#.to_owned()),
        UrlActionOutcome::Reloaded => Ok(r#"{"status":"reloaded"}"#.to_owned()),
        UrlActionOutcome::SearchResults { json, .. } => Ok(json),
    }
}

fn reset_settings_with_backup(data_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("Failed to create data directory: {e}"))?;
    let db_path = data_dir.join("notes.db");
    let store = NoteStore::open(&db_path).map_err(|e| format!("Failed to open DB: {e}"))?;
    let backups_dir = data_dir.join("backups");
    let _ = create_backup(&db_path, &backups_dir, 20);
    store
        .save_settings(&Settings::default())
        .map_err(|e| format!("Failed to reset settings: {e}"))?;
    Ok(())
}

fn print_help() {
    println!(
        "rustnotes — Native Rust desktop scratchpad (Rune GPU UI)\n\
         \n\
         USAGE:\n\
         \trustnotes [OPTIONS]\n\
         \n\
         OPTIONS:\n\
         \t--data-dir <PATH>     Store database, themes, extensions, and backups in PATH\n\
         \t--url <URL>           Dispatch an antinote:// URL to a running instance or offline DB\n\
         \t--reset-settings      Back up database and reset all settings to defaults\n\
         \t--demo                Seed demo notes (math, list, sum, code, markdown) on a fresh DB\n\
         \t--debug               Print diagnostic logs to stderr\n\
         \t--exit-after-ms <MS>  Exit automatically after MS milliseconds (smoke testing)\n\
         \t--snap <PNG>          Render headlessly to PNG via Rune tooling\n\
         \t--scene <NAME>        Load a built-in scene (bullets, math, search, settings, void)\n\
         \t-h, --help            Print this help message"
    );
}

fn main() {
    rune::prewarm_gpu();

    let args = match parse_cli_args(std::env::args()) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(2);
        }
    };

    if args.show_help {
        print_help();
        return;
    }

    let data_dir = args.data_dir.unwrap_or_else(default_data_dir);
    let sock_path = data_dir.join("ipc.sock");

    if args.reset_settings {
        if let Err(err) = reset_settings_with_backup(&data_dir) {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
        if args.debug {
            eprintln!("[rustnotes] settings reset to defaults");
        }
    }

    if let Some(raw_url) = &args.url {
        let normalized = normalize_url_aliases(raw_url);
        if let Some(reply) = try_send_ipc_url(&sock_path, &normalized) {
            println!("{reply}");
            return;
        }
        let parsed = parse_antinote_url(&normalized);
        match parsed {
            Ok(UrlAction::Open) | Ok(UrlAction::Hotkey) => {
                // Fall through to launch the GUI window
            }
            _ => match execute_url_offline(&data_dir, &normalized) {
                Ok(out) => {
                    println!("{out}");
                    return;
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    std::process::exit(1);
                }
            },
        }
    }

    let is_headless_tooling = args.rune_args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--snap" | "--tree" | "--list-scenes" | "--script" | "--trace" | "--strip" | "--video"
        )
    });

    if !is_headless_tooling {
        if let Some(_reply) = try_send_ipc_url(&sock_path, "antinote://x-callback-url/open") {
            return;
        }
    }

    let _ = std::fs::create_dir_all(&data_dir);
    let initial_settings = NoteStore::open(&data_dir.join("notes.db"))
        .and_then(|s| s.load_settings())
        .unwrap_or_default();

    let win_w = initial_settings.window_width.clamp(320.0, 1400.0);
    let win_h = initial_settings.window_height.clamp(280.0, 1200.0);
    let pinned = initial_settings.restore_pin_state && initial_settings.pinned;
    let translucent = initial_settings.translucent_mode;

    let (ipc_tx, ipc_rx) = mpsc::channel();
    let launch_cfg = AppLaunchConfig {
        data_dir: data_dir.clone(),
        demo: args.demo,
        debug: args.debug,
        exit_after_ms: args.exit_after_ms,
        ipc_rx: if is_headless_tooling {
            None
        } else {
            Some(ipc_rx)
        },
    };

    let state = match RustNotesApp::new(launch_cfg) {
        Ok(app) => app,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
    };

    let spec = AppSpec {
        min_size: Some((420.0, 280.0)),
        scenes: &[
            ("bullets", scene_bullets),
            ("math", scene_math),
            ("search", scene_search),
            ("settings", scene_settings),
            ("void", scene_void),
        ],
        fonts: APP_FONTS,
        families: APP_FAMILIES,
        poll: Some(poll),
        ..AppSpec::without_init("RustNotes", (win_w, win_h), view)
    };

    let app = App::new(spec)
        .with_state(state)
        .args(args.rune_args)
        .titlebar(Titlebar::new(36.0))
        .transparent(translucent)
        .on_key_capture(on_key_capture)
        .on_modifiers(on_modifiers);

    let handle = app.handle();
    let handle_for_window = handle.clone();
    let app = app.on_window(move |wh| {
        if pinned {
            wh.set_always_on_top(true);
        }
        let wh_cloned = wh.clone();
        handle_for_window.update(move |s, _| {
            s.window_handle = Some(wh_cloned);
        });
    });

    if !is_headless_tooling {
        spawn_ipc_server(sock_path.clone(), data_dir.clone(), ipc_tx, handle);
    }

    app.run();

    if !is_headless_tooling {
        let _ = std::fs::remove_file(&sock_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_flags_cleanly() {
        let args = parse_cli_args(
            [
                "rustnotes",
                "--data-dir",
                "/tmp/rn",
                "--demo",
                "--debug",
                "--reset-settings",
                "--exit-after-ms",
                "500",
                "--url",
                "antinote://x-callback-url/open",
            ]
            .into_iter()
            .map(String::from),
        )
        .unwrap();

        assert_eq!(args.data_dir, Some(PathBuf::from("/tmp/rn")));
        assert!(args.demo);
        assert!(args.debug);
        assert!(args.reset_settings);
        assert_eq!(args.exit_after_ms, Some(500));
        assert_eq!(args.url.as_deref(), Some("antinote://x-callback-url/open"));
    }

    #[test]
    fn normalizes_search_term_alias_for_url_scheme() {
        let normalized = normalize_url_aliases(
            "antinote://x-callback-url/search?searchTerm=groceries&x-success=app://ok",
        );
        assert!(normalized.contains("term=groceries"));
        assert!(!normalized.contains("searchTerm="));
    }

    #[test]
    fn offline_url_dispatch_creates_and_searches_notes() {
        let dir = std::env::temp_dir().join(format!("rustnotes-cli-{}", uuid::Uuid::new_v4()));
        let create_resp = execute_url_offline(
            &dir,
            "antinote://x-callback-url/createNote?content=Offline%20Milestone",
        )
        .unwrap();
        assert!(create_resp.contains("\"status\":\"ok\""));

        let search_resp = execute_url_offline(
            &dir,
            "antinote://x-callback-url/search?searchTerm=Milestone",
        )
        .unwrap();
        assert!(search_resp.contains("Offline Milestone"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
