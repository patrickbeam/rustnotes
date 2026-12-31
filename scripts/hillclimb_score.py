#!/usr/bin/env python3
"""Frozen repeatable scoring harness for the rustnotes hillclimb.

Runs:
  1. Release build (`cargo build --release --features rune/tooling --bin rustnotes --example hillclimb_eval`)
  2. Frozen image & DB fixture generation (deterministic, idempotent)
  3. `hillclimb_eval` release benchmarks (7 runs median + range, error & work counts, easy vs heavy contrast)
  4. Headless release `rustnotes` captures (`--snap`, `--tree`, `--script`, `--trace`) across:
     - Built-in scenes (`bullets`, `image`, `math`, `search`, `settings`, `void`) at 420x280 & 960x680, light & dark
     - Heavy 1,500-line note interactive typing trace (7 runs median + range)
     - 1,000-note cold launch first-frame benchmark (7 runs median + range + 10-note sensitivity contrast)
     - 15-image note idle wakeup & peak RSS (`ru_maxrss`) check
     - Split-screen + Find bar & Lightbox visual captures
  5. Exact weighted composite & per-category scoring (0.00 to 10.00) combining objective metrics
     with blind qualitative UX review JSON (11.75% of total composite, strictly <= 30%).
"""

import argparse
import json
import os
import re
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FIXTURES_DIR = ROOT / ".hillclimb" / "fixtures"
BIN_RELEASE = ROOT / "target" / "release" / "rustnotes"
EVAL_RELEASE = ROOT / "target" / "release" / "examples" / "hillclimb_eval"
BENCH_RUNS = 7

BUILTIN_SCENES = ["bullets", "image", "math", "search", "settings", "void"]


def run_cmd(cmd, *, cwd=ROOT, check=True, capture=True):
    return subprocess.run(
        cmd,
        cwd=str(cwd),
        check=check,
        stdout=subprocess.PIPE if capture else None,
        stderr=subprocess.PIPE if capture else None,
        text=True,
    )


def run_with_rusage(cmd, *, cwd=ROOT):
    """Run subprocess and return (returncode, stdout, stderr, wall_ms, max_rss_mb)."""
    t0 = time.perf_counter()
    proc = subprocess.Popen(
        cmd,
        cwd=str(cwd),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    _, status, rusage = os.wait4(proc.pid, 0)
    wall_ms = (time.perf_counter() - t0) * 1000.0
    stdout = proc.stdout.read() if proc.stdout else ""
    stderr = proc.stderr.read() if proc.stderr else ""
    if proc.stdout:
        proc.stdout.close()
    if proc.stderr:
        proc.stderr.close()
    rc = os.waitstatus_to_exitcode(status)
    max_rss_mb = rusage.ru_maxrss / 1024.0  # Linux ru_maxrss is in KiB
    return rc, stdout, stderr, wall_ms, max_rss_mb


def ensure_fixtures():
    """Generate deterministic real image fixtures across all 6 formats + OCR + aspect ratios."""
    FIXTURES_DIR.mkdir(parents=True, exist_ok=True)
    marker = FIXTURES_DIR / ".ready_v2"
    if marker.exists():
        return

    font_path = ROOT / "assets" / "fonts" / "MesloLGM-Bold.ttf"

    # 1. Six standard image formats
    base_png = FIXTURES_DIR / "sample.png"
    run_cmd([
        "magick", "-size", "240x160", "gradient:#2b4c7e-#567ebb",
        "-fill", "#f5f7fa", "-draw", "roundrectangle 20,20 220,140 12,12",
        "-fill", "#1f2933", "-draw", "rectangle 40,48 160,64",
        str(base_png),
    ])
    for ext in ["jpg", "gif", "webp", "bmp"]:
        run_cmd(["magick", str(base_png), str(FIXTURES_DIR / f"sample.{ext}")])

    svg_text = (
        '<svg xmlns="http://www.w3.org/2000/svg" width="240" height="160" viewBox="0 0 240 160">'
        '<rect width="240" height="160" rx="12" fill="#2b4c7e"/>'
        '<circle cx="80" cy="80" r="36" fill="#70c1b3"/>'
        '<rect x="132" y="50" width="76" height="60" rx="8" fill="#f3ffbd"/>'
        "</svg>"
    )
    (FIXTURES_DIR / "sample.svg").write_text(svg_text, encoding="utf-8")

    # 2. Large 1920x1080 PNG for clipboard paste & 4 realistic multi-MB files for drop benchmark
    large_png = FIXTURES_DIR / "paste_1920x1080.png"
    run_cmd([
        "magick", "-size", "1920x1080", "plasma:fractal",
        str(large_png),
    ])
    shutil.copy2(large_png, FIXTURES_DIR / "drop_1.png")
    run_cmd(["magick", str(large_png), "-quality", "95", str(FIXTURES_DIR / "drop_2.jpg")])
    run_cmd(["magick", str(large_png), "-quality", "90", str(FIXTURES_DIR / "drop_3.webp")])
    run_cmd(["magick", str(large_png), str(FIXTURES_DIR / "drop_4.bmp")])

    # 3. Four varied-aspect PNGs for zero-layout-shift check
    for name, dims, col in [
        ("aspect_wide.png", "600x200", "#3d5a80"),
        ("aspect_tall.png", "240x480", "#98c1d9"),
        ("aspect_square.png", "300x300", "#ee6c4d"),
        ("aspect_small.png", "120x80", "#293241"),
    ]:
        run_cmd(["magick", "-size", dims, f"xc:{col}", str(FIXTURES_DIR / name)])

    # 4. Crisp high-contrast OCR images (PNG and WebP) using bundled font
    ocr_png = FIXTURES_DIR / "ocr_text.png"
    run_cmd([
        "magick", "-size", "600x180", "xc:white",
        "-font", str(font_path), "-fill", "black", "-pointsize", "52",
        "-gravity", "center", "-annotate", "+0+0", "INVOICE 42.50",
        str(ocr_png),
    ])
    run_cmd(["magick", str(ocr_png), str(FIXTURES_DIR / "ocr_text.webp")])

    # 5. Corrupt truncated PNG
    (FIXTURES_DIR / "corrupt.png").write_bytes(b"\x89PNG\r\n\x1a\nCORRUPT_DATA_TRUNCATED")

    # 6. 15 diverse images for heavy-image RSS & idle-wakeup test
    colors = [
        "#264653", "#2a9d8f", "#e9c46a", "#f4a261", "#e76f51",
        "#1d3557", "#457b9d", "#a8dadc", "#6d597a", "#b56576",
        "#355070", "#52796f", "#84a98c", "#bc6c25", "#606c38",
    ]
    for i, c in enumerate(colors):
        run_cmd([
            "magick", "-size", "480x300", f"xc:{c}",
            "-font", str(font_path), "-fill", "white", "-pointsize", "36",
            "-gravity", "center", "-annotate", "+0+0", f"IMG {i + 1}",
            str(FIXTURES_DIR / f"heavy_img_{i:02d}.png"),
        ])

    marker.write_text("ok\n", encoding="utf-8")


def parse_rune_metrics(stderr_text):
    """Extract first_frame_ms, frame_p95_ms, animating_frames, at_rest_frames from Rune stderr."""
    out = {
        "gpu_init_ms": None,
        "first_frame_ms": None,
        "frame_p50_ms": None,
        "frame_p95_ms": None,
        "animating_frames": 0,
        "at_rest_frames": 0,
        "over_budget": 0,
    }
    m = re.search(
        r"gpu init ([0-9.]+) ms, first frame ([0-9.]+) ms, frame cpu mean [0-9.]+ ms p50 ([0-9.]+) p95 ([0-9.]+)",
        stderr_text,
    )
    if m:
        out["gpu_init_ms"] = float(m.group(1))
        out["first_frame_ms"] = float(m.group(2))
        out["frame_p50_ms"] = float(m.group(3))
        out["frame_p95_ms"] = float(m.group(4))
    m2 = re.search(r"over budget (\d+) of", stderr_text)
    if m2:
        out["over_budget"] = int(m2.group(1))
    m3 = re.search(r"animating frames (\d+).*?at-rest frames (\d+)", stderr_text)
    if m3:
        out["animating_frames"] = int(m3.group(1))
        out["at_rest_frames"] = int(m3.group(2))
    return out


def make_1500_line_note():
    lines = [
        "math: Quarterly Architecture & Budget Scratchpad",
        "base_rate: 145",
        "team_size: 8",
        "sprint_cost: base_rate * team_size * 40 =",
    ]
    for b in range(75):
        lines.extend([
            "",
            f"## Section {b}: Planning & Estimates",
            f"Review **bold metrics** with *italic notes*, __underlined items__, ~~deprecated~~, and `code_{b}`.",
            f"Docs at [Spec {b}](https://example.com/spec/{b}) and https://rust-lang.org/learn/{b}",
            f"> Quoted decision {b}: keep latency under 4 ms with escaped \\*stars\\*.",
            "1. Primary milestone",
            "  1. Sub-task alpha",
            "    1. Granular verification",
            "- [ ] Checklist item pending",
            "- [x] Checklist item completed",
            f"cost_{b}: sprint_cost + {b * 25} =",
            f"budget_{b}: cost_{b} + 10% =",
            "```rust",
            f"fn compute_{b}(x: usize) -> usize {{ x * 2 + {b} }}",
            "let total = compute_0(42);",
            "```",
            "| Metric | Target | Status |",
            "| --- | ---: | :---: |",
            f"| p95_{b} | 4.0ms | ok |",
            "---",
        ])
    while len(lines) < 1500:
        lines.append("- Trailing scratchpad line with **bold** and `code`")
    return "\n".join(lines)


def seed_sqlite_notes(data_dir: Path, contents: list[str], settings_overrides=None):
    """Initialize a valid rustnotes DB by letting the binary create schema once, then bulk-inserting notes."""
    data_dir.mkdir(parents=True, exist_ok=True)
    # Bootstrap schema via offline URL dispatch
    run_cmd([
        str(BIN_RELEASE),
        "--data-dir", str(data_dir),
        "--url", "antinote://x-callback-url/createNote?content=Bootstrap",
    ])
    db_path = data_dir / "notes.db"
    conn = sqlite3.connect(str(db_path))
    cur = conn.cursor()
    cur.execute("DELETE FROM notes WHERE slot_index IS NULL")
    now = "2026-12-29T12:00:00Z"
    rows = []
    for idx, body in enumerate(contents):
        uid = f"00000000-0000-4000-8000-{idx:012d}"
        stack_order = len(contents) - idx
        rows.append((uid, None, body, stack_order, now, now))
    cur.executemany(
        "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
        rows,
    )
    if settings_overrides:
        row = cur.execute("SELECT json FROM settings WHERE id = 1").fetchone()
        data = json.loads(row[0]) if row else {}
        data.update(settings_overrides)
        cur.execute(
            "INSERT OR REPLACE INTO settings (id, json, updated_at) VALUES (1, ?, ?)",
            (json.dumps(data), now),
        )
    conn.commit()
    conn.close()


def stat_summary(vals, work_count, error_count):
    s = sorted(vals)
    return {
        "median": round(statistics.median(s), 4) if s else 0.0,
        "min": round(s[0], 4) if s else 0.0,
        "max": round(s[-1], 4) if s else 0.0,
        "runs": [round(v, 4) for v in vals],
        "work_count": work_count,
        "error_count": error_count,
    }


def bench_headless_heavy_and_captures(captures_dir: Path, skip_snaps: bool):
    captures_dir.mkdir(parents=True, exist_ok=True)
    tmp_root = Path(tempfile.mkdtemp(prefix="rustnotes-hc-hl-"))
    try:
        # 1. Capture built-in scenes (420x280 & 960x680, dark & light) for UX review & smoke gate
        scene_smoke_errors = 0
        scene_captures = []
        if not skip_snaps:
            for scene in BUILTIN_SCENES:
                for size in ["960x680", "420x280"]:
                    for theme_flag, theme_name in [("--dark", "dark"), ("--light", "light")]:
                        # Capture all 6 scenes at 960x680 dark+light and 420x280 dark; plus bullets/settings/search at 420x280 light
                        if size == "420x280" and theme_name == "light" and scene not in ("bullets", "settings", "search"):
                            continue
                        sdir = tmp_root / f"scene_{scene}_{size}_{theme_name}"
                        sdir.mkdir(parents=True, exist_ok=True)
                        base = captures_dir / f"{scene}_{size}_{theme_name}"
                        rc, _, stderr, _, _ = run_with_rusage([
                            str(BIN_RELEASE),
                            "--data-dir", str(sdir),
                            "--scene", scene,
                            "--size", size,
                            theme_flag,
                            "--snap", str(base) + ".png",
                            "--tree", str(base) + ".tree.json",
                            "--trace", str(base) + ".trace.jsonl",
                        ])
                        png_ok = (Path(str(base) + ".png")).exists() and (Path(str(base) + ".png")).stat().st_size > 500
                        if rc != 0 or not png_ok:
                            scene_smoke_errors += 1
                        scene_captures.append({
                            "name": f"{scene}_{size}_{theme_name}",
                            "rc": rc,
                            "png": str(base) + ".png",
                            "tree": str(base) + ".tree.json",
                            "metrics": parse_rune_metrics(stderr),
                        })

            # Additional heavy UX captures: split_find (960x680 dark & light, 420x280 dark) + light theme + lightbox + image_error
            for size, theme_flag, theme_name, mode_val in [
                ("960x680", "--dark", "dark", "Dark"),
                ("960x680", "--light", "light", "Light"),
                ("420x280", "--dark", "dark", "Dark"),
                ("420x280", "--light", "light", "Light"),
            ]:
                split_dir = tmp_root / f"split_find_{size}_{theme_name}"
                seed_sqlite_notes(
                    split_dir,
                    [
                        "# Release Notes\n- Check **split screen** focus\n- Verify Find & Replace bar\n- Match alpha beta alpha\n\n| Metric | Value |\n| --- | ---: |\n| Latency | 2.1ms |",
                        "Secondary reference note",
                    ],
                    settings_overrides={"split_screen": True, "color_mode": mode_val},
                )
                find_script = tmp_root / f"open_find_{size}_{theme_name}.json"
                find_script.write_text(json.dumps([
                    {"t": 0.05, "type": "key", "name": "f", "cmd": True, "shift": True},
                    {"t": 0.12, "type": "type", "text": "alpha", "every": 0.01},
                ]), encoding="utf-8")
                base = captures_dir / f"split_find_{size}_{theme_name}"
                rc, _, stderr, _, _ = run_with_rusage([
                    str(BIN_RELEASE),
                    "--data-dir", str(split_dir),
                    "--size", size,
                    theme_flag,
                    "--script", str(find_script),
                    "--snap", str(base) + ".png",
                    "--tree", str(base) + ".tree.json",
                    "--trace", str(base) + ".trace.jsonl",
                ])
                if rc != 0:
                    scene_smoke_errors += 1
                scene_captures.append({
                    "name": f"split_find_{size}_{theme_name}",
                    "rc": rc,
                    "png": str(base) + ".png",
                    "tree": str(base) + ".tree.json",
                    "metrics": parse_rune_metrics(stderr),
                })

            # Lightbox capture
            lb_dir = tmp_root / "lightbox"
            lb_dir.mkdir(parents=True, exist_ok=True)
            lb_script = tmp_root / "open_lightbox.json"
            lb_script.write_text(json.dumps([
                {"t": 0.08, "type": "tap", "key": "img-surface-primary-0"},
            ]), encoding="utf-8")
            base = captures_dir / "lightbox_960x680_dark"
            rc, _, stderr, _, _ = run_with_rusage([
                str(BIN_RELEASE),
                "--data-dir", str(lb_dir),
                "--scene", "image",
                "--size", "960x680",
                "--dark",
                "--script", str(lb_script),
                "--snap", str(base) + ".png",
                "--tree", str(base) + ".tree.json",
            ])
            if rc != 0:
                scene_smoke_errors += 1
            scene_captures.append({
                "name": "lightbox_960x680_dark",
                "rc": rc,
                "png": str(base) + ".png",
                "tree": str(base) + ".tree.json",
                "metrics": parse_rune_metrics(stderr),
            })

            # Image error / missing state capture
            err_dir = tmp_root / "img_error"
            seed_sqlite_notes(
                err_dir,
                ["# Missing Image Check\n![Broken chart](images/missing-file-404.png)\nFallback text below."],
                settings_overrides={"color_mode": "Dark"},
            )
            base = captures_dir / "image_error_960x680_dark"
            rc, _, stderr, _, _ = run_with_rusage([
                str(BIN_RELEASE),
                "--data-dir", str(err_dir),
                "--size", "960x680",
                "--dark",
                "--snap", str(base) + ".png",
                "--tree", str(base) + ".tree.json",
            ])
            if rc != 0:
                scene_smoke_errors += 1
            scene_captures.append({
                "name": "image_error_960x680_dark",
                "rc": rc,
                "png": str(base) + ".png",
                "tree": str(base) + ".tree.json",
                "metrics": parse_rune_metrics(stderr),
            })

        # 2. Heavy 1,500-line interactive typing headless frame CPU p95 (7 runs)
        heavy_note_dir = tmp_root / "heavy_1500_src"
        seed_sqlite_notes(heavy_note_dir, [make_1500_line_note()])
        typing_script = tmp_root / "type_1500.json"
        typing_script.write_text(json.dumps([
            {"t": 0.02, "focus_key": "note-editor-primary"},
            {"t": 0.06, "type": "type", "text": "quick scratchpad edit 2026", "every": 0.02},
            {"t": 0.65, "type": "key", "name": "Left"},
            {"t": 0.68, "type": "key", "name": "Left"},
            {"t": 0.72, "type": "key", "name": "Right"},
        ]), encoding="utf-8")

        heavy_frame_p95s = []
        heavy_frame_errs = 0
        for r in range(BENCH_RUNS):
            run_dir = tmp_root / f"heavy_1500_r{r}"
            shutil.copytree(heavy_note_dir, run_dir)
            trace_out = tmp_root / f"heavy_1500_r{r}.trace"
            rc, _, stderr, _, _ = run_with_rusage([
                str(BIN_RELEASE),
                "--data-dir", str(run_dir),
                "--size", "960x680",
                "--script", str(typing_script),
                "--trace", str(trace_out),
            ])
            m = parse_rune_metrics(stderr)
            if rc != 0 or m["frame_p95_ms"] is None:
                heavy_frame_errs += 1
            else:
                heavy_frame_p95s.append(m["frame_p95_ms"])

        # 3. Cold launch to first interactive frame on 1,000-note DB (7 runs) vs 10-note DB (3 runs)
        filler = "Scratchpad discussion paragraph covering parser latency, GPU glyph caching, offline SQLite WAL durability, image pipeline memory limits, and keyboard navigation polish.\n" * 16
        db1000_dir = tmp_root / "cold_1000"
        seed_sqlite_notes(
            db1000_dir,
            [f"# Note {i}\nBody content for note {i} with tags alpha-{i} and budget {i * 10}.\n{filler}" for i in range(1000)],
        )
        db10_dir = tmp_root / "cold_10"
        seed_sqlite_notes(
            db10_dir,
            [f"# Note {i}\nBody content for note {i}.\n{filler}" for i in range(10)],
        )
        cold_1000_first = []
        cold_1000_wall = []
        cold_1000_errs = 0
        for r in range(BENCH_RUNS):
            snap_out = tmp_root / f"cold1000_{r}.png"
            rc, _, stderr, wall_ms, _ = run_with_rusage([
                str(BIN_RELEASE),
                "--data-dir", str(db1000_dir),
                "--size", "960x680",
                "--snap", str(snap_out),
            ])
            m = parse_rune_metrics(stderr)
            if rc != 0 or m["first_frame_ms"] is None or not snap_out.exists():
                cold_1000_errs += 1
            else:
                cold_1000_first.append(m["first_frame_ms"])
                cold_1000_wall.append(wall_ms)

        cold_10_first = []
        cold_10_wall = []
        for r in range(3):
            snap_out = tmp_root / f"cold10_{r}.png"
            rc, _, stderr, wall_ms, _ = run_with_rusage([
                str(BIN_RELEASE),
                "--data-dir", str(db10_dir),
                "--size", "960x680",
                "--snap", str(snap_out),
            ])
            m = parse_rune_metrics(stderr)
            if rc == 0 and m["first_frame_ms"] is not None:
                cold_10_first.append(m["first_frame_ms"])
                cold_10_wall.append(wall_ms)

        # 4. 15-image note: idle CPU wakeups (--frames 60 after settle) + peak RSS (ru_maxrss)
        img15_dir = tmp_root / "heavy_15_images"
        (img15_dir / "images").mkdir(parents=True, exist_ok=True)
        img_lines = ["# Image Heavy Note (15 Attachments)"]
        for i in range(15):
            fname = f"img-heavy-{i:02d}.png"
            shutil.copy2(FIXTURES_DIR / f"heavy_img_{i:02d}.png", img15_dir / "images" / fname)
            img_lines.append(f"![Attachment {i + 1}](images/{fname})")
        seed_sqlite_notes(img15_dir, ["\n".join(img_lines)])

        rss_runs = []
        anim_runs = []
        img15_errs = 0
        for r in range(3):
            trace_out = tmp_root / f"img15_{r}.trace"
            snap_out = captures_dir / "heavy_15_images_960x680_dark.png" if (r == 0 and not skip_snaps) else tmp_root / f"img15_{r}.png"
            rc, _, stderr, _, rss_mb = run_with_rusage([
                str(BIN_RELEASE),
                "--data-dir", str(img15_dir),
                "--size", "960x680",
                "--dark",
                "--settle",
                "--frames", "60",
                "--snap", str(snap_out),
                "--trace", str(trace_out),
            ])
            m = parse_rune_metrics(stderr)
            if rc != 0:
                img15_errs += 1
            else:
                rss_runs.append(rss_mb)
                anim_runs.append(m["animating_frames"])

        return {
            "scene_smoke_errors": scene_smoke_errors,
            "scene_captures": scene_captures,
            "heavy_1500_frame_p95_ms": stat_summary(heavy_frame_p95s, len(heavy_frame_p95s) * 29, heavy_frame_errs),
            "cold_1000_first_frame_ms": stat_summary(cold_1000_first, len(cold_1000_first), cold_1000_errs),
            "cold_1000_wall_ms": stat_summary(cold_1000_wall, len(cold_1000_wall), cold_1000_errs),
            "cold_10_first_frame_ms": stat_summary(cold_10_first, len(cold_10_first), 0),
            "cold_10_wall_ms": stat_summary(cold_10_wall, len(cold_10_wall), 0),
            "img15_peak_rss_mb": stat_summary(rss_runs, len(rss_runs) * 15, img15_errs),
            "img15_idle_anim_frames": stat_summary(anim_runs, len(anim_runs) * 60, img15_errs),
        }
    finally:
        shutil.rmtree(tmp_root, ignore_errors=True)


def interp_lower_better(val: float, points: list[tuple[float, float]]) -> float:
    """Piecewise linear score (0..10) where lower metric values are better."""
    if val <= points[0][0]:
        return points[0][1]
    for (x0, y0), (x1, y1) in zip(points, points[1:]):
        if val <= x1:
            frac = (val - x0) / (x1 - x0)
            return y0 + frac * (y1 - y0)
    return points[-1][1]


def suite_score(suite: dict) -> float:
    return 10.0 * (suite["passed"] / suite["total"]) if suite["total"] > 0 else 0.0


def compute_scores(eval_data: dict, headless_data: dict, ux_review: dict | None):
    sp = eval_data["speed"]
    us = eval_data["usability"]
    md = eval_data["markdown"]
    im = eval_data["images"]
    sf = eval_data["safety"]
    ss = eval_data["startup_search"]

    # Category 1: Speed of note taking (25%)
    s1a = interp_lower_better(
        sp["keystroke_heavy_1500_p95_ms"]["median"],
        [(1.5, 10.0), (4.0, 9.0), (8.0, 7.0), (16.0, 4.0), (40.0, 0.0)],
    )
    if sp["keystroke_heavy_1500_p95_ms"]["error_count"] > 0:
        s1a = 0.0
    s1b = interp_lower_better(
        sp["note_switch_1000_p95_ms"]["median"],
        [(1.5, 10.0), (4.0, 9.5), (8.0, 9.0), (16.0, 6.0), (40.0, 0.0)],
    )
    if sp["note_switch_1000_p95_ms"]["error_count"] > 0:
        s1b = 0.0
    s1c_paste = interp_lower_better(
        sp["ui_paste_png_ms"]["median"],
        [(1.0, 10.0), (3.0, 9.0), (10.0, 6.0), (50.0, 0.0)],
    ) if sp["ui_paste_png_ms"]["error_count"] == 0 else 0.0
    s1c_drop = interp_lower_better(
        sp["ui_file_drop_4_ms"]["median"],
        [(1.0, 10.0), (3.0, 9.0), (10.0, 6.0), (50.0, 0.0)],
    ) if sp["ui_file_drop_4_ms"]["error_count"] == 0 else 0.0
    s1c_ocr = interp_lower_better(
        sp["ui_ocr_trigger_ms"]["median"],
        [(1.0, 10.0), (3.0, 9.0), (20.0, 5.0), (150.0, 0.0)],
    ) if (sp["ui_ocr_trigger_ms"]["error_count"] == 0 and sp["ocr_completed_count"] == BENCH_RUNS) else 0.0
    s1c = (s1c_paste + s1c_drop + s1c_ocr) / 3.0
    s1d = interp_lower_better(
        headless_data["heavy_1500_frame_p95_ms"]["median"],
        [(4.0, 10.0), (8.0, 9.0), (16.67, 6.0), (40.0, 0.0)],
    ) if headless_data["heavy_1500_frame_p95_ms"]["error_count"] == 0 else 0.0
    cat1 = 0.35 * s1a + 0.25 * s1b + 0.25 * s1c + 0.15 * s1d

    # Category 2: Usability and core editing loop (20%)
    s2a = suite_score(us["workflow_checks"])
    s2b = interp_lower_better(
        us["image_layout_shift_max_px"],
        [(1.0, 10.0), (4.0, 9.0), (20.0, 6.0), (120.0, 0.0)],
    )
    ux_cat2 = float(ux_review["usability_visual_score"]) if ux_review else 0.0
    cat2 = 0.35 * s2a + 0.25 * s2b + 0.40 * ux_cat2

    # Category 3: Markdown fidelity and live preview (20%)
    s3a = suite_score(md["conformance_checks"])
    s3b = suite_score(md["live_preview_checks"])
    s3c = suite_score(md["ergonomics_checks"])
    cat3 = 0.40 * s3a + 0.30 * s3b + 0.30 * s3c

    # Category 4: Image support and lifecycle (15%)
    s4a = suite_score(im["format_ingest_checks"])
    s4b = suite_score(im["cache_lifecycle_checks"])
    ux_cat4 = float(ux_review["image_ux_visual_score"]) if ux_review else 0.0
    cat4 = 0.35 * s4a + 0.40 * s4b + 0.25 * ux_cat4

    # Category 5: Data safety and undo integrity (10%)
    s5a = suite_score(sf["durability_checks"])
    s5b = suite_score(sf["undo_checks"])
    s5c = suite_score(sf["backup_zip_checks"])
    cat5 = 0.35 * s5a + 0.35 * s5b + 0.30 * s5c

    # Category 6: Startup, search, and resource footprint (10%)
    s6a_init = interp_lower_better(
        ss["cold_init_1000_ms"]["median"],
        [(25.0, 10.0), (60.0, 9.0), (150.0, 6.0), (400.0, 0.0)],
    )
    s6a_ff = interp_lower_better(
        headless_data["cold_1000_first_frame_ms"]["median"],
        [(15.0, 10.0), (35.0, 9.0), (80.0, 6.0), (200.0, 0.0)],
    )
    s6a = 0.5 * s6a_init + 0.5 * s6a_ff

    s6b_db = interp_lower_better(
        ss["search_1000_p95_ms"]["median"],
        [(1.0, 10.0), (2.5, 9.0), (8.0, 6.0), (30.0, 0.0)],
    )
    s6b_ui = interp_lower_better(
        ss["search_pane_filter_1000_ms"]["median"],
        [(0.5, 10.0), (1.5, 9.0), (5.0, 6.0), (20.0, 0.0)],
    )
    s6b_rel = suite_score(ss["search_relevance_checks"])
    s6b = 0.40 * s6b_db + 0.30 * s6b_ui + 0.30 * s6b_rel

    s6c_anim = interp_lower_better(
        headless_data["img15_idle_anim_frames"]["median"],
        [(0.0, 10.0), (2.0, 8.0), (10.0, 2.0), (30.0, 0.0)],
    )
    s6c_rss = interp_lower_better(
        headless_data["img15_peak_rss_mb"]["median"],
        [(180.0, 10.0), (260.0, 9.0), (400.0, 6.0), (700.0, 0.0)],
    )
    s6c = 0.5 * s6c_anim + 0.5 * s6c_rss
    cat6 = 0.35 * s6a + 0.35 * s6b + 0.30 * s6c

    composite = (
        0.25 * cat1
        + 0.20 * cat2
        + 0.20 * cat3
        + 0.15 * cat4
        + 0.10 * cat5
        + 0.10 * cat6
    )

    return {
        "composite": round(composite, 3),
        "qualitative_included": ux_review is not None,
        "qualitative_weight_pct": 11.75,
        "categories": {
            "1_speed": round(cat1, 3),
            "2_usability": round(cat2, 3),
            "3_markdown": round(cat3, 3),
            "4_images": round(cat4, 3),
            "5_safety": round(cat5, 3),
            "6_startup_search_resources": round(cat6, 3),
        },
        "subscores": {
            "1a_keystroke_1500": round(s1a, 3),
            "1b_note_switch_1000": round(s1b, 3),
            "1c_ui_blocking_paste_drop_ocr": round(s1c, 3),
            "1d_headless_1500_frame_p95": round(s1d, 3),
            "2a_workflow_checks": round(s2a, 3),
            "2b_image_layout_stability": round(s2b, 3),
            "2c_blind_ux_visual": round(ux_cat2, 3),
            "3a_markdown_conformance": round(s3a, 3),
            "3b_live_preview_cursor": round(s3b, 3),
            "3c_editing_ergonomics": round(s3c, 3),
            "4a_image_formats_ocr": round(s4a, 3),
            "4b_cache_lru_scale_orphan_gc": round(s4b, 3),
            "4c_blind_image_ux_visual": round(ux_cat4, 3),
            "5a_durability": round(s5a, 3),
            "5b_undo_integrity": round(s5b, 3),
            "5c_backup_zip_integrity": round(s5c, 3),
            "6a_cold_launch_1000": round(s6a, 3),
            "6b_search_1000_relevance": round(s6b, 3),
            "6c_idle_wakeups_rss_15img": round(s6c, 3),
        },
    }


def main():
    parser = argparse.ArgumentParser(description="Frozen rustnotes hillclimb scoring runner")
    parser.add_argument("--tag", default="run", help="Capture folder tag under .hillclimb/runs/<tag>")
    parser.add_argument("--ux-review", type=Path, default=None, help="Path to blind reviewer ux_review.json")
    parser.add_argument("--skip-build", action="store_true", help="Skip cargo release build")
    parser.add_argument("--skip-snaps", action="store_true", help="Skip PNG/tree capture sweep (keep heavy benches)")
    args = parser.parse_args()

    run_dir = ROOT / ".hillclimb" / "runs" / args.tag
    captures_dir = run_dir / "captures"
    run_dir.mkdir(parents=True, exist_ok=True)

    ensure_fixtures()

    if not args.skip_build:
        print("[hillclimb] building release binaries with rune/tooling...", file=sys.stderr)
        run_cmd([
            "cargo", "build", "--release", "--features", "rune/tooling",
            "--bin", "rustnotes", "--example", "hillclimb_eval",
        ], capture=False)

    eval_json_path = run_dir / "eval.json"
    print("[hillclimb] running release hillclimb_eval (7 runs per latency bench)...", file=sys.stderr)
    run_cmd([
        str(EVAL_RELEASE),
        "--fixtures", str(FIXTURES_DIR),
        "--out", str(eval_json_path),
    ], capture=False)
    eval_data = json.loads(eval_json_path.read_text(encoding="utf-8"))

    print("[hillclimb] running release headless Rune benchmarks & scene captures...", file=sys.stderr)
    headless_data = bench_headless_heavy_and_captures(captures_dir, args.skip_snaps)
    (run_dir / "headless.json").write_text(json.dumps(headless_data, indent=2), encoding="utf-8")

    ux_review = None
    if args.ux_review and args.ux_review.exists():
        ux_review = json.loads(args.ux_review.read_text(encoding="utf-8"))

    scores = compute_scores(eval_data, headless_data, ux_review)
    summary = {
        "tag": args.tag,
        "scores": scores,
        "eval_total_errors": eval_data["total_errors"],
        "eval_total_work_items": eval_data["total_work_items"],
        "headless_smoke_errors": headless_data["scene_smoke_errors"],
        "eval": eval_data,
        "headless": headless_data,
    }
    summary_path = run_dir / "summary.json"
    summary_path.write_text(json.dumps(summary, indent=2), encoding="utf-8")

    sp = eval_data["speed"]
    ss = eval_data["startup_search"]
    print("\n================ RUSTNOTES HILLCLIMB REPORT ================")
    print(f"Tag: {args.tag} | Runs: {eval_data['bench_runs']} | Errors: eval={eval_data['total_errors']} smoke={headless_data['scene_smoke_errors']} | Work items: {eval_data['total_work_items']}")
    print(f"COMPOSITE: {scores['composite']:.3f} / 10.000 (qualitative_included={scores['qualitative_included']})")
    for k, v in scores["categories"].items():
        print(f"  {k:<28s}: {v:6.3f} / 10.000")
    print("--- Key Benchmarks (median [min..max] ms) ---")
    print(f"  Keystroke 1500-line p95     : {sp['keystroke_heavy_1500_p95_ms']['median']:.2f} [{sp['keystroke_heavy_1500_p95_ms']['min']:.2f}..{sp['keystroke_heavy_1500_p95_ms']['max']:.2f}] (easy 20-line: {sp['keystroke_easy_20_p95_ms']['median']:.2f})")
    print(f"  Note switch 1000-note p95   : {sp['note_switch_1000_p95_ms']['median']:.2f} [{sp['note_switch_1000_p95_ms']['min']:.2f}..{sp['note_switch_1000_p95_ms']['max']:.2f}] (easy 10-note: {sp['note_switch_10_p95_ms']['median']:.2f})")
    print(f"  UI block paste / drop / OCR : {sp['ui_paste_png_ms']['median']:.2f} / {sp['ui_file_drop_4_ms']['median']:.2f} / {sp['ui_ocr_trigger_ms']['median']:.2f} (ocr_ok={sp['ocr_completed_count']}/{BENCH_RUNS})")
    print(f"  Headless 1500-line frame p95: {headless_data['heavy_1500_frame_p95_ms']['median']:.2f} [{headless_data['heavy_1500_frame_p95_ms']['min']:.2f}..{headless_data['heavy_1500_frame_p95_ms']['max']:.2f}]")
    print(f"  Image layout shift max      : {eval_data['usability']['image_layout_shift_max_px']:.1f} px ({[round(x,1) for x in eval_data['usability']['image_layout_shifts_px']]})")
    print(f"  4K PNG encode               : {sp['png_4k_bytes'] / (1024*1024):.2f} MB in {sp['png_4k_encode_ms']:.1f} ms")
    print(f"  Cold init 1000 vs 10 notes  : {ss['cold_init_1000_ms']['median']:.2f} [{ss['cold_init_1000_ms']['min']:.2f}..{ss['cold_init_1000_ms']['max']:.2f}] vs {ss['cold_init_10_ms']['median']:.2f}")
    print(f"  Headless cold 1000 1st frame: {headless_data['cold_1000_first_frame_ms']['median']:.2f} [{headless_data['cold_1000_first_frame_ms']['min']:.2f}..{headless_data['cold_1000_first_frame_ms']['max']:.2f}] (10-note: {headless_data['cold_10_first_frame_ms']['median']:.2f})")
    print(f"  Search 1000 vs 10 p95       : {ss['search_1000_p95_ms']['median']:.2f} [{ss['search_1000_p95_ms']['min']:.2f}..{ss['search_1000_p95_ms']['max']:.2f}] vs {ss['search_10_p95_ms']['median']:.2f} | UI filter: {ss['search_pane_filter_1000_ms']['median']:.2f}")
    print(f"  15-image RSS / idle anims   : {headless_data['img15_peak_rss_mb']['median']:.1f} MB / {headless_data['img15_idle_anim_frames']['median']:.1f} frames")
    print("--- Conformance Suites (passed/total) ---")
    print(f"  2a Workflow/focus/errors    : {eval_data['usability']['workflow_checks']['passed']}/{eval_data['usability']['workflow_checks']['total']}")
    print(f"  3a Markdown conformance     : {eval_data['markdown']['conformance_checks']['passed']}/{eval_data['markdown']['conformance_checks']['total']}")
    print(f"  3b Cursor live preview      : {eval_data['markdown']['live_preview_checks']['passed']}/{eval_data['markdown']['live_preview_checks']['total']}")
    print(f"  3c Editing ergonomics       : {eval_data['markdown']['ergonomics_checks']['passed']}/{eval_data['markdown']['ergonomics_checks']['total']}")
    print(f"  4a Image formats & OCR      : {eval_data['images']['format_ingest_checks']['passed']}/{eval_data['images']['format_ingest_checks']['total']}")
    print(f"  4b Cache LRU/scale/orphanGC : {eval_data['images']['cache_lifecycle_checks']['passed']}/{eval_data['images']['cache_lifecycle_checks']['total']}")
    print(f"  5a Durability               : {eval_data['safety']['durability_checks']['passed']}/{eval_data['safety']['durability_checks']['total']}")
    print(f"  5b Undo integrity           : {eval_data['safety']['undo_checks']['passed']}/{eval_data['safety']['undo_checks']['total']}")
    print(f"  5c Backup & ZIP integrity   : {eval_data['safety']['backup_zip_checks']['passed']}/{eval_data['safety']['backup_zip_checks']['total']}")
    print(f"  6b Search relevance         : {ss['search_relevance_checks']['passed']}/{ss['search_relevance_checks']['total']}")
    print(f"Summary saved to: {summary_path}")
    print("============================================================\n")


if __name__ == "__main__":
    main()
