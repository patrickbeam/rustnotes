use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use eframe::egui::{self, ViewportBuilder, WindowLevel};
use rustnotes::domain::Settings;
use rustnotes::integrations::{execute_url_action, parse_antinote_url, UrlAction, UrlActionOutcome};
use rustnotes::storage::{create_backup, NoteStore};
use rustnotes::ui::app::{AppLaunchConfig, IpcRequest, RustNotesApp};
use rustnotes::ui::fonts::install_fonts;

#[derive(Clone, Debug, Default)]
struct CliArgs {
    data_dir: Option<PathBuf>,
    url: Option<String>,
    reset_settings: bool,
    debug: bool,
    demo: bool,
    exit_after_ms: Option<u64>,
    show_help: bool,
}

fn parse_cli_args<I: IntoIterator<Item = String>>(iter: I) -> Result<CliArgs, String> {
    let mut args = CliArgs::default();
    let mut it = iter.into_iter().skip(1);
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
    ctx_holder: std::sync::Arc<std::sync::Mutex<Option<egui::Context>>>,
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
                        UrlAction::Open | UrlAction::Hotkey | UrlAction::TogglePin | UrlAction::ReloadDb
                    );
                    if tx
                        .send(IpcRequest {
                            action,
                            reply: Some(reply_tx),
                            claimed: claimed.clone(),
                        })
                        .is_ok()
                    {
                        if let Ok(guard) = ctx_holder.lock() {
                            if let Some(ctx) = guard.as_ref() {
                                ctx.request_repaint();
                            }
                        }
                        let resp = match reply_rx.recv_timeout(Duration::from_millis(350)) {
                            Ok(reply) => reply,
                            Err(_) if !is_window_only => {
                                if !claimed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                                    // Wayland compositors pause frame callbacks for hidden or off-workspace
                                    // windows; execute DB-backed actions directly and tell the GUI to reload.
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
                                    if let Ok(guard) = ctx_holder.lock() {
                                        if let Some(ctx) = guard.as_ref() {
                                            ctx.request_repaint();
                                        }
                                    }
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
    let normalized = normalize_url_aliases(raw_url);
    let action: UrlAction = parse_antinote_url(&normalized)?;
    let mut store = NoteStore::open(&data_dir.join("notes.db"))
        .map_err(|e| format!("Failed to open notes database: {e}"))?;
    let outcome = execute_url_action(&action, &mut store)?;
    let out = match outcome {
        UrlActionOutcome::Opened => r#"{"status":"opened"}"#.to_owned(),
        UrlActionOutcome::NoteChanged(id) => {
            format!(r#"{{"status":"ok","id":"{}"}}"#, id.as_str())
        }
        UrlActionOutcome::TogglePin => {
            let mut settings = store.load_settings().unwrap_or_default();
            settings.pinned = !settings.pinned;
            let _ = store.save_settings(&settings);
            format!(r#"{{"status":"ok","pinned":{}}}"#, settings.pinned)
        }
        UrlActionOutcome::ToggleVisibility => r#"{"status":"no-gui-instance"}"#.to_owned(),
        UrlActionOutcome::Reloaded => r#"{"status":"reloaded"}"#.to_owned(),
        UrlActionOutcome::SearchResults { json, .. } => json,
    };
    Ok(out)
}

fn print_help() {
    println!(
        "rustnotes v{}\n\n\
         USAGE:\n  \
           rustnotes [OPTIONS]\n\n\
         OPTIONS:\n  \
           --data-dir <PATH>      Override data directory (default: ~/.local/share/rustnotes)\n  \
           --url <antinote://..>  Dispatch URL action to running instance or offline store\n  \
           --reset-settings       Back up database and reset settings to defaults\n  \
           --demo                 Seed showcase notes if data directory is fresh\n  \
           --debug                Enable debug logging on stderr\n  \
           --exit-after-ms <MS>   Exit GUI cleanly after N milliseconds\n  \
           -h, --help             Show this help message",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() {
    let cli = match parse_cli_args(std::env::args()) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(2);
        }
    };

    if cli.show_help {
        print_help();
        return;
    }

    let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
    let sock_path = data_dir.join("ipc.sock");

    if cli.reset_settings {
        let db_path = data_dir.join("notes.db");
        if db_path.exists() {
            let _ = create_backup(&db_path, &data_dir.join("backups"), 20);
        }
        match NoteStore::open(&db_path) {
            Ok(store) => {
                if let Err(err) = store.save_settings(&Settings::default()) {
                    eprintln!("error: failed to reset settings: {err}");
                    std::process::exit(1);
                }
                println!("Settings reset to defaults (backup created).");
            }
            Err(err) => {
                eprintln!("error: failed to open database: {err}");
                std::process::exit(1);
            }
        }
        if cli.url.is_none() {
            return;
        }
    }

    if let Some(raw_url) = cli.url {
        let normalized = normalize_url_aliases(&raw_url);
        if let Some(reply) = try_send_ipc_url(&sock_path, &normalized) {
            if !reply.is_empty() {
                println!("{reply}");
            }
            return;
        }
        match execute_url_offline(&data_dir, &normalized) {
            Ok(output) => {
                println!("{output}");
                return;
            }
            Err(err) => {
                eprintln!("error: {err}");
                std::process::exit(1);
            }
        }
    }

    if cli.exit_after_ms.is_none() && try_send_ipc_url(&sock_path, "antinote://").is_some() {
        return;
    }

    if let Err(err) = std::fs::create_dir_all(&data_dir) {
        eprintln!("error: cannot create data directory {}: {err}", data_dir.display());
        std::process::exit(1);
    }

    let initial_settings = NoteStore::open(&data_dir.join("notes.db"))
        .and_then(|s| s.load_settings())
        .unwrap_or_default();

    let (ipc_tx, ipc_rx) = mpsc::channel();
    let ctx_holder = std::sync::Arc::new(std::sync::Mutex::new(None::<egui::Context>));

    let mut viewport = ViewportBuilder::default()
        .with_title("RustNotes")
        .with_inner_size([initial_settings.window_width, initial_settings.window_height])
        .with_min_inner_size([340.0, 320.0])
        .with_fullsize_content_view(true)
        .with_title_shown(false)
        .with_titlebar_shown(false)
        .with_transparent(initial_settings.translucent_mode);

    if initial_settings.restore_pin_state && initial_settings.pinned {
        viewport = viewport.with_window_level(WindowLevel::AlwaysOnTop);
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let exit_after_ms = cli.exit_after_ms;
    let ipc_data_dir = data_dir.clone();
    let launch_cfg = AppLaunchConfig {
        data_dir,
        demo: cli.demo,
        debug: cli.debug,
        exit_after_ms,
        ipc_rx: Some(ipc_rx),
    };

    let sock_for_ipc = sock_path.clone();
    let sock_for_close = sock_path.clone();
    let run_result = eframe::run_native(
        "RustNotes",
        native_options,
        Box::new(move |cc| {
            install_fonts(&cc.egui_ctx);
            if let Ok(mut guard) = ctx_holder.lock() {
                *guard = Some(cc.egui_ctx.clone());
            }
            let app = RustNotesApp::new(launch_cfg)?;
            spawn_ipc_server(sock_for_ipc, ipc_data_dir, ipc_tx, ctx_holder.clone());
            if let Some(ms) = exit_after_ms {
                let close_ctx = cc.egui_ctx.clone();
                let sock_cleanup = sock_for_close.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(ms));
                    close_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    close_ctx.request_repaint();
                    thread::sleep(Duration::from_millis(200));
                    let _ = std::fs::remove_file(&sock_cleanup);
                    std::process::exit(0);
                });
            }
            Ok(Box::new(app))
        }),
    );

    let _ = std::fs::remove_file(&sock_path);

    if let Err(err) = run_result {
        eprintln!("error: failed to launch GUI: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_search_term_alias_for_url_scheme() {
        let norm = normalize_url_aliases("antinote://x-callback-url/search?searchTerm=Hello%20World");
        let parsed = parse_antinote_url(&norm).unwrap();
        assert_eq!(
            parsed,
            UrlAction::Search {
                term: "Hello World".into(),
                x_success: None,
            }
        );
    }

    #[test]
    fn parses_cli_flags_cleanly() {
        let args = parse_cli_args(vec![
            "rustnotes".into(),
            "--data-dir".into(),
            "/tmp/test_rn".into(),
            "--demo".into(),
            "--debug".into(),
            "--exit-after-ms".into(),
            "500".into(),
        ])
        .unwrap();
        assert_eq!(args.data_dir, Some(PathBuf::from("/tmp/test_rn")));
        assert!(args.demo);
        assert!(args.debug);
        assert_eq!(args.exit_after_ms, Some(500));
    }

    #[test]
    fn offline_url_dispatch_creates_and_searches_notes() {
        let dir = std::env::temp_dir().join(format!("rustnotes-cli-{}", uuid::Uuid::new_v4()));
        let created = execute_url_offline(
            &dir,
            "antinote://x-callback-url/createNote?content=Hello%20AntiNote",
        )
        .unwrap();
        assert!(created.contains("\"status\":\"ok\""));

        let found = execute_url_offline(
            &dir,
            "antinote://x-callback-url/search?searchTerm=Hello",
        )
        .unwrap();
        assert!(found.contains("Hello AntiNote"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
