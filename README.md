<div align="center">

<img src="src-tauri/icons/128x128@2x.png" width="128" height="128" alt="Se Manager logo">

# Se Manager

**A project-first desktop workspace for terminals, AI coding agents, spatial layouts, and remote pairing.**

**English** · [简体中文](README.zh-CN.md) · [Documentation](docs/index.md) · [Plugin Guide](docs/plugin-development-guide.md) · [iOS Companion](ios/README.md) · [Contributing](CONTRIBUTING.md)

[![GitHub Stars](https://img.shields.io/github/stars/qinsehm1128/se-manager?style=social)](https://github.com/qinsehm1128/se-manager/stargazers)
[![GitHub Issues](https://img.shields.io/github/issues/qinsehm1128/se-manager)](https://github.com/qinsehm1128/se-manager/issues)
[![License](https://img.shields.io/github/license/qinsehm1128/se-manager)](LICENSE)
[![Latest Release](https://img.shields.io/github/v/release/qinsehm1128/se-manager?include_prereleases)](https://github.com/qinsehm1128/se-manager/releases)

[![Platform](https://img.shields.io/badge/Platform-macOS%20%7C%20Windows%20%7C%20Linux%20%7C%20iOS-blue)](https://github.com/qinsehm1128/se-manager/releases)
[![Tauri](https://img.shields.io/badge/Tauri-2.0-FFC131?logo=tauri&logoColor=white)](https://tauri.app)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![React](https://img.shields.io/badge/React-18-61DAFB?logo=react&logoColor=white)](https://react.dev)
[![TypeScript](https://img.shields.io/badge/TypeScript-7-3178C6?logo=typescript&logoColor=white)](https://www.typescriptlang.org)

_An independent open-source project maintained by [qinsehm1128](https://github.com/qinsehm1128) (formerly hosted under `qinsehm1128/termul-new`), derived from [gnoviawan/termul](https://github.com/gnoviawan/termul) under the MIT License._

</div>

## Overview

**Se Manager** treats every software project—rather than an isolated shell window—as the primary unit of development. Each project maintains its own live PTY sessions, ACP coding agent conversations, Git worktrees, editor buffers, Skills projections, and workspace layouts.

Built on **Tauri 2.0**, a **17-crate Rust workspace**, and a **React 18 + TypeScript** frontend, the exact same Rust service layer powers four synchronized surfaces:

1. **Desktop App** (macOS, Windows, and Linux)
2. **Desktop Shared-Live Remote Host** (attach a phone or browser to your live desktop session)
3. **Standalone `se-server`** (headless Linux binary embedding the full web client)
4. **Native iOS Companion (`SeRemote`)** (100% SwiftUI + SwiftTerm, zero WebView)

## Architectural Highlights

| Pillar | What Makes Se Manager Different |
| :--- | :--- |
| **Project-First & Spatial Canvas** | Switch between projects instantly without ever killing live PTYs. Toggle active workspaces on the fly between **resizable split panes** and an **infinite spatial canvas** organized by project containers. |
| **Multi-Core Process Isolation & Quit-Survival** | Backend workloads split across isolated core processes (`se-terminal-core`, `acp-core`, `se-plugin-host`, `se-mcp`). Standard app quit leaves active cores running for the next launch to adopt; **Strict Lazy `acp-core`** spawns agent processes only on explicit user action. |
| **Dual-Layer Terminal Engine (`xterm.js` + `ghostty-vt`)** | Combines WebGL-accelerated `xterm.js` in the renderer (and `SwiftTerm` on iOS) with a vendored **`ghostty-vt`** state machine (`se-ghostty-vt` / `se-ghostty-observer`) on the Rust host for headless screen snapshotting and agent-evidence running-state tracking. |
| **Vendor-Neutral ACP Agents & Host MCP** | Run Claude Code, Codex, Cursor, OpenCode, and other **ACP 1.3** agents side by side with plans, tool approvals, attachments, and host-injected MCP tools (`rmcp 3.4` + `se-mcp` stdio bridge). |
| **Host-Private Memory, Skills Hub & Schedules** | Search local agent conversation history via `memory_index` without polluting your project's Git tree; preview, project, and repair skills from GitHub, npm, or HTTPS; schedule recurring or delayed workspace tasks directly from chat. |
| **Capability-Gated Native Plugin Platform** | Out-of-process `se-plugin-host`, `.seplugin` bundles, `window.se` SDK, transparent always-on-top floating windows, built-in `qin-board-plugin`, and a 403-operation capability gateway (`OPEN`, `OPEN-REDACTED`, `SECRET-EXCLUDED`, `INTERNAL`). |
| **Reverse-Tunnel Pairing, QUIC & Native iOS** | Pair over LAN, Cloudflare, FRP, or SSH reverse tunnels via fragment-token HTTP QR codes (`#access_token=…` never leaks to proxy access logs), backed by QUIC transport (`se-transport` / `se-relay`), H.264 screen streaming, and native SwiftUI `SeRemote`. |

## Core Capabilities

### Workspace, Spatial Canvas & Terminal Runtime

| Feature | Description |
| :--- | :--- |
| **Project Workspaces & Snapshots** | Dedicated project roots with isolated terminal sessions, environment variables, snapshots, and per-project settings. Live PTYs survive project switches. |
| **Split Panes ↔ Infinite Spatial Canvas** | Arrange terminals, editors, agent chats, and browsers in resizable split panes, or switch live terminal tabs into a spatial canvas of project containers. |
| **Quick Terminal & Multi-Shell Support** | Dedicated `se-quick-terminal` sessions alongside auto-detected shells (`zsh`, `bash`, `fish`, PowerShell, CMD, Git Bash, WSL) selectable per tab. |
| **Host-Side `ghostty-vt` Screen Observer** | Rust host tracks terminal screen state via `se-ghostty-observer` and `se-screen-protocol`, reporting accurate running vs. idle state from real process/agent evidence. |

### AI Agents, Memory, Skills & Automation

| Feature | Description |
| :--- | :--- |
| **ACP 1.3 Agent Conversations** | Native chat panels next to your terminal for Claude, Codex, Cursor, OpenCode, and custom ACP servers, supporting execution plans, permission gates, file attachments, and host-backed session resume. |
| **Strict Lazy `acp-core`** | Eliminates background CPU/RAM waste by deferring `acp-core` and agent subprocess startup until the user initiates an action. |
| **Host MCP Gateway & `se-mcp`** | Built-in `rmcp 3.4` server/client probing plus the lean `se-mcp` stdio bridge binary bundled beside the desktop app. |
| **Host-Private Memory Index** | Indexes and retrieves local agent transcripts privately on the host machine without writing corpus files into target repositories. |
| **Skills Hub** | Discover, preview (background jobs for GitHub / npm / HTTPS sources), project, and repair agent skills into **Global** scope or any registered project path. |
| **Scheduled Tasks** | Create cron-based recurring or delayed workspace automation tasks straight from an agent conversation. |

### Native Plugin Platform & `qin-board`

| Feature | Description |
| :--- | :--- |
| **Out-of-Process Plugin Host** | Native plugins execute inside `se-plugin-host` (Plugin Core) rather than the GUI thread, communicating over `se-plugin-abi` and `se-plugin-protocol`. |
| **Zero-Trust Capability Gateway** | Every host command, web route, and store capability is registered under `se.<domain>.<verb>` and enforced on the host by scope (`project`, `session`, `terminal`, `sshConnection`, `pluginSelf`, `global`), confirmation policy (`none`, `grant`, `per-call`), and automatic secret redaction (`OPEN-REDACTED`). |
| **Floating Windows & `qin-board`** | Supports transparent always-on-top plugin windows with custom hit-testing and ships with `qin-board-plugin` for multi-level unit topology and visual task orchestration. |

### Code, Markdown, Git & Annotated Browser

| Feature | Description |
| :--- | :--- |
| **Code & Rich Markdown Editors** | CodeMirror 6 syntax-highlighted editor with dirty-state buffers, paired with a BlockNote rich Markdown editor featuring live Mermaid rendering and outline navigation. |
| **Git Panel, Diffs & Worktrees** | Stage/unstage files or lines, inspect inline/side-by-side diffs, browse the commit history graph, commit/amend/push, and manage Git worktrees as first-class sub-workspaces. |
| **File Explorer & Bundled `ripgrep`** | Live FSEvents/notify-9 file watching, tree manipulation, and streaming full-text search powered by a bundled `rg` sidecar. |
| **Embedded Browser & Annotations** | Multi-webview browser tabs inside your workspace with visual element capture, severity/intent labeling, and structured annotation export for AI review. |

### Remote Pairing, `se-server`, SSH & iOS Companion

| Feature | Description |
| :--- | :--- |
| **Shared-Live Host & `se-server`** | Expose your desktop workspace or deploy the standalone Linux `se-server` binary (with embedded `dist-web` bundle and minisign-verified opt-in self-update). |
| **Fragment-Token Reverse-Tunnel QR** | Generate pairing QR codes over LAN, Cloudflare Quick Tunnels, FRP, or SSH reverse tunnels (`0.0.0.0` bind); bearer tokens live in the URL `#access_token` fragment. |
| **SSH & Credential Isolation** | Import `~/.ssh/config` hosts, verify host keys via OpenSSH `known_hosts`, forward local TCP ports, and store credentials in user-only protected host storage (`credentials.rs`). |
| **Se Remote (`ios/SeRemote`)** | Pure SwiftUI + `SwiftTerm` iOS app (no WebView) supporting live ACP chat, deterministic phone-fitted PTY resize, `liveTerminalCount` project grouping, and read-only file browsing. |
| **Bilingual UI (`en` / `zh-CN`)** | Complete English and Simplified Chinese localization across Desktop, Web, and iOS. |

## Screenshots

| Workspace Home | ACP Agent Chat |
| :---: | :---: |
| ![Home](img/01-home.jpg) | ![Agent Chat](img/02-agent-chat.jpg) |

| Rich Markdown & Mermaid | Agent Tools & Approvals |
| :---: | :---: |
| ![Markdown Editor](img/03-markdown-editor.jpg) | ![Agent Tools](img/04-agent-tools.jpg) |

| Built-in Code Editor | Git Staging &History Graph |
| :---: | :---: |
| ![Code Editor](img/05-code-editor.jpg) | ![Git History](img/07-git-history.jpg) |

## Installation

Official release builds target **macOS (Apple Silicon & Intel)**, **Windows (x64)**, and **Linux (`x86_64` desktop packages + standalone `se-server`)**. All release artifacts and `latest.json` manifests are signed with minisign (`B7E0282B828EF719`), and macOS bundles are Developer ID signed and notarized.

### macOS & Linux (Installer Script)

```bash
curl -fsSL https://raw.githubusercontent.com/qinsehm1128/se-manager/main/scripts/install.sh | bash
```

> On macOS, using the `curl` installer is recommended over manual browser `.dmg` downloads to avoid Gatekeeper quarantine friction.

### Windows

Download and run the latest `.msi` or `.exe` NSIS installer from [GitHub Releases](https://github.com/qinsehm1128/se-manager/releases).

### Standalone Headless Server (`se-server` on Linux x64)

Download the `se-server` asset from [GitHub Releases](https://github.com/qinsehm1128/se-manager/releases), mark it executable, and run it on any headless Linux host—the matching web UI is embedded directly inside the binary via `rust-embed`.

## Building from Source

### Prerequisites

| Dependency | Version | Purpose |
| :--- | :--- | :--- |
| [Bun](https://bun.sh) | `1.3+` | JavaScript package manager, script runner, and test harness |
| [Rust](https://www.rust-lang.org/tools/install) | `1.89+` | Required for Tauri 2, ACP 1.3 (Rust 2024 edition), and workspace crates |

<details>
<summary>Platform-Specific System Dependencies (Windows / macOS / Linux)</summary>

**macOS**

```bash
xcode-select --install
```

**Windows**

- Microsoft Visual C++ Build Tools (Visual Studio 2022)
- [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) (pre-installed on Windows 10/11)

**Linux (Debian / Ubuntu)**

```bash
sudo apt update
sudo apt install libwebkit2gtk-4.1-dev \
    build-essential curl wget file \
    libxdo-dev libssl-dev \
    libayatana-appindicator3-dev \
    librsvg2-dev patchelf
```

**Linux (Fedora)**

```bash
sudo dnf install webkit2gtk4.1-devel \
    gcc gcc-c++ libopenssl-devel \
    appindicator-devel librsvg2-devel \
    patchelf
```

</details>

### Quick Start

```bash
git clone https://github.com/qinsehm1128/se-manager.git
cd se-manager

# Install frontend & tooling dependencies
bun install

# Launch desktop app in development mode with hot reload
bun run dev
```

### Production & Target Builds

```bash
# Build desktop app for current OS (bundles web + plugins-lite + Tauri app)
bun run build

# Cross-target desktop builds
bun run build:tauri:mac-arm    # macOS (Apple Silicon)
bun run build:tauri:mac-x64    # macOS (Intel)
bun run build:tauri:win        # Windows (x64)
bun run build:tauri:linux      # Linux (x64)

# Build standalone headless se-server (from src-tauri/)
bun run build:web
cargo build --manifest-path src-tauri/Cargo.toml --release --bin se-server --features standalone-server
```

## Architecture & Repository Layout

### Tech Stack

| Layer | Technology |
| :--- | :--- |
| **Desktop & Native Runtime** | Tauri 2.0 + Rust 1.89 (`tokio`, `axum`, `quinn` QUIC, `notify` 9, `rusqlite`) |
| **Frontend & Styling** | React 18.3, TypeScript 7, Vite 8, Tailwind CSS 4, Radix UI / shadcn/ui, Framer Motion |
| **State & i18n** | Zustand 5, TanStack Query 5, `i18next` (`en` + `zh-CN`) |
| **Terminal Stack** | `portable-pty` (`se-pty`), `xterm.js` 6.1 (WebGL + DOM fallback), vendored `ghostty-vt`, iOS `SwiftTerm` |
| **Agent & MCP Protocols** | `agent-client-protocol` 1.3 (ACP), `rmcp` 3.4 (Rust MCP SDK), `se-mcp-bridge` |
| **Editors & Visualizations** | CodeMirror 6, BlockNote 0.46, Mermaid 11, Streamdown |
| **Quality & Tooling** | Biome 2.4, Vitest 4, Bats, `cargo clippy` workspace lints |

### Workspace Directory Map

| Path | Responsibility |
| :--- | :--- |
| `src/renderer/` | Shared React UI for Desktop (`TauriApp.tsx`) and Web (`App.tsx`), Zustand stores, locales, and runtime transport facades (`src/renderer/lib/`) |
| `src/shared/` | Runtime-neutral TypeScript contracts and canonical/legacy brand seam (`brand.ts`) |
| `src-tauri/src/` | Main Rust host binary (`se-manager`), standalone `se-server` (`server_main.rs`), `se-mcp`, `se-terminal-core`, ACP, memory index, skills, scheduled tasks, SSH, and capability gateway |
| `src-tauri/crates/` | **17 modular Rust crates**: `se-foundation`, `se-ipc`, `se-transport`, `se-relay`, `se-pty`, `se-terminal-core`, `se-quick-terminal`, `se-ghostty-vt`, `se-ghostty-observer`, `se-screen-protocol`, `se-agent-session`, `se-mcp-bridge`, `se-plugin-abi`, `se-plugin-protocol`, `se-plugin-host`, `se-plugin-example`, `qin-board-plugin` |
| `src-tauri/vendor/ghostty-vt/` | Vendored Zig VT core backing host-side screen state observation |
| `ios/SeRemote/` | Native SwiftUI + SwiftTerm iOS companion application (`com.se-manager.remote`) |
| `ios/landing/` | Standalone Vite + React SSG marketing site deployed to Cloudflare Pages |
| `docs/` | Architecture reference, API contracts, keyboard shortcuts, and plugin development handbook |

## Development & Verification Gates

Before opening a pull request against `main`, read [`AGENTS.md`](AGENTS.md) and ensure all local quality gates pass:

```bash
bun run ci                                                            # Biome strict lint, format & import checks
bun run typecheck                                                     # Node, Web, and Test TypeScript checks
bun run test                                                          # Vitest unit & cross-surface parity suites
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
python3 .agents/skills/plugin-capability-sync/scripts/check_catalog.py # Must report unclassified: 0
bash scripts/check-brand-residue.sh                                   # Legacy brand & env-var parity gate
```

### SSH & Credential Security Notes

- Credentials and SSH secrets are stored in user-only host-protected storage (`src-tauri/src/credentials.rs`), never written in plaintext to `ssh-profiles.json` or leaked through plugin capability responses.
- Interactive SSH sessions verify host fingerprints against OpenSSH `known_hosts` (`StrictHostKeyChecking=accept-new`).
- `ssh2` vendors OpenSSL exclusively on macOS targets for self-contained `.app` portability while preserving system linkage on Windows and Linux.

## Star History

[![Star History Chart](https://api.star-history.com/chart?repos=qinsehm1128/se-manager&type=date&legend=top-left)](https://www.star-history.com/?type=date&repos=qinsehm1128%2Fse-manager)

## Contributing

Contributions, bug reports, and plugin ideas are welcome! Please review [`CONTRIBUTING.md`](CONTRIBUTING.md) and [`AGENTS.md`](AGENTS.md) before submitting a pull request.

## License & Provenance

Licensed under the [MIT License](LICENSE).

### Independent Project & Attribution

**Se Manager** (`qinsehm1128/se-manager`, formerly `qinsehm1128/termul-new`) is developed and released independently. It is not a GitHub fork, does not track an upstream remote, and uses its own minisign update-signing keypair (`B7E0282B828EF719`). Please open issues and pull requests in this repository rather than upstream.

The codebase originally derived from [gnoviawan/termul](https://github.com/gnoviawan/termul) under the MIT License, retaining the original copyright notices verbatim in [`LICENSE`](LICENSE):

```text
Copyright (c) 2025 gnoviawan
Copyright (c) 2026 mannnrachman (Tauri porting contributions)
Copyright (c) 2026 qinsehm1128
```

## Acknowledgments

- [gnoviawan](https://github.com/gnoviawan) — creator of the original [Termul](https://github.com/gnoviawan/termul) project
- [mannnrachman](https://github.com/mannnrachman) — foundational Tauri 2 migration
- [Ghostty (`libghostty-vt`)](https://ghostty.org/) — VT state machine powering `se-ghostty-observer`
- [xterm.js](https://xtermjs.org/) & [SwiftTerm](https://github.com/migueldeicaza/SwiftTerm) — desktop/web and iOS terminal rendering
- [Agent Client Protocol (ACP)](https://agentclientprotocol.com/) & [rmcp](https://crates.io/crates/rmcp) — agent and MCP interoperability
- [Tauri](https://tauri.app/), [shadcn/ui](https://ui.shadcn.com/), [CodeMirror](https://codemirror.net/), and [BlockNote](https://www.blocknotejs.org/)

<div align="center">

<img src="src-tauri/icons/32x32.png" width="32" height="32" alt="Se Manager icon">

**Se Manager** · Maintained by [qinsehm1128](https://github.com/qinsehm1128)

</div>
