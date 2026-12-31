//! Frozen release evaluation harness for the rustnotes hillclimb.
//!
//! Run via:
//!   cargo run --release --features rune/tooling --example hillclimb_eval -- \
//!     --fixtures .hillclimb/fixtures --out .hillclimb/eval.json

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rune::{
    App, AppSpec, ClipboardContent, ClipboardImage, Env, Key, KeyEvent, Mods, Runtime,
};
use rustnotes::domain::Settings;
use rustnotes::engine::checklist::{parse_list_lines, LineMarkerKind};
use rustnotes::engine::keyword::parse_header;
use rustnotes::engine::markdown::{parse_document, LineKind};
use rustnotes::integrations::ocr::{is_supported_image_path, ocr_image_file};
use rustnotes::storage::{
    import_image_file, is_supported_image_file, resolve_image_path, restore_backup,
    save_image_bytes, NoteStore,
};
use rustnotes::ui::app::{
    encode_rgba_to_png, on_key_capture, on_modifiers, poll, view, AppLaunchConfig, RustNotesApp,
};
use rustnotes::ui::editor::{
    build_note_decorations, handle_pane_input_key, CursorPlacement, PRIMARY_EDITOR_KEY,
};
use rustnotes::ui::fonts::{APP_FAMILIES, APP_FONTS};
use rustnotes::ui::search_pane::SearchPaneState;
use rustnotes::ui::theme::ThemeRegistry;
use serde::Serialize;

const BENCH_RUNS: usize = 7;

#[derive(Serialize)]
struct BenchStat {
    median: f64,
    min: f64,
    max: f64,
    runs: Vec<f64>,
    work_count: usize,
    error_count: usize,
}

#[derive(Serialize)]
struct CheckItem {
    name: String,
    passed: bool,
    detail: String,
}

#[derive(Serialize)]
struct CheckSuite {
    passed: usize,
    total: usize,
    items: Vec<CheckItem>,
}

#[derive(Serialize)]
struct EvalReport {
    bench_runs: usize,
    speed: SpeedReport,
    usability: UsabilityReport,
    markdown: MarkdownReport,
    images: ImagesReport,
    safety: SafetyReport,
    startup_search: StartupSearchReport,
    total_errors: usize,
    total_work_items: usize,
}

#[derive(Serialize)]
struct SpeedReport {
    keystroke_heavy_1500_p95_ms: BenchStat,
    keystroke_easy_20_p95_ms: BenchStat,
    note_switch_1000_p95_ms: BenchStat,
    note_switch_10_p95_ms: BenchStat,
    ui_paste_png_ms: BenchStat,
    ui_file_drop_4_ms: BenchStat,
    ui_ocr_trigger_ms: BenchStat,
    ocr_completed_count: usize,
    png_4k_bytes: usize,
    png_4k_encode_ms: f64,
}

#[derive(Serialize)]
struct UsabilityReport {
    image_layout_shift_max_px: f64,
    image_layout_shifts_px: Vec<f64>,
    workflow_checks: CheckSuite,
}

#[derive(Serialize)]
struct MarkdownReport {
    conformance_checks: CheckSuite,
    live_preview_checks: CheckSuite,
    ergonomics_checks: CheckSuite,
}

#[derive(Serialize)]
struct ImagesReport {
    format_ingest_checks: CheckSuite,
    cache_lifecycle_checks: CheckSuite,
}

#[derive(Serialize)]
struct SafetyReport {
    durability_checks: CheckSuite,
    undo_checks: CheckSuite,
    backup_zip_checks: CheckSuite,
}

#[derive(Serialize)]
struct StartupSearchReport {
    cold_init_1000_ms: BenchStat,
    cold_init_10_ms: BenchStat,
    search_1000_p95_ms: BenchStat,
    search_10_p95_ms: BenchStat,
    search_pane_filter_1000_ms: BenchStat,
    search_relevance_checks: CheckSuite,
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rustnotes-hc-{tag}-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn compute_stat(mut runs: Vec<f64>, work_count: usize, error_count: usize) -> BenchStat {
    let orig = runs.clone();
    runs.sort_by(|a, b| a.total_cmp(b));
    let median = runs[runs.len() / 2];
    let min = runs[0];
    let max = runs[runs.len() - 1];
    BenchStat {
        median,
        min,
        max,
        runs: orig,
        work_count,
        error_count,
    }
}

fn p95_ms(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    let idx = ((samples.len() as f64) * 0.95).ceil() as usize;
    let idx = idx.saturating_sub(1).min(samples.len().saturating_sub(1));
    samples[idx]
}

fn make_runtime(app: RustNotesApp, size: (f32, f32), scale: f32) -> Runtime<RustNotesApp> {
    let spec = AppSpec {
        fonts: APP_FONTS,
        families: APP_FAMILIES,
        setup: Some(|s: &mut RustNotesApp, waker| s.set_image_waker(waker)),
        poll: Some(poll),
        ..AppSpec::without_init("RustNotes", size, view)
    };
    let mut rt = App::new(spec)
        .with_state(app)
        .on_key_capture(on_key_capture)
        .on_modifiers(on_modifiers)
        .headless_runtime(
            size,
            Env {
                system_dark: true,
                scale,
            },
        );
    rt.frame(0.0);
    rt
}

fn find_el(rt: &Runtime<RustNotesApp>, key: &str) -> Option<rune::ElementInfo> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
}

fn is_focused(rt: &Runtime<RustNotesApp>, key: &str) -> bool {
    find_el(rt, key).is_some_and(|e| e.focused)
}

fn make_heavy_1500_line_note() -> String {
    let mut out = String::with_capacity(90_000);
    out.push_str("math: Quarterly Architecture & Budget Scratchpad\n");
    out.push_str("base_rate: 145\n");
    out.push_str("team_size: 8\n");
    out.push_str("sprint_cost: base_rate * team_size * 40 =\n");
    for block in 0..75 {
        out.push_str(&format!("\n## Section {block}: Planning & Estimates\n"));
        out.push_str(&format!(
            "Review **bold metrics** with *italic notes*, __underlined items__, ~~deprecated flags~~, and `inline_code_{block}`.\n"
        ));
        out.push_str(&format!(
            "Docs at [Spec {block}](https://example.com/spec/{block}) and bare https://rust-lang.org/learn/{block}\n"
        ));
        out.push_str(&format!(
            "> Quoted decision {block}: keep latency under 4 ms with escaped \\*stars\\*.\n"
        ));
        out.push_str("1. Primary milestone\n");
        out.push_str("  1. Sub-task alpha\n");
        out.push_str("    1. Granular verification\n");
        out.push_str("- [ ] Checklist item pending\n");
        out.push_str("- [x] Checklist item completed\n");
        out.push_str(&format!("cost_{block}: sprint_cost + {} =\n", block * 25));
        out.push_str(&format!("budget_{block}: cost_{block} + 10% =\n"));
        out.push_str("```rust\n");
        out.push_str(&format!("fn compute_{block}(x: usize) -> usize {{ x * 2 + {block} }}\n"));
        out.push_str("let total = compute_0(42); // inline comment\n");
        out.push_str("```\n");
        out.push_str("| Metric | Target | Status |\n");
        out.push_str("| --- | ---: | :---: |\n");
        out.push_str(&format!("| p95_{block} | 4.0ms | ok |\n"));
        out.push_str("---\n");
    }
    while out.lines().count() < 1500 {
        out.push_str("- Trailing scratchpad line with **bold** and `code`\n");
    }
    out
}

fn make_easy_20_line_note() -> String {
    let mut out = String::from("# Quick Scratchpad\n");
    for i in 1..20 {
        out.push_str(&format!("- Simple bullet item {i} with **bold**\n"));
    }
    out
}

fn seed_n_note_db(dir: &Path, count: usize) -> PathBuf {
    let db_path = dir.join("notes.db");
    let store = NoteStore::open(&db_path).expect("open db");
    let topics = [
        "Quarterly Roadmap",
        "Rust Performance Notes",
        "Grocery Shopping List",
        "Meeting with Engineering",
        "SQLite FTS5 Indexing",
        "GPU Rendering Pipeline",
        "Vacation Itinerary",
        "Budget Forecast",
        "Release Checklist",
        "Architecture Review",
    ];
    let filler = "Scratchpad discussion paragraph covering parser latency, GPU glyph caching, offline SQLite WAL durability, image pipeline memory limits, and keyboard navigation polish.\n".repeat(16);
    for i in 0..count {
        let topic = topics[i % topics.len()];
        let body = if i == count / 2 {
            format!("Quantum Compiler Architecture\nDetailed notes about incremental parsing and zero-copy arenas.\nTags: compiler, latency, rustnotes.\n{filler}")
        } else if i == count / 3 {
            format!("Weekly Sync Notes\nDiscussed quantum compiler benchmarks briefly during standup.\nFollow up with team next week.\n{filler}")
        } else if i == count / 4 {
            format!("Launchpad Checklist\nAlpha beta gamma delta epsilon zeta.\nVerify backup restore and telemetry flags.\n{filler}")
        } else {
            format!(
                "# {topic} #{i}\nNotes for entry {i} covering milestone alpha-{i}, budget {}, and latency targets.\n- [ ] Follow up item {i}\n- Reference https://example.com/note/{i}\n{filler}",
                (i + 1) * 15
            )
        };
        store.create_ephemeral(&body).expect("seed note");
    }
    db_path
}

fn launch_app_in(dir: &Path) -> RustNotesApp {
    RustNotesApp::new(AppLaunchConfig {
        data_dir: dir.to_path_buf(),
        custom_data_dir: Some(dir.to_path_buf()),
        demo: false,
        debug: false,
        auto_update_check: false,
        exit_after_ms: None,
        ipc_rx: None,
    })
    .expect("launch app")
}

fn bench_keystroke_latency(note_body: &str, tag: &str) -> BenchStat {
    let mut run_p95s = Vec::with_capacity(BENCH_RUNS);
    let mut total_work = 0usize;
    let mut errors = 0usize;
    let chars: Vec<char> = "the quick brown fox 1234567890".chars().collect();

    for r in 0..BENCH_RUNS {
        let dir = temp_dir(&format!("ks-{tag}-{r}"));
        let mut app = launch_app_in(&dir);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, note_body);
        app.primary_pane.pending_cursor_placement = Some(CursorPlacement::End);
        app.sync_panes_to_notes();

        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.02);

        let before_len = rt.state.primary_pane.edit.text.len();
        let mut samples = Vec::with_capacity(chars.len());
        let mut t = 0.05;
        for &ch in &chars {
            let t0 = Instant::now();
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::default(),
            });
            rt.frame(t);
            samples.push(t0.elapsed().as_secs_f64() * 1000.0);
            t += 1.0 / 60.0;
        }
        let after_len = rt.state.primary_pane.edit.text.len();
        if after_len < before_len + chars.len() {
            errors += 1;
        }
        total_work += chars.len();
        run_p95s.push(p95_ms(&mut samples));
        let _ = std::fs::remove_dir_all(&dir);
    }
    compute_stat(run_p95s, total_work, errors)
}

fn bench_note_switching(note_count: usize, tag: &str) -> BenchStat {
    let dir = temp_dir(&format!("sw-{tag}"));
    seed_n_note_db(&dir, note_count);

    let mut run_p95s = Vec::with_capacity(BENCH_RUNS);
    let mut total_work = 0usize;
    let mut errors = 0usize;

    for _ in 0..BENCH_RUNS {
        let app = launch_app_in(&dir);
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        let mut samples = Vec::with_capacity(30);
        let mut t = 0.05;

        // 10 ephemeral older/newer switches
        for i in 0..10 {
            let key_ch = if i % 2 == 0 { ']' } else { '[' };
            let t0 = Instant::now();
            rt.key(KeyEvent {
                key: Key::Command(key_ch),
                mods: Mods::CMD,
            });
            rt.frame(t);
            samples.push(t0.elapsed().as_secs_f64() * 1000.0);
            t += 1.0 / 60.0;
            total_work += 1;
        }
        // 10 slot switches (Cmd+1..9)
        for i in 0..10 {
            let digit = char::from_digit(((i % 9) + 1) as u32, 10).unwrap();
            let t0 = Instant::now();
            rt.key(KeyEvent {
                key: Key::Command(digit),
                mods: Mods::CMD,
            });
            rt.frame(t);
            samples.push(t0.elapsed().as_secs_f64() * 1000.0);
            t += 1.0 / 60.0;
            total_work += 1;
        }
        // 10 split-screen toggles (Cmd+Shift+T)
        for _ in 0..10 {
            let before = rt.state.settings.split_screen;
            let t0 = Instant::now();
            rt.key(KeyEvent {
                key: Key::Command('t'),
                mods: Mods {
                    cmd: true,
                    shift: true,
                    ..Mods::default()
                },
            });
            rt.frame(t);
            samples.push(t0.elapsed().as_secs_f64() * 1000.0);
            if rt.state.settings.split_screen == before {
                errors += 1;
            }
            t += 1.0 / 60.0;
            total_work += 1;
        }
        run_p95s.push(p95_ms(&mut samples));
    }

    let _ = std::fs::remove_dir_all(&dir);
    compute_stat(run_p95s, total_work, errors)
}

fn bench_ui_blocking_image_and_ocr(fixtures: &Path) -> (BenchStat, BenchStat, BenchStat, usize, usize, f64) {
    // 1. 4K RGBA PNG encode size & time
    let w4k = 3840u32;
    let h4k = 2160u32;
    let mut rgba4k = vec![0u8; (w4k * h4k * 4) as usize];
    for y in 0..h4k {
        let val = (y % 256) as u8;
        let row_start = (y * w4k * 4) as usize;
        for x in 0..w4k as usize {
            let idx = row_start + x * 4;
            rgba4k[idx] = val;
            rgba4k[idx + 1] = ((x / 16) % 256) as u8;
            rgba4k[idx + 2] = 180;
            rgba4k[idx + 3] = 255;
        }
    }
    let t_4k = Instant::now();
    let png_4k = encode_rgba_to_png(w4k, h4k, &rgba4k);
    let png_4k_encode_ms = t_4k.elapsed().as_secs_f64() * 1000.0;
    let png_4k_bytes = png_4k.len();

    // 2. Clipboard PNG paste UI blocking (1920x1080 fixture)
    let large_png_bytes = std::fs::read(fixtures.join("paste_1920x1080.png"))
        .expect("missing fixture paste_1920x1080.png");
    let mut paste_runs = Vec::with_capacity(BENCH_RUNS);
    let mut paste_errors = 0usize;
    for r in 0..BENCH_RUNS {
        let dir = temp_dir(&format!("paste-{r}"));
        let app = launch_app_in(&dir);
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.02);
        let clip_img = ClipboardImage::from_png(large_png_bytes.clone()).expect("valid png");
        let t0 = Instant::now();
        rt.paste_content(ClipboardContent::new("").with_image(clip_img));
        rt.frame(0.05);
        paste_runs.push(t0.elapsed().as_secs_f64() * 1000.0);

        // Allow async save to settle up to 2s
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut t = 0.08;
        while !rt.state.ephemeral[0].content.contains("![") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            rt.frame(t);
            t += 0.02;
        }
        let doc = parse_document(&rt.state.ephemeral[0].content, false, false);
        if doc.images.is_empty()
            || resolve_image_path(&rt.state.data_dir, &doc.images[0].url)
                .is_none_or(|p| !p.exists())
        {
            paste_errors += 1;
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 3. File drop UI blocking (4 realistic 1080p files)
    let drop_paths = vec![
        fixtures.join("drop_1.png"),
        fixtures.join("drop_2.jpg"),
        fixtures.join("drop_3.webp"),
        fixtures.join("drop_4.bmp"),
    ];
    let mut drop_runs = Vec::with_capacity(BENCH_RUNS);
    let mut drop_errors = 0usize;
    for r in 0..BENCH_RUNS {
        let dir = temp_dir(&format!("drop-{r}"));
        let app = launch_app_in(&dir);
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        let t0 = Instant::now();
        rt.state.handle_dropped_files(&drop_paths, 1.0);
        drop_runs.push(t0.elapsed().as_secs_f64() * 1000.0);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut t = 0.05;
        while parse_document(&rt.state.ephemeral[0].content, false, false).images.len() < 4
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
            rt.frame(t);
            t += 0.02;
        }
        let doc = parse_document(&rt.state.ephemeral[0].content, false, false);
        let all_exist = doc.images.len() == 4
            && doc.images.iter().all(|img| {
                resolve_image_path(&rt.state.data_dir, &img.url).is_some_and(|p| p.exists())
            });
        if !all_exist {
            drop_errors += 1;
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 4. OCR trigger UI blocking (real tesseract on ocr_text.png)
    let ocr_src = fixtures.join("ocr_text.png");
    let mut ocr_runs = Vec::with_capacity(BENCH_RUNS);
    let mut ocr_errors = 0usize;
    let mut ocr_completed = 0usize;
    for r in 0..BENCH_RUNS {
        let dir = temp_dir(&format!("ocr-{r}"));
        let app = launch_app_in(&dir);
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        let t0 = Instant::now();
        rt.state.ocr_image_at_path(&ocr_src, false, 0, 1.0);
        ocr_runs.push(t0.elapsed().as_secs_f64() * 1000.0);

        // Wait up to 4s for OCR (either sync already finished or async delivers via poll)
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut t = 0.05;
        while !rt.state.ephemeral[0].content.contains("42")
            && !rt.state.ephemeral[0].content.to_ascii_uppercase().contains("INVOICE")
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(15));
            rt.frame(t);
            t += 0.02;
        }
        let text = rt.state.ephemeral[0].content.to_ascii_uppercase();
        if text.contains("INVOICE") || text.contains("42") {
            ocr_completed += 1;
        } else {
            ocr_errors += 1;
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    (
        compute_stat(paste_runs, BENCH_RUNS, paste_errors),
        compute_stat(drop_runs, BENCH_RUNS * 4, drop_errors),
        compute_stat(ocr_runs, ocr_completed, ocr_errors),
        ocr_completed,
        png_4k_bytes,
        png_4k_encode_ms,
    )
}

fn eval_usability(fixtures: &Path) -> UsabilityReport {
    // 1. Inline image layout shift (loading frame vs loaded frame)
    let dir = temp_dir("img-shift");
    let mut app = launch_app_in(&dir);
    let aspect_files = [
        ("wide", fixtures.join("aspect_wide.png")),
        ("tall", fixtures.join("aspect_tall.png")),
        ("square", fixtures.join("aspect_square.png")),
        ("small", fixtures.join("aspect_small.png")),
    ];
    let mut lines = vec!["# Image Layout Stability".to_owned()];
    let mut resolved_paths = Vec::new();
    for (label, src) in &aspect_files {
        let (_, rel) = import_image_file(&app.data_dir, src).expect("import aspect img");
        resolved_paths.push(resolve_image_path(&app.data_dir, &rel).unwrap());
        lines.push(format!("![{label}]({rel})"));
    }
    let body = lines.join("\n");
    let id = app.ephemeral[0].id.clone();
    app.persist_note_by_id(&id, &body);
    app.sync_panes_to_notes();

    let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
    // Capture loading heights BEFORE waiting for decode
    let mut loading_heights = Vec::new();
    for i in 0..aspect_files.len() {
        let key = format!("img-card-primary-{i}");
        let h = find_el(&rt, &key).map_or(0.0, |e| e.rect[3] as f64);
        loading_heights.push(h);
    }
    // Wait for all 4 images to finish async decode
    for p in &resolved_paths {
        let img = rt.state.images.get_or_load(p, 2.0);
        let _ = img.wait();
    }
    rt.frame(0.5);
    let mut shifts = Vec::new();
    for i in 0..aspect_files.len() {
        let key = format!("img-card-primary-{i}");
        let loaded_h = find_el(&rt, &key).map_or(0.0, |e| e.rect[3] as f64);
        shifts.push((loaded_h - loading_heights[i]).abs());
    }
    let max_shift = shifts.iter().copied().fold(0.0_f64, f64::max);
    let _ = std::fs::remove_dir_all(&dir);

    // 2. Keyboard workflow, focus, and error state checks
    let mut items = Vec::new();
    let mut push = |name: &str, passed: bool, detail: String| {
        items.push(CheckItem {
            name: name.to_owned(),
            passed,
            detail,
        });
    };

    // Check 1: Formatting shortcuts (Cmd+B, Cmd+I, Cmd+U, Cmd+E, Cmd+Shift+X)
    {
        let d = temp_dir("wf-fmt");
        let mut app = launch_app_in(&d);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "hello");
        app.sync_panes_to_notes();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.02);
        rt.state.primary_pane.edit.anchor = 0;
        rt.state.primary_pane.edit.focus = 5;
        rt.key(KeyEvent {
            key: Key::Command('b'),
            mods: Mods::CMD,
        });
        rt.frame(0.04);
        let bold_ok = rt.state.ephemeral[0].content == "**hello**";
        rt.state.primary_pane.edit.anchor = 0;
        rt.state.primary_pane.edit.focus = rt.state.primary_pane.edit.text.len();
        rt.key(KeyEvent {
            key: Key::Command('x'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(0.06);
        let strike_ok = rt.state.ephemeral[0].content.starts_with("~~")
            && rt.state.ephemeral[0].content.ends_with("~~");
        push(
            "formatting_shortcuts",
            bold_ok && strike_ok,
            format!("bold={bold_ok} strike={strike_ok} text={:?}", rt.state.ephemeral[0].content),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 2: Cmd+K inserts markdown link
    {
        let d = temp_dir("wf-link");
        let mut app = launch_app_in(&d);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "docs");
        app.sync_panes_to_notes();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.02);
        rt.state.primary_pane.edit.anchor = 0;
        rt.state.primary_pane.edit.focus = 4;
        rt.key(KeyEvent {
            key: Key::Command('k'),
            mods: Mods::CMD,
        });
        rt.frame(0.04);
        let ok = rt.state.ephemeral[0].content == "[docs](url)";
        push("cmd_k_link", ok, format!("text={:?}", rt.state.ephemeral[0].content));
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 3: Search pane open, arrow-nav, Esc restores editor focus
    {
        let d = temp_dir("wf-search");
        let mut app = launch_app_in(&d);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "Alpha note");
        let _ = app.store.create_ephemeral("Beta note");
        app.reload_notes();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.key(KeyEvent {
            key: Key::Command('f'),
            mods: Mods::CMD,
        });
        rt.frame(0.04);
        let opened = rt.state.search_pane.open;
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(0.06);
        let moved = rt.state.search_pane.selected_idx == 1;
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.08);
        let closed = !rt.state.search_pane.open;
        let refocused = is_focused(&rt, PRIMARY_EDITOR_KEY);
        push(
            "search_pane_kbd_and_focus",
            opened && moved && closed && refocused,
            format!("opened={opened} moved={moved} closed={closed} refocused={refocused}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 4: Find & Replace (Cmd+Shift+F, Cmd+G, Cmd+Shift+G, Esc restores focus)
    {
        let d = temp_dir("wf-find");
        let mut app = launch_app_in(&d);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "apple banana apple cherry apple");
        app.sync_panes_to_notes();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.key(KeyEvent {
            key: Key::Command('f'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(0.04);
        let opened = rt.state.find_bar.open;
        rt.state.find_bar.pattern_edit.replace_text("apple");
        rt.state.recompute_find_matches();
        rt.frame(0.06);
        let matches_ok = rt.state.find_bar.matches.len() == 3;
        let idx0 = rt.state.find_bar.active_match();
        rt.key(KeyEvent {
            key: Key::Command('g'),
            mods: Mods::CMD,
        });
        rt.frame(0.08);
        let stepped_next = rt.state.find_bar.active_match() != idx0;
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.10);
        let closed = !rt.state.find_bar.open;
        let refocused = is_focused(&rt, PRIMARY_EDITOR_KEY);
        push(
            "find_bar_cmd_g_and_focus",
            opened && matches_ok && stepped_next && closed && refocused,
            format!(
                "opened={opened} matches={matches_ok} cmd_g={stepped_next} closed={closed} refocused={refocused}"
            ),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 5: Cmd+F while Find bar open closes Find bar cleanly (no double overlay)
    {
        let d = temp_dir("wf-find-search-excl");
        let app = launch_app_in(&d);
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.key(KeyEvent {
            key: Key::Command('f'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(0.04);
        rt.key(KeyEvent {
            key: Key::Command('f'),
            mods: Mods::CMD,
        });
        rt.frame(0.06);
        let ok = rt.state.search_pane.open && !rt.state.find_bar.open;
        push(
            "search_closes_find_bar",
            ok,
            format!(
                "search_open={} find_open={}",
                rt.state.search_pane.open, rt.state.find_bar.open
            ),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 6: Void modal mouse close restores editor focus
    {
        let d = temp_dir("wf-void-focus");
        let app = launch_app_in(&d);
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click("top-btn-void");
        rt.frame(0.04);
        let opened = rt.state.void_modal.open;
        let close_btn = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref().is_some_and(|k| k.contains("void-close")))
            .and_then(|e| e.key);
        if let Some(k) = close_btn {
            rt.click(&k);
        } else {
            rt.click("void-backdrop");
        }
        rt.frame(0.08);
        let closed = !rt.state.void_modal.open;
        let refocused = is_focused(&rt, PRIMARY_EDITOR_KEY);
        push(
            "void_mouse_close_restores_focus",
            opened && closed && refocused,
            format!("opened={opened} closed={closed} refocused={refocused}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 7: Void modal keyboard navigation + Enter restores note
    {
        let d = temp_dir("wf-void-kbd");
        let mut app = launch_app_in(&d);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "Deleted treasure");
        app.delete_ephemeral_note(&id);
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click("top-btn-void");
        rt.frame(0.04);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.08);
        let restored = rt.state.ephemeral.iter().any(|n| n.content == "Deleted treasure");
        push(
            "void_keyboard_restore",
            restored,
            format!("restored={restored} void_len={}", rt.state.void_notes_cache.len()),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 8: Split screen keyboard pane focus switch (Cmd+T) & Cmd+[/] targets focused pane
    {
        let d = temp_dir("wf-split-kbd");
        let mut app = launch_app_in(&d);
        app.settings.split_screen = true;
        app.active_pane_is_secondary = false;
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.key(KeyEvent {
            key: Key::Command('t'),
            mods: Mods::CMD,
        });
        rt.frame(0.04);
        let switched_secondary = rt.state.active_pane_is_secondary;
        let slot_before = rt.state.active_slot.get();
        rt.key(KeyEvent {
            key: Key::Command(']'),
            mods: Mods::CMD,
        });
        rt.frame(0.06);
        let slot_advanced = rt.state.active_slot.get() != slot_before;
        push(
            "split_screen_pane_switch_and_nav",
            switched_secondary && slot_advanced,
            format!("switched_secondary={switched_secondary} slot_advanced={slot_advanced}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 9: Split screen active pane visual indicator present
    {
        let d = temp_dir("wf-split-ind");
        let mut app = launch_app_in(&d);
        app.settings.split_screen = true;
        app.active_pane_is_secondary = true;
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.frame(0.04);
        let has_indicator = rt.elements().iter().any(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.contains("pane-active-indicator") || k.contains("active-pane"))
        });
        push(
            "split_screen_active_indicator",
            has_indicator,
            format!("has_indicator={has_indicator}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 10: Cmd+, toggles Settings open AND closed + restores editor focus
    {
        let d = temp_dir("wf-settings-toggle");
        let app = launch_app_in(&d);
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.key(KeyEvent {
            key: Key::Command(','),
            mods: Mods::CMD,
        });
        rt.frame(0.04);
        let opened = rt.state.settings_ui.open;
        rt.key(KeyEvent {
            key: Key::Command(','),
            mods: Mods::CMD,
        });
        rt.frame(0.08);
        let closed = !rt.state.settings_ui.open;
        let refocused = is_focused(&rt, PRIMARY_EDITOR_KEY);
        push(
            "settings_cmd_comma_toggle_and_focus",
            opened && closed && refocused,
            format!("opened={opened} closed={closed} refocused={refocused}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 11: Cmd+0 resets font size after Cmd+= zoom
    {
        let d = temp_dir("wf-zoom-reset");
        let app = launch_app_in(&d);
        let default_px = app.settings.effective_font_px();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.key(KeyEvent {
            key: Key::Command('='),
            mods: Mods::CMD,
        });
        rt.frame(0.04);
        let zoomed = rt.state.settings.effective_font_px() > default_px;
        rt.key(KeyEvent {
            key: Key::Command('0'),
            mods: Mods::CMD,
        });
        rt.frame(0.06);
        let reset = (rt.state.settings.effective_font_px() - default_px).abs() < 0.01;
        push(
            "cmd_0_resets_font_size",
            zoomed && reset,
            format!(
                "default={default_px} zoomed={zoomed} after={}",
                rt.state.settings.effective_font_px()
            ),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 12: Missing image card offers actionable Retry + Remove buttons
    {
        let d = temp_dir("wf-img-missing");
        let mut app = launch_app_in(&d);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "![missing](images/does-not-exist.png)");
        app.sync_panes_to_notes();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.frame(0.04);
        let has_remove = find_el(&rt, "img-missing-del-primary-0").is_some()
            || find_el(&rt, "img-del-primary-0").is_some();
        let has_retry = find_el(&rt, "img-missing-retry-primary-0").is_some()
            || find_el(&rt, "img-retry-primary-0").is_some();
        push(
            "missing_image_retry_and_remove",
            has_remove && has_retry,
            format!("remove={has_remove} retry={has_retry}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 13: Export popup close restores focus
    {
        let d = temp_dir("wf-export-focus");
        let app = launch_app_in(&d);
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click("bot-btn-export");
        rt.frame(0.04);
        let opened = rt.state.export_menu_open;
        rt.click("bot-btn-export");
        rt.frame(0.08);
        let closed = !rt.state.export_menu_open;
        let refocused = is_focused(&rt, PRIMARY_EDITOR_KEY);
        push(
            "export_menu_close_restores_focus",
            opened && closed && refocused,
            format!("opened={opened} closed={closed} refocused={refocused}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 14: Zero Rune key/live/portal warnings across standard views
    {
        let d = temp_dir("wf-warnings");
        let mut app = launch_app_in(&d);
        app.settings.split_screen = true;
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.enable_key_warnings();
        rt.frame(0.04);
        let kw = rt.key_warnings().map_or(0, |w| w.len());
        let lw = rt.live_only_warnings().len();
        let pw = rt.portal_warnings().len();
        push(
            "zero_rune_layout_warnings",
            kw == 0 && lw == 0 && pw == 0,
            format!("key={kw} live={lw} portal={pw}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Check 15: Lightbox opens on click, shows status when not ready or decoded, Esc closes + restores focus
    {
        let d = temp_dir("wf-lightbox");
        let mut app = launch_app_in(&d);
        let (_, rel) = import_image_file(&app.data_dir, &fixtures.join("sample.png")).unwrap();
        let resolved = resolve_image_path(&app.data_dir, &rel).unwrap();
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, &format!("![sample]({rel})"));
        app.sync_panes_to_notes();
        let _ = app.images.get_or_load(&resolved, 2.0).wait();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.frame(0.04);
        rt.click("img-surface-primary-0");
        rt.frame(0.08);
        let opened = rt.state.lightbox_image.is_some() && find_el(&rt, "image-lightbox-panel").is_some();
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.12);
        let closed = rt.state.lightbox_image.is_none();
        let refocused = is_focused(&rt, PRIMARY_EDITOR_KEY);
        push(
            "lightbox_open_close_focus",
            opened && closed && refocused,
            format!("opened={opened} closed={closed} refocused={refocused}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    let passed = items.iter().filter(|i| i.passed).count();
    let total = items.len();
    UsabilityReport {
        image_layout_shift_max_px: max_shift,
        image_layout_shifts_px: shifts,
        workflow_checks: CheckSuite {
            passed,
            total,
            items,
        },
    }
}

fn eval_markdown() -> MarkdownReport {
    let settings = Settings::default();

    // 3a. Frozen 24-case Markdown conformance fixture suite
    let mut conf = Vec::new();
    let mut add_c = |name: &str, ok: bool, detail: String| {
        conf.push(CheckItem {
            name: name.to_owned(),
            passed: ok,
            detail,
        });
    };

    // Headings H1..H6
    let hdoc = parse_document("# H1\n## H2\n### H3\n#### H4\n##### H5\n###### H6", false, false);
    add_c(
        "headings_h1_to_h6",
        hdoc.lines.len() == 6
            && (1..=6u8).all(|lvl| hdoc.lines[(lvl - 1) as usize].kind == LineKind::Heading(lvl)),
        format!("{:?}", hdoc.lines.iter().map(|l| l.kind).collect::<Vec<_>>()),
    );

    // Blockquotes (single and nested)
    let bq = parse_document("> Quote one\n> > Nested quote", false, false);
    add_c(
        "blockquotes_nested",
        bq.lines.len() == 2
            && bq.lines[0].kind == LineKind::BlockQuote
            && bq.lines[1].kind == LineKind::BlockQuote,
        format!("{:?}", bq.lines.iter().map(|l| l.kind).collect::<Vec<_>>()),
    );

    // Horizontal rules
    let hr = parse_document("---\n***\n___", false, false);
    add_c(
        "horizontal_rules",
        hr.lines.len() == 3 && hr.lines.iter().all(|l| l.kind == LineKind::HorizontalRule),
        format!("{:?}", hr.lines.iter().map(|l| l.kind).collect::<Vec<_>>()),
    );

    // Nested numbered lists (1. / a. / i.)
    let nl = parse_list_lines("1. Top\n  1. Mid\n    1. Leaf\n    2. Leaf2", false, false, &settings);
    let labels: Vec<&str> = nl
        .iter()
        .filter_map(|l| match &l.marker {
            Some(LineMarkerKind::Numbered { display_label, .. }) => Some(display_label.as_str()),
            _ => None,
        })
        .collect();
    add_c(
        "nested_numbered_1_a_i",
        labels == vec!["1.", "a.", "i.", "ii."],
        format!("labels={labels:?}"),
    );

    // Checklists (- [ ], - [x], [ ], [x])
    let cl = parse_list_lines("- [ ] todo\n- [x] done\n[ ] bare\n[x] baredone", false, false, &settings);
    add_c(
        "checklists_all_forms",
        cl.len() == 4,
        format!("parsed_count={}", cl.len()),
    );

    // Bold, italic, underline, strikethrough
    let st = parse_document("**bold** *ital* __under__ ~~strike~~", false, false);
    let has_b = st.inline_spans.iter().any(|s| s.style.bold && s.text == "bold");
    let has_i = st.inline_spans.iter().any(|s| s.style.italic && s.text == "ital");
    let has_u = st.inline_spans.iter().any(|s| s.style.underline && s.text == "under");
    let has_s = st.inline_spans.iter().any(|s| s.style.strikethrough && s.text == "strike");
    add_c(
        "inline_bold_italic_underline_strike",
        has_b && has_i && has_u && has_s,
        format!("b={has_b} i={has_i} u={has_u} s={has_s}"),
    );

    // Nested inline styles
    let nest = parse_document("***both*** and ~~**strikebold**~~", false, false);
    let has_bi = nest.inline_spans.iter().any(|s| s.style.bold && s.style.italic && s.text == "both");
    let has_sb = nest.inline_spans.iter().any(|s| s.style.bold && s.style.strikethrough && s.text == "strikebold");
    add_c(
        "nested_inline_styles",
        has_bi && has_sb,
        format!("bi={has_bi} sb={has_sb}"),
    );

    // Inline code & multi-backtick code
    let ic = parse_document("`one` and ``two `tick` inside``", false, false);
    add_c(
        "inline_code_single_and_multi",
        ic.inline_code_spans.len() == 2,
        format!("code_spans={}", ic.inline_code_spans.len()),
    );

    // Fenced code blocks (backticks, tildes, info string, unclosed)
    let fc = parse_document("```rust\nlet x = 1;\n```\n~~~py\nprint(1)\n~~~\n```js\nunclosed", false, false);
    add_c(
        "fenced_code_backtick_tilde_unclosed",
        fc.fences.len() == 3
            && fc.fences[0].language == "rust"
            && fc.fences[0].closed
            && fc.fences[1].language == "py"
            && fc.fences[1].closed
            && fc.fences[2].language == "js"
            && !fc.fences[2].closed,
        format!("fences={:?}", fc.fences.iter().map(|f| (&f.language, f.closed)).collect::<Vec<_>>()),
    );

    // Escaped punctuation
    let esc = parse_document(r"\*not italic\* and \[not link\](https://x.com)", false, false);
    let esc_styled = esc
        .inline_spans
        .iter()
        .filter(|s| s.style.bold || s.style.italic || s.style.underline || s.style.strikethrough || s.style.inline_code)
        .count();
    add_c(
        "escaped_punctuation",
        esc_styled == 0 && esc.links.is_empty() && !esc.conceal_groups.is_empty(),
        format!(
            "styled_spans={esc_styled} links={} conceals={}",
            esc.links.len(),
            esc.conceal_groups.len()
        ),
    );

    // Links: markdown, autolink, not in code
    let lk = parse_document(
        "[Docs](https://example.com) <https://rust-lang.org> `[no](https://no.com)`",
        false,
        false,
    );
    add_c(
        "links_markdown_autolink_skip_code",
        lk.links.len() == 2
            && lk.links[0].url == "https://example.com"
            && lk.links[1].url == "https://rust-lang.org",
        format!("links={:?}", lk.links.iter().map(|l| &l.url).collect::<Vec<_>>()),
    );

    // Images
    let im = parse_document("![Chart](images/chart.png) and ![Alt](https://example.com/a.jpg)", false, false);
    add_c(
        "images_local_and_remote",
        im.images.len() == 2 && im.images[0].alt == "Chart" && im.images[1].url == "https://example.com/a.jpg",
        format!("images={}", im.images.len()),
    );

    // Arithmetic stars don't trigger italic
    let math_s = parse_document("2 * 3 * 4 = 24", false, false);
    let math_styled = math_s
        .inline_spans
        .iter()
        .filter(|s| s.style.bold || s.style.italic || s.style.underline || s.style.strikethrough || s.style.inline_code)
        .count();
    add_c(
        "arithmetic_stars_not_italic",
        math_styled == 0,
        format!("styled_spans={math_styled}"),
    );

    // GFM tables: header + separator + body rows recognized as Table LineKind
    let tbl = parse_document(
        "| Feature | Status | Score |\n| :--- | :---: | ---: |\n| Tables | Ready | 9.5 |\n| Links | Ready | 10.0 |",
        false,
        false,
    );
    let table_lines = tbl
        .lines
        .iter()
        .filter(|l| format!("{:?}", l.kind).contains("Table"))
        .count();
    add_c(
        "gfm_table_block_parsing",
        table_lines == 4,
        format!(
            "table_lines={table_lines} kinds={:?}",
            tbl.lines.iter().map(|l| format!("{:?}", l.kind)).collect::<Vec<_>>()
        ),
    );

    // GFM table with inline formatting inside cells
    let tbl_inline = parse_document(
        "| Key | Value |\n| --- | --- |\n| **Bold** | `code` |",
        false,
        false,
    );
    let has_cell_bold = tbl_inline
        .inline_spans
        .iter()
        .any(|s| s.style.bold && s.text == "Bold");
    let has_cell_code = !tbl_inline.inline_code_spans.is_empty();
    let tbl_inline_kind = tbl_inline
        .lines
        .iter()
        .filter(|l| format!("{:?}", l.kind).contains("Table"))
        .count()
        == 3;
    add_c(
        "gfm_table_inline_styles",
        tbl_inline_kind && has_cell_bold && has_cell_code,
        format!("table_kind={tbl_inline_kind} bold={has_cell_bold} code={has_cell_code}"),
    );

    // GFM table inside fenced code block is NOT parsed as a table
    let tbl_code = parse_document("```\n| a | b |\n| --- | --- |\n| 1 | 2 |\n```", false, false);
    add_c(
        "gfm_table_ignored_in_code_fence",
        tbl_code.lines[1].kind == LineKind::CodeBlockBody
            && tbl_code.lines[2].kind == LineKind::CodeBlockBody,
        format!("{:?}", tbl_code.lines.iter().map(|l| l.kind).collect::<Vec<_>>()),
    );

    // 3b. Cursor-aware live preview accuracy (12 cases)
    let mut prev = Vec::new();
    let mut add_p = |name: &str, ok: bool, detail: String| {
        prev.push(CheckItem {
            name: name.to_owned(),
            passed: ok,
            detail,
        });
    };
    let registry = ThemeRegistry::new(std::env::temp_dir().join("rustnotes-hc-themes"));
    let palette = registry.resolve_for_space(&settings, false, true).clone();
    let check_decor = |text: &str, caret_out: usize, caret_in: usize| -> (bool, String) {
        let header = parse_header(text, &settings);
        let doc = parse_document(text, false, false);
        let lists = parse_list_lines(text, false, false, &settings);
        let links = rustnotes::engine::links::detect_links_from_doc(text, &doc, false);
        let empty_set = std::collections::HashSet::new();
        let d_out = build_note_decorations(
            text,
            &settings,
            &palette,
            &header,
            &doc,
            &lists,
            &links,
            (caret_out, caret_out),
            &empty_set,
            None,
            None,
            &[],
            None,
        );
        let d_in = build_note_decorations(
            text,
            &settings,
            &palette,
            &header,
            &doc,
            &lists,
            &links,
            (caret_in, caret_in),
            &empty_set,
            None,
            None,
            &[],
            None,
        );
        let valid_ranges = |d: &rustnotes::ui::editor::NoteDecorations| -> bool {
            d.concealed
                .iter()
                .all(|r| r.start <= r.end && r.end <= text.len() && text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
                && d.replacements
                    .iter()
                    .all(|(r, _)| r.start <= r.end && r.end <= text.len() && text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
        };
        let concealed_out = !d_out.concealed.is_empty() || !d_out.replacements.is_empty();
        let revealed_in = (d_in.concealed.len() + d_in.replacements.len())
            < (d_out.concealed.len() + d_out.replacements.len());
        let ok = valid_ranges(&d_out) && valid_ranges(&d_in) && concealed_out && revealed_in;
        (
            ok,
            format!(
                "out=({}c,{}r) in=({}c,{}r)",
                d_out.concealed.len(),
                d_out.replacements.len(),
                d_in.concealed.len(),
                d_in.replacements.len()
            ),
        )
    };

    for (name, text, out_pos, in_pos) in [
        ("reveal_bold", "pre **bold** post", 0, 7),
        ("reveal_italic", "pre *ital* post", 0, 6),
        ("reveal_underline", "pre __under__ post", 0, 7),
        ("reveal_strike", "pre ~~strike~~ post", 0, 8),
        ("reveal_inline_code", "pre `code` post", 0, 6),
        ("reveal_md_link", "pre [Docs](https://example.com) post", 0, 8),
        ("reveal_image_syntax", "pre\n![alt](images/a.png)\npost", 0, 8),
        ("reveal_heading_prefix", "top\n## Title\nend", 0, 6),
        ("reveal_blockquote_prefix", "top\n> Quote\nend", 0, 6),
        ("reveal_hr", "top\n---\nend", 0, 5),
        ("reveal_escape", r"pre \*star\* post", 0, 5),
        ("reveal_utf8_bold", "前 **日本語** 後", 0, "前 **日".len()),
    ] {
        let (ok, det) = check_decor(text, out_pos, in_pos);
        add_p(name, ok, det);
    }

    // 3c. Editing ergonomics suite (12 cases)
    let mut ergo = Vec::new();
    let mut add_e = |name: &str, ok: bool, detail: String| {
        ergo.push(CheckItem {
            name: name.to_owned(),
            passed: ok,
            detail,
        });
    };

    // Helper: run Enter/Tab/Shift+Tab/Backspace through real handle_pane_input_key
    let run_key_edit = |initial: &str, cursor: usize, key: Key, shift: bool| -> (String, usize) {
        let d = temp_dir("ergo");
        let mut app = launch_app_in(&d);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, initial);
        app.sync_panes_to_notes();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.02);
        rt.state.primary_pane.edit.anchor = cursor;
        rt.state.primary_pane.edit.focus = cursor;
        rt.state.primary_pane.sync_cursor_tracking();
        let ev = KeyEvent {
            key,
            mods: Mods {
                shift,
                ..Mods::default()
            },
        };
        let mut handled = false;
        rt.update(|s, tx| {
            handled = handle_pane_input_key(s, false, &ev, tx);
        });
        if !handled {
            rt.key(ev);
        }
        rt.frame(0.04);
        let out_text = rt.state.primary_pane.edit.text.clone();
        let out_cursor = rt.state.primary_pane.edit.focus;
        let _ = std::fs::remove_dir_all(&d);
        (out_text, out_cursor)
    };

    // 1. Enter at EOL on bullet continues bullet
    let (t1, _) = run_key_edit("- first", 7, Key::Enter, false);
    add_e("enter_eol_bullet", t1 == "- first\n- ", format!("{t1:?}"));

    // 2. Enter at EOL on checkbox continues checkbox
    let (t2, _) = run_key_edit("- [ ] task", 10, Key::Enter, false);
    add_e("enter_eol_checkbox", t2 == "- [ ] task\n- [ ] ", format!("{t2:?}"));

    // 3. Enter at EOL on numbered list continues & renumbers
    let (t3, _) = run_key_edit("1. first\n2. second", 8, Key::Enter, false);
    add_e("enter_eol_numbered_renumber", t3 == "1. first\n2. \n3. second", format!("{t3:?}"));

    // 4. Enter mid-line on bullet splits cleanly
    let (t4, _) = run_key_edit("- hello world", 7, Key::Enter, false);
    add_e("enter_midline_bullet", t4 == "- hello\n-  world" || t4 == "- hello\n- world", format!("{t4:?}"));

    // 5. Enter mid-line on checkbox splits with continuation checkbox
    let (t5, _) = run_key_edit("- [ ] hello world", 11, Key::Enter, false);
    add_e(
        "enter_midline_checkbox",
        t5 == "- [ ] hello\n- [ ]  world" || t5 == "- [ ] hello\n- [ ] world",
        format!("{t5:?}"),
    );

    // 6. Enter mid-line on numbered list splits with continuation number
    let (t6, _) = run_key_edit("1. hello world", 8, Key::Enter, false);
    add_e(
        "enter_midline_numbered",
        t6 == "1. hello\n2.  world" || t6 == "1. hello\n2. world",
        format!("{t6:?}"),
    );

    // 7. Enter on empty top-level bullet clears marker AND keeps caret on THAT line (not next line!)
    let (t7, c7) = run_key_edit("- a\n- \nNext", 6, Key::Enter, false);
    add_e(
        "enter_empty_list_keeps_caret_on_line",
        t7 == "- a\n\nNext" && c7 == 4,
        format!("text={t7:?} cursor={c7}"),
    );

    // 8. Enter on empty nested list outdents one level
    let (t8, _) = run_key_edit("- parent\n  - ", 13, Key::Enter, false);
    add_e("enter_empty_nested_outdents", t8 == "- parent\n- ", format!("{t8:?}"));

    // 9. Enter in blockquote continues `> ` and clears empty `> `
    let (t9a, _) = run_key_edit("> quoted", 8, Key::Enter, false);
    let (t9b, _) = run_key_edit("> ", 2, Key::Enter, false);
    add_e(
        "enter_blockquote_continue_and_exit",
        t9a == "> quoted\n> " && t9b.is_empty(),
        format!("cont={t9a:?} exit={t9b:?}"),
    );

    // 10. Tab / Shift+Tab indents/outdents AND renumbers numbered list
    let (t10a, _) = run_key_edit("1. A\n2. B\n3. C", 7, Key::Tab, false);
    let (t10b, _) = run_key_edit("1. A\n  1. B\n2. C", 9, Key::Tab, true);
    add_e(
        "tab_shift_tab_renumbers_numbered_list",
        t10a == "1. A\n  1. B\n2. C" && t10b == "1. A\n2. B\n3. C",
        format!("indent={t10a:?} outdent={t10b:?}"),
    );

    // 11. Backspace right after bullet / checkbox / numbered / blockquote prefix strips cleanly
    let (t11a, _) = run_key_edit("- item", 2, Key::Backspace, false);
    let (t11b, _) = run_key_edit("- [ ] item", 6, Key::Backspace, false);
    let (t11c, _) = run_key_edit("1. item", 3, Key::Backspace, false);
    let (t11d, _) = run_key_edit("> quote", 2, Key::Backspace, false);
    add_e(
        "backspace_strips_list_and_quote_prefixes",
        t11a == "item" && t11b == "item" && t11c == "item" && t11d == "quote",
        format!("b={t11a:?} cb={t11b:?} num={t11c:?} bq={t11d:?}"),
    );

    // 12. Enter inside fenced code block does NOT inject list markers and preserves indent
    let (t12, _) = run_key_edit("```rust\n    - not a bullet\n```", 26, Key::Enter, false);
    add_e(
        "enter_in_fenced_code_preserves_indent",
        !t12.contains("\n    - \n") && t12.contains("    - not a bullet\n    "),
        format!("{t12:?}"),
    );

    MarkdownReport {
        conformance_checks: CheckSuite {
            passed: conf.iter().filter(|c| c.passed).count(),
            total: conf.len(),
            items: conf,
        },
        live_preview_checks: CheckSuite {
            passed: prev.iter().filter(|c| c.passed).count(),
            total: prev.len(),
            items: prev,
        },
        ergonomics_checks: CheckSuite {
            passed: ergo.iter().filter(|c| c.passed).count(),
            total: ergo.len(),
            items: ergo,
        },
    }
}

fn eval_images(fixtures: &Path, png_4k_bytes: usize) -> ImagesReport {
    let mut fmt = Vec::new();
    let mut add_f = |name: &str, ok: bool, detail: String| {
        fmt.push(CheckItem {
            name: name.to_owned(),
            passed: ok,
            detail,
        });
    };

    // Format ingest + decode across PNG, JPG, GIF, WebP, BMP, SVG
    let d = temp_dir("img-fmt");
    let app = launch_app_in(&d);
    for ext in ["png", "jpg", "gif", "webp", "bmp", "svg"] {
        let src = fixtures.join(format!("sample.{ext}"));
        let supported = is_supported_image_file(&src);
        let imported = import_image_file(&app.data_dir, &src);
        let decoded = imported.as_ref().ok().and_then(|(_, rel)| {
            let p = resolve_image_path(&app.data_dir, rel)?;
            app.images.get_or_load(&p, 1.0).wait().ok()
        });
        let ok = supported && decoded.is_some_and(|[w, h]| w > 0 && h > 0);
        add_f(
            &format!("format_ingest_decode_{ext}"),
            ok,
            format!("supported={supported} decoded={decoded:?}"),
        );
    }

    // 4K RGBA PNG encode uses real compression (< 4 MB instead of ~31.6 MB raw zlib_store)
    let save_4k_ok = png_4k_bytes < 4 * 1024 * 1024 && png_4k_bytes > 100;
    add_f(
        "encode_4k_png_compressed_under_4mb",
        save_4k_ok,
        format!("bytes={png_4k_bytes}"),
    );

    // Corrupt image fails decode cleanly without panic
    let corrupt_src = fixtures.join("corrupt.png");
    let corrupt_ok = import_image_file(&app.data_dir, &corrupt_src)
        .ok()
        .and_then(|(_, rel)| resolve_image_path(&app.data_dir, &rel))
        .is_some_and(|p| {
            let img = app.images.get_or_load(&p, 1.0);
            img.wait().is_err() && img.error().is_some()
        });
    add_f("corrupt_image_graceful_error", corrupt_ok, format!("ok={corrupt_ok}"));

    // OCR format support: PNG, JPG, GIF, WebP, BMP
    let ocr_fmts_ok = ["a.png", "a.jpg", "a.gif", "a.webp", "a.bmp"]
        .iter()
        .all(|f| is_supported_image_path(Path::new(f)));
    let ocr_webp_ok = ocr_image_file(&fixtures.join("ocr_text.webp"))
        .map(|s| s.to_ascii_uppercase())
        .is_ok_and(|s| s.contains("INVOICE") || s.contains("42"));
    add_f(
        "ocr_supports_webp_and_bmp",
        ocr_fmts_ok && ocr_webp_ok,
        format!("exts={ocr_fmts_ok} webp_ocr={ocr_webp_ok}"),
    );
    let _ = std::fs::remove_dir_all(&d);

    // 4b. Cache & lifecycle checks
    let mut lc = Vec::new();
    let mut add_l = |name: &str, ok: bool, detail: String| {
        lc.push(CheckItem {
            name: name.to_owned(),
            passed: ok,
            detail,
        });
    };

    // Scale-aware cache key (1.0 vs 2.0 must return distinct Image ids)
    {
        let dc = temp_dir("img-cache-scale");
        let app = launch_app_in(&dc);
        let p = fixtures.join("sample.png");
        let i1 = app.images.get_or_load(&p, 1.0);
        let i2 = app.images.get_or_load(&p, 2.0);
        let i1_again = app.images.get_or_load(&p, 1.0);
        let ok = i1.id() != i2.id() && i1.id() == i1_again.id();
        add_l(
            "cache_keyed_by_path_and_scale",
            ok,
            format!("id1={:?} id2={:?} id1_again={:?}", i1.id(), i2.id(), i1_again.id()),
        );
        let _ = std::fs::remove_dir_all(&dc);
    }

    // Proper LRU eviction (loading 66 distinct images keeps recently accessed entry #0 & #63, evicts #1 & #2)
    {
        let dc = temp_dir("img-cache-lru");
        let app = launch_app_in(&dc);
        let mut paths = Vec::new();
        for i in 0..66u8 {
            let mut rgba = vec![0u8; 8 * 8 * 4];
            for px in rgba.chunks_exact_mut(4) {
                px[0] = i.wrapping_mul(3);
                px[1] = 100u8.wrapping_add(i);
                px[2] = 200u8.wrapping_sub(i);
                px[3] = 255;
            }
            let p = dc.join(format!("lru_{i}.png"));
            std::fs::write(&p, encode_rgba_to_png(8, 8, &rgba)).unwrap();
            paths.push(p);
        }
        for p in &paths[..64] {
            let _ = app.images.get_or_load(p, 1.0);
        }
        // Wait for #0 and #63 to be decoded & cached
        let _ = app.images.get_or_load(&paths[0], 1.0).wait();
        let _ = app.images.get_or_load(&paths[63], 1.0).wait();
        // Touch #0 to make it MRU
        let _ = app.images.get_or_load(&paths[0], 1.0);
        // Delete #0 and #63 from disk: a true LRU hit returns the already-decoded handle, whereas cliff clear() fails reload!
        let _ = std::fs::remove_file(&paths[0]);
        let _ = std::fs::remove_file(&paths[63]);
        // Insert #64 and #65 -> true LRU evicts #1 and #2, NOT #0 or #63
        let _ = app.images.get_or_load(&paths[64], 1.0);
        let _ = app.images.get_or_load(&paths[65], 1.0);
        let h63 = app.images.get_or_load(&paths[63], 1.0);
        let h0 = app.images.get_or_load(&paths[0], 1.0);
        let kept_63 = h63.is_ready() && h63.error().is_none();
        let kept_0 = h0.is_ready() && h0.error().is_none();
        add_l(
            "cache_true_lru_eviction",
            kept_63 && kept_0,
            format!("kept_63={kept_63} kept_mru_0={kept_0}"),
        );
        let _ = std::fs::remove_dir_all(&dc);
    }

    // Safe orphan image cleanup: deletes unreferenced orphan, preserves active/slotted/void/undo!
    {
        let dc = temp_dir("img-orphan-gc");
        let mut app = launch_app_in(&dc);
        let png = std::fs::read(fixtures.join("sample.png")).unwrap();

        let rel_active = save_image_bytes(&app.data_dir, &png, "png").unwrap();
        let rel_slotted = save_image_bytes(&app.data_dir, &png, "png").unwrap();
        let rel_void = save_image_bytes(&app.data_dir, &png, "png").unwrap();
        let rel_undo = save_image_bytes(&app.data_dir, &png, "png").unwrap();
        let rel_orphan = save_image_bytes(&app.data_dir, &png, "png").unwrap();

        // Active ephemeral note holds rel_active + rel_undo initially, then removes rel_undo via recorded edit (stays in undo!)
        let active_id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&active_id, &format!("![a]({rel_active})\n![u]({rel_undo})"));
        app.sync_panes_to_notes();
        // Slotted note holds rel_slotted
        let slot_id = app.slotted[0].id.clone();
        app.persist_note_by_id(&slot_id, &format!("![s]({rel_slotted})"));
        // Void note holds rel_void
        let void_note = app.store.create_ephemeral(&format!("![v]({rel_void})")).unwrap();
        app.reload_notes();
        app.delete_ephemeral_note(&void_note.id);
        // Destroy a separate note holding rel_orphan -> should trigger orphan GC!
        let doom_note = app.store.create_ephemeral(&format!("![o]({rel_orphan})")).unwrap();
        app.reload_notes();
        app.delete_ephemeral_note(&doom_note.id);

        // Remove rel_undo from active note via undo-recorded edit (so undo still references it!)
        app.open_note_by_id(&active_id);
        app.apply_pane_content_edit(false, format!("![a]({rel_active})"), 0);

        // Permanently destroy doom_note from The Void -> triggers orphan cleanup
        app.destroy_void_note(&doom_note.id, 1.0);

        let p_active = resolve_image_path(&app.data_dir, &rel_active).unwrap();
        let p_slotted = resolve_image_path(&app.data_dir, &rel_slotted).unwrap();
        let p_void = resolve_image_path(&app.data_dir, &rel_void).unwrap();
        let p_undo = resolve_image_path(&app.data_dir, &rel_undo).unwrap();
        let p_orphan = resolve_image_path(&app.data_dir, &rel_orphan).unwrap();

        let orphan_deleted = !p_orphan.exists();
        let kept_active = p_active.exists();
        let kept_slotted = p_slotted.exists();
        let kept_void = p_void.exists();
        let kept_undo = p_undo.exists();

        add_l(
            "orphan_gc_deletes_unreferenced_only",
            orphan_deleted && kept_active && kept_slotted && kept_void && kept_undo,
            format!(
                "orphan_del={orphan_deleted} active={kept_active} slotted={kept_slotted} void={kept_void} undo={kept_undo}"
            ),
        );
        let _ = std::fs::remove_dir_all(&dc);
    }

    // Backfill Lightbox loading/error states (never blank box!)
    {
        let dc = temp_dir("img-lb-err");
        let mut app = launch_app_in(&dc);
        let (_, rel) = import_image_file(&app.data_dir, &fixtures.join("corrupt.png")).unwrap();
        let resolved = resolve_image_path(&app.data_dir, &rel).unwrap();
        let _ = app.images.load_full(&resolved, 2.0).wait();
        app.lightbox_image = Some(rustnotes::ui::app::LightboxImage {
            path: resolved,
            alt: "broken".into(),
            is_secondary: false,
            markdown_range: 0..10,
        });
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.frame(0.05);
        let has_err_ui = rt.elements().iter().any(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.contains("lightbox-error") || k.contains("lightbox-status"))
        });
        add_l(
            "lightbox_shows_error_state_on_corrupt_image",
            has_err_ui,
            format!("has_err_ui={has_err_ui}"),
        );
        let _ = std::fs::remove_dir_all(&dc);
    }

    ImagesReport {
        format_ingest_checks: CheckSuite {
            passed: fmt.iter().filter(|c| c.passed).count(),
            total: fmt.len(),
            items: fmt,
        },
        cache_lifecycle_checks: CheckSuite {
            passed: lc.iter().filter(|c| c.passed).count(),
            total: lc.len(),
            items: lc,
        },
    }
}

fn eval_safety(fixtures: &Path) -> SafetyReport {
    // 5a. Zero data loss durability
    let mut dur = Vec::new();
    let mut add_d = |name: &str, ok: bool, detail: String| {
        dur.push(CheckItem {
            name: name.to_owned(),
            passed: ok,
            detail,
        });
    };

    // Rapid typing -> note switch -> drop -> reopen from disk
    {
        let d = temp_dir("dur-switch-drop");
        let note_id;
        {
            let app = launch_app_in(&d);
            note_id = app.ephemeral[0].id.clone();
            let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
            rt.click(PRIMARY_EDITOR_KEY);
            rt.frame(0.02);
            for (i, ch) in "Rapid durability payload 2026!".chars().enumerate() {
                rt.key(KeyEvent {
                    key: Key::Text(ch.to_string()),
                    mods: Mods::default(),
                });
                rt.frame(0.04 + i as f64 * 0.005);
            }
            // Immediately switch to a new note (must flush pending writes!)
            rt.key(KeyEvent {
                key: Key::Command('['),
                mods: Mods::CMD,
            });
            rt.frame(0.25);
        }
        let reopened = NoteStore::open(&d.join("notes.db")).unwrap();
        let saved = reopened
            .get_note(&note_id)
            .unwrap()
            .map(|n| n.content)
            .unwrap_or_default();
        add_d(
            "rapid_typing_switch_shutdown_zero_loss",
            saved == "Rapid durability payload 2026!",
            format!("saved={saved:?}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Immediate drop right after typing WITHOUT switching (Drop must flush!)
    {
        let d = temp_dir("dur-drop-only");
        let note_id;
        {
            let app = launch_app_in(&d);
            note_id = app.ephemeral[0].id.clone();
            let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
            rt.click(PRIMARY_EDITOR_KEY);
            rt.frame(0.02);
            for (i, ch) in "Immediate exit text".chars().enumerate() {
                rt.key(KeyEvent {
                    key: Key::Text(ch.to_string()),
                    mods: Mods::default(),
                });
                rt.frame(0.04 + i as f64 * 0.002);
            }
        }
        let reopened = NoteStore::open(&d.join("notes.db")).unwrap();
        let saved = reopened
            .get_note(&note_id)
            .unwrap()
            .map(|n| n.content)
            .unwrap_or_default();
        add_d(
            "immediate_shutdown_flushes_dirty_note",
            saved == "Immediate exit text",
            format!("saved={saved:?}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Flush before backup & ZIP export (immediately after typing)
    {
        let d = temp_dir("dur-flush-backup-zip");
        let app = launch_app_in(&d);
        let note_id = app.ephemeral[0].id.clone();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.02);
        for (i, ch) in "Flush before backup!".chars().enumerate() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::default(),
            });
            rt.frame(0.04 + i as f64 * 0.002);
        }
        rt.state.backup_now(1.0);
        let backups = rustnotes::storage::list_backups(&d.join("backups")).unwrap_or_default();
        let backup_has_text = backups.first().is_some_and(|b| {
            NoteStore::open(&b.path)
                .ok()
                .and_then(|s| s.get_note(&note_id).ok().flatten())
                .is_some_and(|n| n.content == "Flush before backup!")
        });
        add_d(
            "backup_flushes_pending_edits",
            backup_has_text,
            format!("backups={} has_text={backup_has_text}", backups.len()),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // 5b. Undo & redo integrity
    let mut undo = Vec::new();
    let mut add_u = |name: &str, ok: bool, detail: String| {
        undo.push(CheckItem {
            name: name.to_owned(),
            passed: ok,
            detail,
        });
    };

    // Single-step paste undo (catches double-undo bug!)
    {
        let d = temp_dir("undo-paste");
        let mut app = launch_app_in(&d);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "- bullet");
        app.sync_panes_to_notes();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.02);
        rt.state.primary_pane.edit.anchor = 8;
        rt.state.primary_pane.edit.focus = 8;
        rt.paste_content(ClipboardContent::new("_pasted"));
        rt.frame(0.05);
        let pasted_ok = rt.state.primary_pane.edit.text == "- bullet_pasted";
        rt.key(KeyEvent {
            key: Key::Command('z'),
            mods: Mods::CMD,
        });
        rt.frame(0.08);
        let undone_once = rt.state.primary_pane.edit.text == "- bullet";
        add_u(
            "paste_single_step_undo",
            pasted_ok && undone_once,
            format!("pasted={pasted_ok} after_1_undo={:?}", rt.state.primary_pane.edit.text),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Formatting shortcut undo + redo
    {
        let d = temp_dir("undo-fmt");
        let mut app = launch_app_in(&d);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "word");
        app.sync_panes_to_notes();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.02);
        rt.state.primary_pane.edit.anchor = 0;
        rt.state.primary_pane.edit.focus = 4;
        rt.key(KeyEvent {
            key: Key::Command('b'),
            mods: Mods::CMD,
        });
        rt.frame(0.04);
        rt.key(KeyEvent {
            key: Key::Command('z'),
            mods: Mods::CMD,
        });
        rt.frame(0.06);
        let after_undo = rt.state.primary_pane.edit.text.clone();
        rt.key(KeyEvent {
            key: Key::Command('z'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(0.08);
        let after_redo = rt.state.primary_pane.edit.text.clone();
        add_u(
            "formatting_undo_and_redo",
            after_undo == "word" && after_redo == "**word**",
            format!("undo={after_undo:?} redo={after_redo:?}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Image insert + remove undo
    {
        let d = temp_dir("undo-img");
        let mut app = launch_app_in(&d);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "Before");
        app.sync_panes_to_notes();
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.02);
        let png = std::fs::read(fixtures.join("sample.png")).unwrap();
        let clip_img = ClipboardImage::from_png(png).unwrap();
        rt.paste_content(ClipboardContent::new("").with_image(clip_img));
        rt.frame(0.05);
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut t = 0.08;
        while !rt.state.primary_pane.edit.text.contains("![") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            rt.frame(t);
            t += 0.02;
        }
        let had_img = rt.state.primary_pane.edit.text.contains("![");
        rt.key(KeyEvent {
            key: Key::Command('z'),
            mods: Mods::CMD,
        });
        rt.frame(t + 0.04);
        let undone = rt.state.primary_pane.edit.text == "Before";
        add_u(
            "image_insert_undo",
            had_img && undone,
            format!("had_img={had_img} after_undo={:?}", rt.state.primary_pane.edit.text),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Undo preserved across note switches!
    {
        let d = temp_dir("undo-across-switch");
        let mut app = launch_app_in(&d);
        let id_a = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id_a, "Original A");
        let _ = app.store.create_ephemeral("Note B");
        app.reload_notes();
        app.open_note_by_id(&id_a);
        let mut rt = make_runtime(app, (960.0, 680.0), 2.0);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.02);
        rt.state.apply_pane_content_edit(false, "Edited A".into(), 8);
        rt.frame(0.04);
        // Switch away to Note B and back to Note A
        rt.key(KeyEvent {
            key: Key::Command('['),
            mods: Mods::CMD,
        });
        rt.frame(0.06);
        rt.key(KeyEvent {
            key: Key::Command(']'),
            mods: Mods::CMD,
        });
        rt.frame(0.08);
        rt.click(PRIMARY_EDITOR_KEY);
        rt.frame(0.10);
        rt.key(KeyEvent {
            key: Key::Command('z'),
            mods: Mods::CMD,
        });
        rt.frame(0.12);
        let ok = rt.state.primary_pane.edit.text == "Original A";
        add_u(
            "undo_preserved_across_note_switch",
            ok,
            format!("after_switch_undo={:?}", rt.state.primary_pane.edit.text),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // 5c. Backup, restore, and ZIP round-trip integrity
    let mut bz = Vec::new();
    let mut add_b = |name: &str, ok: bool, detail: String| {
        bz.push(CheckItem {
            name: name.to_owned(),
            passed: ok,
            detail,
        });
    };

    // Corrupt backup rejected WITHOUT damaging live DB
    {
        let d = temp_dir("bk-corrupt");
        let mut app = launch_app_in(&d);
        let id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&id, "Live precious note");
        let bad_bk = d.join("corrupt.db");
        std::fs::write(&bad_bk, b"NOT A SQLITE FILE AT ALL").unwrap();
        let res = restore_backup(&bad_bk, &d.join("notes.db"), &d.join("backups"), 10);
        let rejected = res.is_err();
        let live_intact = NoteStore::open(&d.join("notes.db"))
            .ok()
            .and_then(|s| s.get_note(&id).ok().flatten())
            .is_some_and(|n| n.content == "Live precious note");
        add_b(
            "corrupt_backup_rejected_safely",
            rejected && live_intact,
            format!("rejected={rejected} live_intact={live_intact}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // Backup & restore via app preserves notes + attached images
    {
        let d = temp_dir("bk-roundtrip");
        let mut app = launch_app_in(&d);
        let (_, rel) = import_image_file(&app.data_dir, &fixtures.join("sample.png")).unwrap();
        let img_path = resolve_image_path(&app.data_dir, &rel).unwrap();
        let orig_bytes = std::fs::read(&img_path).unwrap();
        let id = app.ephemeral[0].id.clone();
        let note_text = format!("Backed up note\n![pic]({rel})");
        app.persist_note_by_id(&id, &note_text);
        app.backup_now(1.0);
        let backups = rustnotes::storage::list_backups(&d.join("backups")).unwrap_or_default();
        // Mutate note AND delete image on disk to simulate loss
        app.persist_note_by_id(&id, "Overwritten!");
        let _ = std::fs::remove_file(&img_path);
        if let Some(bk) = backups.first() {
            app.restore_backup_path(&bk.path, 2.0);
        }
        let note_ok = app.ephemeral.iter().any(|n| n.content == note_text);
        let img_restored = img_path.exists()
            && std::fs::read(&img_path).ok().as_deref() == Some(orig_bytes.as_slice());
        add_b(
            "backup_restore_preserves_notes_and_images",
            note_ok && img_restored,
            format!("note_ok={note_ok} img_restored={img_restored}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    // ZIP export includes ephemeral + slotted + void + attached images byte-for-byte
    {
        let d = temp_dir("zip-roundtrip");
        let mut app = launch_app_in(&d);
        let (_, rel) = import_image_file(&app.data_dir, &fixtures.join("sample.png")).unwrap();
        let orig_img = std::fs::read(resolve_image_path(&app.data_dir, &rel).unwrap()).unwrap();
        let eph_id = app.ephemeral[0].id.clone();
        app.persist_note_by_id(&eph_id, &format!("Ephemeral ZIP body\n![pic]({rel})"));
        let slot_id = app.slotted[0].id.clone();
        app.persist_note_by_id(&slot_id, "Slotted ZIP body");
        let void_note = app.store.create_ephemeral("Void ZIP body").unwrap();
        app.reload_notes();
        app.delete_ephemeral_note(&void_note.id);

        app.export_all_zip(1.0);
        let exports_dir = d.join("exports");
        let zip_file = std::fs::read_dir(&exports_dir)
            .ok()
            .and_then(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .find(|p| p.extension().and_then(|x| x.to_str()) == Some("zip"))
            });
        let (mut has_eph, mut has_slot, mut has_void, mut has_img) = (false, false, false, false);
        if let Some(zp) = zip_file {
            if let Ok(f) = std::fs::File::open(&zp) {
                if let Ok(mut ar) = zip::ZipArchive::new(f) {
                    for i in 0..ar.len() {
                        if let Ok(mut entry) = ar.by_index(i) {
                            let name = entry
                                .name()
                                .map(|c| c.into_owned())
                                .unwrap_or_default();
                            let mut buf = Vec::new();
                            let _ = std::io::Read::read_to_end(&mut entry, &mut buf);
                            if name == rel && buf == orig_img {
                                has_img = true;
                            }
                            if let Ok(txt) = std::str::from_utf8(&buf) {
                                if txt.contains("Ephemeral ZIP body") {
                                    has_eph = true;
                                }
                                if txt.contains("Slotted ZIP body") {
                                    has_slot = true;
                                }
                                if txt.contains("Void ZIP body") {
                                    has_void = true;
                                }
                            }
                        }
                    }
                }
            }
        }
        add_b(
            "zip_export_includes_all_spaces_and_images",
            has_eph && has_slot && has_void && has_img,
            format!("eph={has_eph} slot={has_slot} void={has_void} img={has_img}"),
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    SafetyReport {
        durability_checks: CheckSuite {
            passed: dur.iter().filter(|c| c.passed).count(),
            total: dur.len(),
            items: dur,
        },
        undo_checks: CheckSuite {
            passed: undo.iter().filter(|c| c.passed).count(),
            total: undo.len(),
            items: undo,
        },
        backup_zip_checks: CheckSuite {
            passed: bz.iter().filter(|c| c.passed).count(),
            total: bz.len(),
            items: bz,
        },
    }
}

fn eval_startup_and_search() -> StartupSearchReport {
    let dir_1000 = temp_dir("db-1000");
    let db_1000 = seed_n_note_db(&dir_1000, 1000);
    let dir_10 = temp_dir("db-10");
    let db_10 = seed_n_note_db(&dir_10, 10);

    // Cold init 1000 vs 10
    let mut init_1000 = Vec::with_capacity(BENCH_RUNS);
    let mut init_1000_err = 0usize;
    for _ in 0..BENCH_RUNS {
        let t0 = Instant::now();
        let app = launch_app_in(&dir_1000);
        init_1000.push(t0.elapsed().as_secs_f64() * 1000.0);
        if app.ephemeral.len() < 1000 {
            init_1000_err += 1;
        }
    }
    let mut init_10 = Vec::with_capacity(BENCH_RUNS);
    for _ in 0..BENCH_RUNS {
        let t0 = Instant::now();
        let app = launch_app_in(&dir_10);
        init_10.push(t0.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(app.ephemeral.len());
    }

    // Search latency 1000 vs 10 across 10 varied queries
    let queries = [
        "Quantum Compiler",
        "alpha-420",
        "SQLite FTS5",
        "budget",
        "milestone",
        "quantum benchmarks",
        "Launchpad",
        "compiler latency",
        "nonexistent_xyz_999",
        "Architecture",
    ];

    let store_1000 = NoteStore::open(&db_1000).unwrap();
    let mut s1000_runs = Vec::with_capacity(BENCH_RUNS);
    let mut s1000_work = 0usize;
    let mut s1000_err = 0usize;
    for _ in 0..BENCH_RUNS {
        let mut qs = Vec::with_capacity(queries.len());
        for q in &queries {
            let t0 = Instant::now();
            match store_1000.search_notes(q, false) {
                Ok(res) => {
                    qs.push(t0.elapsed().as_secs_f64() * 1000.0);
                    s1000_work += res.len() + 1;
                }
                Err(_) => s1000_err += 1,
            }
        }
        s1000_runs.push(p95_ms(&mut qs));
    }

    let store_10 = NoteStore::open(&db_10).unwrap();
    let mut s10_runs = Vec::with_capacity(BENCH_RUNS);
    for _ in 0..BENCH_RUNS {
        let mut qs = Vec::with_capacity(queries.len());
        for q in &queries {
            let t0 = Instant::now();
            let res = store_10.search_notes(q, false).unwrap();
            qs.push(t0.elapsed().as_secs_f64() * 1000.0);
            std::hint::black_box(res.len());
        }
        s10_runs.push(p95_ms(&mut qs));
    }

    // UI SearchPaneState::filtered_notes on 1000 notes
    let all_1000 = store_1000.list_ephemeral().unwrap();
    let slotted_9 = store_1000.list_slotted().unwrap();
    let mut pane_runs = Vec::with_capacity(BENCH_RUNS);
    let mut pane_work = 0usize;
    for _ in 0..BENCH_RUNS {
        let mut pane = SearchPaneState::default();
        pane.query_edit.replace_text("compiler");
        let t0 = Instant::now();
        let hits = pane.filtered_notes(&all_1000, &slotted_9);
        pane_runs.push(t0.elapsed().as_secs_f64() * 1000.0);
        pane_work += hits.len();
    }

    // Search relevance checks
    let mut rel = Vec::new();
    let mut add_r = |name: &str, ok: bool, detail: String| {
        rel.push(CheckItem {
            name: name.to_owned(),
            passed: ok,
            detail,
        });
    };

    // 1. Title / exact match ("Quantum Compiler Architecture") ranks #1 above body-only mention
    let r1 = store_1000.search_notes("quantum compiler", false).unwrap_or_default();
    let title_first = r1
        .first()
        .is_some_and(|n| n.content.starts_with("Quantum Compiler Architecture"));
    add_r(
        "search_title_ranks_above_body",
        title_first && r1.len() >= 2,
        format!(
            "count={} first={:?}",
            r1.len(),
            r1.first().map(|n| n.first_line())
        ),
    );

    // 2. Multi-word non-contiguous query ("quantum latency") finds the note containing both words
    let r2 = store_1000.search_notes("quantum latency", false).unwrap_or_default();
    let multi_word_ok = r2
        .iter()
        .any(|n| n.content.starts_with("Quantum Compiler Architecture"));
    add_r(
        "search_multi_word_non_contiguous",
        multi_word_ok,
        format!("count={}", r2.len()),
    );

    // 3. Prefix query ("compil") matches Compiler
    let r3 = store_1000.search_notes("compil", false).unwrap_or_default();
    add_r(
        "search_prefix_match",
        r3.iter().any(|n| n.content.contains("Compiler")),
        format!("count={}", r3.len()),
    );

    // 4. Case-insensitive match ("LAUNCHPAD")
    let r4 = store_1000.search_notes("LAUNCHPAD", false).unwrap_or_default();
    add_r(
        "search_case_insensitive",
        r4.iter().any(|n| n.content.contains("Launchpad")),
        format!("count={}", r4.len()),
    );

    // 5. Empty query returns all 1000 notes
    let r5 = store_1000.search_notes("", false).unwrap_or_default();
    add_r(
        "search_empty_returns_all",
        r5.len() >= 1000,
        format!("count={}", r5.len()),
    );

    let _ = std::fs::remove_dir_all(&dir_1000);
    let _ = std::fs::remove_dir_all(&dir_10);

    StartupSearchReport {
        cold_init_1000_ms: compute_stat(init_1000, BENCH_RUNS * 1000, init_1000_err),
        cold_init_10_ms: compute_stat(init_10, BENCH_RUNS * 10, 0),
        search_1000_p95_ms: compute_stat(s1000_runs, s1000_work, s1000_err),
        search_10_p95_ms: compute_stat(s10_runs, BENCH_RUNS * queries.len(), 0),
        search_pane_filter_1000_ms: compute_stat(pane_runs, pane_work, 0),
        search_relevance_checks: CheckSuite {
            passed: rel.iter().filter(|c| c.passed).count(),
            total: rel.len(),
            items: rel,
        },
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut fixtures = PathBuf::from(".hillclimb/fixtures");
    let mut out_path: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--fixtures" => {
                i += 1;
                fixtures = PathBuf::from(&args[i]);
            }
            "--out" => {
                i += 1;
                out_path = Some(PathBuf::from(&args[i]));
            }
            other => {
                eprintln!("unknown arg: {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let heavy_note = make_heavy_1500_line_note();
    let easy_note = make_easy_20_line_note();
    eprintln!(
        "[hillclimb_eval] heavy_note={} lines ({} bytes), easy_note={} lines",
        heavy_note.lines().count(),
        heavy_note.len(),
        easy_note.lines().count()
    );

    let keystroke_heavy_1500_p95_ms = bench_keystroke_latency(&heavy_note, "heavy1500");
    let keystroke_easy_20_p95_ms = bench_keystroke_latency(&easy_note, "easy20");
    let note_switch_1000_p95_ms = bench_note_switching(1000, "1000");
    let note_switch_10_p95_ms = bench_note_switching(10, "10");
    let (ui_paste_png_ms, ui_file_drop_4_ms, ui_ocr_trigger_ms, ocr_completed_count, png_4k_bytes, png_4k_encode_ms) =
        bench_ui_blocking_image_and_ocr(&fixtures);

    let speed = SpeedReport {
        keystroke_heavy_1500_p95_ms,
        keystroke_easy_20_p95_ms,
        note_switch_1000_p95_ms,
        note_switch_10_p95_ms,
        ui_paste_png_ms,
        ui_file_drop_4_ms,
        ui_ocr_trigger_ms,
        ocr_completed_count,
        png_4k_bytes,
        png_4k_encode_ms,
    };

    let usability = eval_usability(&fixtures);
    let markdown = eval_markdown();
    let images = eval_images(&fixtures, png_4k_bytes);
    let safety = eval_safety(&fixtures);
    let startup_search = eval_startup_and_search();

    let total_errors = speed.keystroke_heavy_1500_p95_ms.error_count
        + speed.keystroke_easy_20_p95_ms.error_count
        + speed.note_switch_1000_p95_ms.error_count
        + speed.note_switch_10_p95_ms.error_count
        + speed.ui_paste_png_ms.error_count
        + speed.ui_file_drop_4_ms.error_count
        + speed.ui_ocr_trigger_ms.error_count
        + startup_search.cold_init_1000_ms.error_count
        + startup_search.search_1000_p95_ms.error_count;

    let total_work_items = speed.keystroke_heavy_1500_p95_ms.work_count
        + speed.note_switch_1000_p95_ms.work_count
        + speed.ui_paste_png_ms.work_count
        + speed.ui_file_drop_4_ms.work_count
        + speed.ui_ocr_trigger_ms.work_count
        + startup_search.cold_init_1000_ms.work_count
        + startup_search.search_1000_p95_ms.work_count;

    let report = EvalReport {
        bench_runs: BENCH_RUNS,
        speed,
        usability,
        markdown,
        images,
        safety,
        startup_search,
        total_errors,
        total_work_items,
    };

    let json = serde_json::to_string_pretty(&report).expect("serialize report");
    if let Some(p) = out_path {
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&p, &json).expect("write report");
    } else {
        println!("{json}");
    }
}
