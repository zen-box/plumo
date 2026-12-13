<div align="center">

# Plumo

**Lightweight, native, local-first Markdown notes with optional E2EE sync — built with Rust + GPUI (zero WebView).**

**English** | [简体中文](README.zh-CN.md)

[![Release](https://img.shields.io/github/v/release/zen-box/plumo?style=flat-square)](https://github.com/zen-box/plumo/releases)
[![License](https://img.shields.io/github/license/zen-box/plumo?style=flat-square)](LICENSE)

</div>

---

## Screenshots

<p align="center">
  <img src="docs/images/preview-main.png" alt="Plumo Main Editor & Preview" width="88%" />
</p>

<p align="center">
  <img src="docs/images/preview-themes.jpg" alt="Declarative JSON Themes" width="44%" />
  &nbsp;
  <img src="docs/images/preview-sync.jpg" alt="E2EE Sync & Device Pairing" width="44%" />
</p>

---

## Download & Install

Grab the installer for your platform from [GitHub Releases](https://github.com/zen-box/plumo/releases):

| Platform | Architecture | Package Format |
| --- | --- | --- |
| **Windows** | `x86_64` | `.exe` Installer (NSIS) & portable `.zip` |
| **macOS** | Apple Silicon (`arm64`) & Intel (`x86_64`) | `.dmg` Disk Image (`Plumo.app`) |
| **Linux** | `amd64` (`x86_64`) | `.deb` Package (Debian/Ubuntu) & `.tar.gz` |

> Inside the app, **Settings → About → Check for Updates** checks GitHub Releases on demand and links directly to the latest official release.

---

## Key Features

- **Native & Ultra-Light**: Pure Rust + GPUI native rendering with zero Electron/WebView overhead. Your notes stay as ordinary `.md` files in any folder you choose.
- **4 Editing & Reading Modes**: Block-level Live Preview, Source, Split (synchronized scroll), and Preview — with GFM tables, task lists, callouts, `==highlight==`, LaTeX math (matrices/fractions), Mermaid diagrams, animated GIFs, audio player, and native in-page video playback.
- **Rich Local Safety**: Version history, drafts, recently deleted recovery, standalone encrypted backups, and 3 local storage modes (plaintext `.md`, auto-encrypted on disk, or password-locked on launch).
- **Optional Zero-Knowledge E2EE Sync**: Sync via **S3 / Cloudflare R2**, **WebDAV**, **GitHub Private Repo**, or **Local Folder** (OneDrive / iCloud / Syncthing). Supports 52-char Recovery Key + Passphrase dual backup, 6-digit / QR device pairing, device revocation with key rotation, and cloud garbage collection — or opt into plaintext sync with clear risk notice.
- **Declarative JSON Themes & Cross-Platform Plugins**: Customize or install themes and SHA-256 verified declarative plugins without CSS/DOM hacks. [Official Themes](https://github.com/zen-box/plumo_themes) · [Official Plugins](https://github.com/zen-box/plumo_plugins) · [Extension Spec](docs/P4扩展仓库规范.md)
- **Speech & BYOK AI Assistant**: Local/online text-to-speech & audio transcription, local Ollama summarization, and a Bring-Your-Own-Key OpenAI-compatible writing assistant with custom prompts. [Speech & AI Guide](docs/P4语音.md)

---

## Build from Source

The Rust toolchain version is pinned in [`rust-toolchain.toml`](rust-toolchain.toml):

```bash
cargo run --locked --release -p plumo-desktop --bin plumo -- examples
cargo test --locked --workspace
```

Replace `examples` with the path to your own notes folder.

---

## Repository Layout

| Path | Description |
| --- | --- |
| `crates/plumo-core` | Platform-independent core: vault, Markdown helpers, E2EE crypto, sync, themes, plugins, AI client |
| `crates/plumo-desktop` | GPUI desktop application (Windows / macOS / Linux) |
| `crates/plumo-ffi` | C-ABI + JSON FFI bridge for mobile clients |
| `mobile/` | iOS (SwiftUI) and Android (Kotlin/Flutter) starter bindings & build guide |
| `examples/` | Public sample notes |
| `repositories/` | Official theme & plugin catalog templates |

More documentation: [Architecture & Extension Spec](docs/架构与扩展规范.md) · [Desktop Handoff & Changelog](docs/P4体验与交接.md)
