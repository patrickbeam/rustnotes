use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use rune::{App, AppHandle, AppSpec, Titlebar};
use rustnotes::domain::Settings;
use rustnotes::integrations::{
    check_for_update, execute_url_action, install_update, parse_antinote_url, run_sync_once,
    InstallTarget, SyncConfig, UpdateCheckOutcome, UrlAction, UrlActionOutcome, CURRENT_VERSION,
};
use rustnotes::storage::{create_backup, NoteStore};
use rustnotes::ui::app::{
    native_menu_items, on_key_capture, on_modifiers, poll, scene_bullets, scene_image, scene_math,
    scene_search, scene_settings, scene_void, view, AppLaunchConfig, IpcRequest, RustNotesApp,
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
    show_version: bool,
    check_update: bool,
    apply_update: bool,
    run_sync: bool,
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
            "-V" | "--version" => args.show_version = true,
            "--check-update" => args.check_update = true,
            "--update" => args.apply_update = true,
            "--sync" => args.run_sync = true,
            // Forward Rune's built-in headless tooling flags (`--snap`, `--tree`, `--scene`, etc.)
            "--snap" | "--tree" | "--scene" | "--size" | "--scale" | "--at" | "--script"
            | "--frames" | "--every" | "--strip" | "--video" | "--trace" | "--window"
            | "--theme" => {
                args.rune_args.push(arg);
                if let Some(val) = it.next() {
                    args.rune_args.push(val);
                }
            }
            "--light" => {
                args.rune_args.push("--theme".to_owned());
                args.rune_args.push("light".to_owned());
            }
            "--dark" => {
                args.rune_args.push("--theme".to_owned());
                args.rune_args.push("dark".to_owned());
            }
            "--settle" | "--list-scenes" | "--list-windows" | "--keys" | "--pointer"
            | "--realtime" | "--chrome" => {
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
         \t--check-update        Check GitHub Releases for a newer version\n\
         \t--update              Download, verify, and install the latest release\n\
         \t--sync                Run a one-shot cloud sync against the configured Worker\n\
         \t-V, --version         Print version information\n\
         \t-h, --help            Print this help message"
    );
}

fn main() {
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

    if args.show_version {
        println!("rustnotes {CURRENT_VERSION}");
        return;
    }

    let custom_data_dir = args.data_dir.clone();
    let data_dir = args.data_dir.unwrap_or_else(default_data_dir);

    if args.run_sync {
        if let Err(err) = std::fs::create_dir_all(&data_dir) {
            eprintln!("error: failed to create data directory: {err}");
            std::process::exit(1);
        }
        let mut store = match NoteStore::open(&data_dir.join("notes.db")) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error: failed to open DB: {err}");
                std::process::exit(1);
            }
        };
        let settings = store.load_settings().unwrap_or_default();
        let cfg = match SyncConfig::from_settings_ignoring_gate(&settings) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
        };
        match run_sync_once(&mut store, &data_dir, &cfg) {
            Ok(sum) => {
                println!(
                    "Synced: {} pushed, {} pulled, {} conflicts, {} images up, {} images down (cursor {})",
                    sum.pushed,
                    sum.pulled,
                    sum.conflicts,
                    sum.images_uploaded,
                    sum.images_downloaded,
                    sum.cursor
                );
                return;
            }
            Err(err) => {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
        }
    }

    if args.check_update {
        match check_for_update() {
            Ok(UpdateCheckOutcome::UpToDate { current }) => {
                println!("Up to date (v{current})");
                return;
            }
            Ok(UpdateCheckOutcome::Available(update)) => {
                println!(
                    "Update available: v{CURRENT_VERSION} -> v{} ({})",
                    update.version, update.html_url
                );
                return;
            }
            Err(err) => {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
        }
    }

    if args.apply_update {
        match check_for_update() {
            Ok(UpdateCheckOutcome::UpToDate { current }) => {
                println!("Up to date (v{current})");
                return;
            }
            Ok(UpdateCheckOutcome::Available(update)) => {
                let target = match InstallTarget::detect_current_exe() {
                    Ok(t) => t,
                    Err(err) => {
                        eprintln!("error: {err}");
                        std::process::exit(1);
                    }
                };
                match install_update(&update, &data_dir, &target) {
                    Ok(installed) => {
                        println!(
                            "Updated rustnotes v{CURRENT_VERSION} -> v{}",
                            installed.version
                        );
                        return;
                    }
                    Err(err) => {
                        eprintln!("error: {err}");
                        std::process::exit(1);
                    }
                }
            }
            Err(err) => {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
        }
    }

    rune::prewarm_gpu();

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
        custom_data_dir,
        demo: args.demo,
        debug: args.debug,
        auto_update_check: !is_headless_tooling,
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
            ("image", scene_image),
            ("math", scene_math),
            ("search", scene_search),
            ("settings", scene_settings),
            ("void", scene_void),
        ],
        fonts: APP_FONTS,
        families: APP_FAMILIES,
        setup: Some(|s, waker| s.set_image_waker(waker)),
        poll: Some(poll),
        ..AppSpec::without_init("RustNotes", (win_w, win_h), view)
    };

    let mut app = App::new(spec)
        .with_state(state)
        .args(args.rune_args)
        .transparent(translucent)
        .on_key_capture(on_key_capture)
        .on_modifiers(on_modifiers);

    if cfg!(target_os = "macos") {
        app = app.titlebar(Titlebar::new(36.0));
    }

    if cfg!(target_os = "macos") || is_headless_tooling {
        app = native_menu_items().into_iter().fold(app, App::menu_item);
    }

    let handle = app.handle();
    let handle_for_app = handle.clone();
    handle.update(move |s, _| {
        s.app_handle = Some(handle_for_app);
    });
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
    fn parses_version_and_update_cli_flags() {
        let short_v = parse_cli_args(["rustnotes", "-V"].into_iter().map(String::from)).unwrap();
        assert!(short_v.show_version);
        assert!(!short_v.check_update);
        assert!(!short_v.apply_update);

        let long_v =
            parse_cli_args(["rustnotes", "--version"].into_iter().map(String::from)).unwrap();
        assert!(long_v.show_version);

        let check = parse_cli_args(["rustnotes", "--check-update"].into_iter().map(String::from))
            .unwrap();
        assert!(check.check_update);
        assert!(!check.apply_update);

        let apply = parse_cli_args(
            ["rustnotes", "--update", "--data-dir", "/tmp/rn-upd"]
                .into_iter()
                .map(String::from),
        )
        .unwrap();
        assert!(apply.apply_update);
        assert_eq!(apply.data_dir, Some(PathBuf::from("/tmp/rn-upd")));

        let sync = parse_cli_args(["rustnotes", "--sync"].into_iter().map(String::from)).unwrap();
        assert!(sync.run_sync);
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

    #[test]
    fn translates_light_and_dark_flags_to_rune_theme_args() {
        let light = parse_cli_args(["rustnotes", "--light", "--scene", "bullets"].map(String::from))
            .unwrap();
        assert_eq!(
            light.rune_args,
            vec!["rustnotes", "--theme", "light", "--scene", "bullets"]
        );

        let dark = parse_cli_args(["rustnotes", "--dark"].map(String::from)).unwrap();
        assert_eq!(dark.rune_args, vec!["rustnotes", "--theme", "dark"]);

        let explicit = parse_cli_args(["rustnotes", "--theme", "light"].map(String::from)).unwrap();
        assert_eq!(explicit.rune_args, vec!["rustnotes", "--theme", "light"]);
    }
}
