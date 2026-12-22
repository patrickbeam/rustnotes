# Contributing to rustnotes

Thank you for your interest in contributing to **rustnotes**!

## Development Setup

### Prerequisites

- **Rust** (stable toolchain via [rustup](https://rustup.rs/))
- **Linux** GUI and graphics development libraries (Debian/Ubuntu example):
  ```bash
  sudo apt-get install -y pkg-config libx11-dev libxcb1-dev libxcb-render0-dev \
    libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libxkbcommon-x11-0 \
    libwayland-dev libgl1-mesa-dev libegl1-mesa-dev mesa-vulkan-drivers
  ```
- **macOS**: Xcode Command Line Tools (`xcode-select --install`)
- **Optional**: `tesseract` on `PATH` for local image OCR features

### Building and Running

Run against an isolated temporary data directory with sample notes:

```bash
cargo run -- --demo --data-dir /tmp/rustnotes-demo
```

Run a release build:

```bash
cargo run --release
```

### Testing

Run the full test suite before opening a pull request:

```bash
cargo test --all-targets --locked
```

Please keep new compiler warnings at zero (`cargo check --all-targets`).

## Pull Requests

1. Fork the repository and create a branch from `main`.
2. Keep changes focused and add unit or integration tests for new behavior or bug fixes.
3. Verify `cargo test --all-targets --locked` passes locally.
4. Open a pull request describing the motivation, changes, and how you tested them.

## Reporting Bugs & Requesting Features

- Use the [GitHub Issue Tracker](https://github.com/patrickbeam/rustnotes/issues) for bug reports and feature requests.
- For security vulnerabilities, please follow [SECURITY.md](SECURITY.md) instead of opening a public issue.

## License

By contributing to `rustnotes`, you agree that your contributions will be licensed under the [MIT License](LICENSE).
