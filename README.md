# rustnotes

[![Build Release Binaries](https://github.com/patrickbeam/rustnotes/actions/workflows/build.yml/badge.svg)](https://github.com/patrickbeam/rustnotes/actions/workflows/build.yml)
[![GitHub Release](https://img.shields.io/github/v/release/patrickbeam/rustnotes)](https://github.com/patrickbeam/rustnotes/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

A native Rust desktop scratchpad inspired by AntiNote v2.0, built with the [Rune](https://github.com/anomalyco/rune) GPU UI framework, bundled SQLite (`rusqlite`), and an embedded JavaScript runtime (`boa_engine`).

## Installation

### Prebuilt Binaries

Download the latest release from [GitHub Releases](https://github.com/patrickbeam/rustnotes/releases):

- **macOS (Apple Silicon):** Download `RustNotes-macos-arm64.dmg`, open it, and drag **RustNotes.app** into **Applications**. Official release builds are signed and notarized with Apple Developer ID.
- **Linux (`x86_64`):** Download `rustnotes-linux-x86_64.tar.gz`, extract it, and place the `rustnotes` binary on your `PATH`.

Release archives include `SHA256SUMS.txt` for integrity verification.

### Build from Source

Prerequisites:

- **Rust** stable toolchain ([rustup.rs](https://rustup.rs/))
- **macOS:** Xcode Command Line Tools (`xcode-select --install`)
- **Linux (Debian/Ubuntu):**
  ```bash
  sudo apt-get install -y pkg-config libx11-dev libxcb1-dev libxcb-render0-dev \
    libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libxkbcommon-x11-0 \
    libwayland-dev libgl1-mesa-dev libegl1-mesa-dev mesa-vulkan-drivers
  ```
- **Optional:** `tesseract` on `PATH` for offline image OCR.

```bash
cargo run --release
```

## Running

Start with sample notes (math, list, sum, code, and markdown) in a temporary directory:

```bash
cargo run --release -- --demo --data-dir /tmp/rustnotes-demo
```

Command-line flags:

- `--data-dir <path>` stores `notes.db`, `backups/`, `themes/`, `extensions/`, and `ipc.sock` in a custom directory.
- `--url <antinote://...>` dispatches a URL scheme command to a running instance over Unix socket IPC, or runs it directly against SQLite when the GUI is closed.
- `--demo` seeds five showcase notes when opening a fresh database.
- `--reset-settings` backs up `notes.db` and resets settings to defaults.
- `--debug` prints diagnostic logs to stderr.
- `--exit-after-ms <ms>` closes the window automatically after a timeout for smoke checks.
- `-V, --version` prints the installed version (`rustnotes <version>`).
- `--check-update` checks GitHub Releases for a newer stable release.
- `--update` downloads, verifies (`SHA256SUMS.txt`), and atomically installs the latest release for the current binary or macOS `.app` bundle.
- `--sync` runs a one-shot cloud sync against the configured Cloudflare Worker (or `RUSTNOTES_SYNC_URL` / `RUSTNOTES_SYNC_TOKEN`).

## Features

- **Ephemeral stack and nine slotted notes.** Swipe horizontally or press `Cmd+[` and `Cmd+]` (`Ctrl+[` and `Ctrl+]` on Linux/Windows) to step through ephemeral notes. Stepping past either end when the current note has text creates a fresh note. Leaving an empty ephemeral note deletes it. Press `Cmd+T` to switch to the nine permanent slotted notes (Mercury through Pluto, defaulted to Greek gods) or `Cmd+Shift+T` for split screen.
- **Keywords on line 0.** Type `list`, `math`, `sum`, `avg`, `count`, or `code` (with optional `: Title` or `code: rs`), or press `/` on an empty first line to pick one by number. Aliases are customizable in Settings.
- **Inline math and conversions.** Supports arithmetic precedence, powers, colloquial percentages (`100 + 15% =`, `50% of 200 =`), factorials, roots, logs, US and European decimals, reactive multi-word variables with autocomplete, `ans`, subtotal-safe `total =`, 66 built-in fiat and crypto currencies with custom rates, and distance, area, volume, mass, and temperature conversions. Click any right-margin answer to copy it.
- **Sum, average, and count.** `sum` evaluates trailing `=` lines first and totals all non-comment numbers. `avg` averages numbers across the note. `count` reports items, lines, words, characters, Flesch Reading Ease, and Grade Level.
- **Checklists, bullets, and numbers.** Works with the `list` keyword (including `/x` check trigger and Stay/MoveToBottom/Delete checked actions) and inline in any note (`[] `, `[x] `, `- `, `* `, `+ `, `1. `), rendering `- `, `* `, and `+ ` bullets as round dots (`•`) with hanging indents, with `Tab`/`Shift+Tab` nesting (`1.` to `a.` to `i.`) and automatic renumbering.
- **Simple Markdown and formatting shortcuts.** `#` through `######` headings, `>` blockquotes, `---` horizontal rules, `[label](url)` links, `**bold**`, `*italic*`, `~~strikethrough~~`, `__underline__`, `` `code` ``, `//` comments, fenced code blocks with multiline syntax highlighting, and cursor-aware live preview that conceals markdown syntax away from the caret. Move lines, selections, or fenced code blocks as a unit with `Alt+Up` and `Alt+Down`.
- **Links and smart clipboard.** Detects URLs outside code blocks, renders clickable link highlights, strips formatting and list markers on `Cmd/Ctrl+V` (`Cmd/Ctrl+Shift+V` pastes raw), and omits keywords on `Cmd/Ctrl+C` while preserving titles.
- **Search, Find and Replace, and The Void.** `Cmd/Ctrl+F` opens search with list and card-grid views, drag-to-reorder, multi-select, and Ephemeral/Slotted filtering. `Cmd/Ctrl+Shift+F` opens Find and Replace (`Contains`, `Word`, `Starts`, `Ends`, `Regex`, and `Aa` case sensitivity). Deleting sends notes to The Void for recovery.
- **Timers and AutoPaste.** Type `timer`, `timer 3.5`, `timer 3:30`, `timer 9AM`, `timer 5: Errands: bank`, `timer 5 1`, or `timer pomo` on any line and press Enter. Type `paste` or `paste(, )` and press Enter to collect clipboard text automatically.
- **Extensions (`::`).** Ships 37 built-in commands (`::today`, `::business_day`, `::uuid`, `::roll(2d6)`, `::sort_lines_az`, `::dedupe`, `::json_format`, `::csv_to_json`, case conversions, base64, URL encoding) and loads AntiNote-compatible JavaScript extensions (`extension.json` + `index.js`) in a sandboxed `boa_engine` runtime enforcing `dataScope` and `endpoints`.
- **Themes, fonts, paper types, and translucency.** Loads AntiNote JSON themes (`themes/*.json`), ships 10 built-in light and dark themes (including Paper Cream and Gruvbox), includes an inline Theme Maker, supports separate Light, Dark, and Slotted themes, draws Blank, Lines, Dots, Small Grid, and Large Grid stationery backgrounds, and supports translucent window mode. Ships with bundled **Meslo LG M** plus an Appearance font picker with search/category filters (`All`, `Monospace`, `Proportional`, `Custom`) and custom `.ttf`/`.otf`/`.ttc`/`.otc` font import.
- **Inline images and screenshots.** Paste screenshots directly from the clipboard (`Cmd/Ctrl+V`), drag and drop `.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.bmp`, or `.svg` files onto a note, or pick files with `Cmd/Ctrl+Shift+I` (or the bottom bar image button). Images are stored locally in `images/` as Markdown (`![alt](images/...)`), render inline inside the editor, and support click-to-zoom lightbox preview, copy back to clipboard, one-click offline OCR with `tesseract`, and bundling into ZIP exports.
- **Local OCR and export.** Extract plain text offline from clipboard or embedded images with `tesseract`. Export notes to `.txt`, `.md`, `.pdf`, `.zip` (all notes plus attached images), Obsidian, Bear, or custom URL schemes (`{CONTENT}`, `{TITLE}`, `{DATE}`).
- **In-app and CLI updates.** Check for and install signed GitHub Releases from Settings > General, the macOS app menu (`Check for Updates…`), or the CLI (`--check-update`, `--update`). Archives are verified against `SHA256SUMS.txt`, checked for path traversal before extraction, and swapped atomically before relaunch.
- **Cross-platform cloud sync (macOS & Linux).** Optional self-hosted sync backed by a Cloudflare Worker + D1 + R2 ([`sync-server/README.md`](sync-server/README.md)). Syncs ephemeral notes, all 9 slotted notes, The Void, and inline images with automatic conflict copies (zero data loss) and stays off by default under Settings > Privacy.
- **Privacy gates and backups.** All network features (including cloud sync and automatic update checks on launch) default to off and live in Settings > Privacy with a one-click Turn Everything Off switch. SQLite backups use the WAL-safe online backup API with configurable retention and one-click restore.

## Keyboard Shortcuts

Use `Cmd` on macOS and `Ctrl` on Linux/Windows.

| Shortcut | Action |
| --- | --- |
| `Cmd/Ctrl+[` / `Cmd/Ctrl+]` | Previous / next note (starts a new note at either end when current note has text) |
| `Cmd/Ctrl+1` / `Cmd/Ctrl+Shift+1` | Jump to front / promote note to front |
| `Cmd/Ctrl+D` | Send note to The Void |
| `Cmd/Ctrl+T` / `Cmd/Ctrl+Shift+T` | Swap Ephemeral and Slotted / toggle split screen |
| `Cmd/Ctrl+1`..`Cmd/Ctrl+9` | Jump to slotted note (when slot shortcuts enabled) |
| `Cmd/Ctrl+F` / `Cmd/Ctrl+Shift+F` | Search notes / Find and Replace |
| `Cmd/Ctrl+B` / `Cmd/Ctrl+I` / `Cmd/Ctrl+U` / `Cmd/Ctrl+Shift+X` | Bold / Italic / Underline / Strikethrough |
| `Cmd/Ctrl+E` / `Cmd/Ctrl+K` | Inline code / Insert markdown link |
| `Cmd/Ctrl+Shift+H` / `Cmd/Ctrl+/` | Cycle heading / toggle comment |
| `Alt+Up` / `Alt+Down` | Move line or code block up / down |
| `Cmd/Ctrl+Shift+K` / `Cmd/Ctrl+Shift+M` | Toggle checkbox / cycle list marker |
| `Cmd/Ctrl+C` / `Cmd/Ctrl+X` / `Cmd/Ctrl+V` / `Cmd/Ctrl+Shift+V` | Smart copy / cut line / stripped paste (or paste screenshot) / raw paste |
| `Cmd/Ctrl+Shift+I` | Insert image from file |
| `Cmd/Ctrl+P` | Pin or unpin window on top |
| `Cmd/Ctrl++` / `Cmd/Ctrl+-` | Increase / decrease text size |
| `Cmd/Ctrl+S` / `Cmd/Ctrl+,` / `Cmd/Ctrl+W` | Quick export / Settings / Close window |

## macOS Packaging & DMG

Build, sign, and package `dist/RustNotes.app` alongside a drag-to-Applications `.dmg` (`dist/RustNotes-<version>-<arch>.dmg`):

```bash
./scripts/package-macos.sh --dmg
```

Common options:

- `./scripts/package-macos.sh --dmg --skip-build` reuses an existing `target/release/rustnotes` binary.
- `./scripts/package-macos.sh --dmg --ad-hoc` signs `.app` ad-hoc and skips `.dmg` signing when no Apple certificate is installed.
- `./scripts/package-macos.sh --dmg --identity "Developer ID Application: ..." --notarize <profile>` signs, notarizes, and staples both `.app` and `.dmg` for Gatekeeper distribution.
- `./scripts/create-dmg.sh --app dist/RustNotes.app --output dist/RustNotes.dmg` builds a `.dmg` directly from an already-packaged `.app` bundle.

## Hyprland Global Hotkey

Add this line to `~/.config/hypr/bindings.conf` (or your Hyprland config) to toggle the window with `Alt+A`:

```ini
bind = ALT, A, exec, /path/to/rustnotes --url antinote://x-callback-url/hotkey
```

## Platform Notes and Limitations

- **Cloud sync.** Cross-platform sync between macOS and Linux is supported via a self-hosted Cloudflare Worker + D1 + R2 backend (free tier) — see [`sync-server/README.md`](sync-server/README.md) for 5-minute setup instructions. iCloud sync is not implemented, and notes stay 100% local in SQLite (`notes.db`) unless Cloud Sync is enabled in Settings > Sync.
- **Menu bar, tray, and launch at login.** Native macOS menu-bar dropdown, tray icon, and login-item modes are not implemented.
- **Offline OCR.** Screenshot-to-text shells out to local `tesseract` instead of Apple Vision. Install `tesseract` on Linux/macOS to use image OCR.
- **Wayland window management.** Global hotkeys, always-on-top pinning, hide/show toggling, and window translucency depend on compositor support (for example, Hyprland `bind` and `windowrulev2` rules).
- **Desktop URL scheme handler.** Registering a `.desktop` handler for `x-scheme-handler/antinote` is left to the user so external apps can route `antinote://` URLs to `rustnotes --url %u`.

## Contributing

Contributions are welcome! See [CONTRIBUTING.md](CONTRIBUTING.md) for development setup, test commands, and pull request guidelines. Please review our [Code of Conduct](CODE_OF_CONDUCT.md) and [Security Policy](SECURITY.md) before participating.

## License

`rustnotes` is licensed under the [MIT License](LICENSE).

### Third-Party Assets

- **Meslo LG M** (`assets/fonts/MesloLGM-*.ttf`) is licensed under the Apache License, Version 2.0. See [`assets/fonts/LICENSE-Meslo.txt`](assets/fonts/LICENSE-Meslo.txt).

