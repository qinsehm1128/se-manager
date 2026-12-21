# Se Manager - Project Overview

**Last Updated:** 2026-12-20
**Version Baseline:** `v0.19.18`
**Architecture:** Multi-core Tauri 2.0 desktop & headless server runtime (Rust 1.89) + React 18 / TypeScript 7 frontend + Native SwiftUI iOS companion

## Executive Summary

**Se Manager** (GitHub: `qinsehm1128/se-manager`) is a project-first development workspace built on **Tauri 2.0**, a **17-crate Rust workspace**, and a **React 18 + TypeScript** frontend. The same shared Rust service layer drives the desktop app, desktop shared-live remote hosting, the standalone headless `se-server` binary, and the responsive browser client, paired with a zero-WebView SwiftUI iOS app (`SeRemote`).

Each software project acts as an isolated container for live PTY terminals (which survive project switches and plain app quits), **ACP 1.3** coding agent conversations (spawned on demand via strict lazy `acp-core`), Git worktrees, editors, Skills Hub projections, host-private memory indexing, and layouts that toggle seamlessly between **split panes** and an **infinite spatial canvas**.

## Current Technology Stack (`v0.19.18`)

| Category | Technology | Version | Role in Se Manager |
| :--- | :--- | :--- | :--- |
| **Desktop Shell** | Tauri | `2.0` (`@tauri-apps/api 2.11`) | Native windowing, multi-webview browser tabs, tray, signed updater |
| **Host & Core Runtime** | Rust | `1.89` (Edition 2021) | Multi-core host (`se-manager`, `se-server`, `se-terminal-core`, `se-mcp`, `se-plugin-host`) |
| **Frontend UI** | React + TypeScript | `18.3.1` / `7.0.2` | Shared desktop (`TauriApp.tsx`) and web (`App.tsx`) renderer |
| **Bundler** | Vite | `8.0.14` | Separate Tauri, Web (`dist-web`), and `plugins-lite` build targets |
| **Styling & Motion** | Tailwind CSS + shadcn/ui + Framer Motion | `4.x` / `4.12` / `12.25` | Semantic token-driven dark/light chrome and spatial canvas motion |
| **State & Data** | Zustand + TanStack Query | `5.0.9` / `5.83.0` | Reactive stores for projects, terminals, spatial layouts, ACP, and editors |
| **Terminal Stack** | `portable-pty` + `xterm.js` + `ghostty-vt` | `0.9` / `6.1-beta` / vendored | WebGL/DOM terminal rendering + host-side Zig `ghostty-vt` screen observer |
| **AI & MCP Protocols** | `agent-client-protocol` + `rmcp` | `1.3` / `3.4.0` | Vendor-neutral ACP chat orchestration + host MCP server & `se-mcp` stdio bridge |
| **Remote & Transport** | `axum` + `quinn` (QUIC) + `ssh2` | `0.8` / `0.11` / `0.9` | HTTP/WS server, QUIC relay (`se-transport`/`se-relay`), H.264 screen stream, SSH |
| **Editors & Rich Text** | CodeMirror 6 + BlockNote + Mermaid | `6.x` / `0.46.2` / `11.14` | Code buffers, rich Markdown editing, inline diagrams, and streaming markdown |
| **iOS Companion** | SwiftUI + SwiftTerm | Xcode 26 / iOS 26 | Native `SeRemote` client (`com.se-manager.remote`) with 150 ms phone-fit PTY resize |
| **Linting & Testing** | Biome + Vitest + Bats | `2.4.16` / `4.1.6` / `1.13` | Formatting/linting (migrated from ESLint), unit/parity tests, and shell installer tests |

## Rust Workspace Crates (`src-tauri/crates/`)

| Crate Group | Crates | Responsibility |
| :--- | :--- | :--- |
| **Foundation & Transport** | `se-foundation`, `se-ipc`, `se-transport`, `se-relay` | Brand seam, local core IPC wire protocol, QUIC transport codecs, and remote relay |
| **Terminal & Observation** | `se-pty`, `se-terminal-core`, `se-quick-terminal`, `se-ghostty-vt`, `se-ghostty-observer`, `se-screen-protocol` | PTY lifecycle, out-of-process terminal core, quick folder terminals, and Zig `ghostty-vt` screen state tracking |
| **Agents & MCP** | `se-agent-session`, `se-mcp-bridge` | Durable conversation contracts, legacy migration, and lean stdio-to-gateway MCP bridging |
| **Plugin Platform** | `se-plugin-abi`, `se-plugin-protocol`, `se-plugin-host`, `se-plugin-example`, `qin-board-plugin` | Out-of-process plugin execution, floating window protocol, and multi-level unit topology board |

## Key Architectural Invariants

1. **Four-Surface Parity**: Desktop Tauri, Desktop Shared-Live Host, standalone `se-server`, and Browser UI share host services in Rust and transport facades in `src/renderer/lib/`.
2. **Non-Destructive Project Switching & Quit-Survival**: Project navigation never terminates live PTYs; standard app quit leaves background cores alive for re-adoption on next launch.
3. **Strict Lazy `acp-core`**: ACP core and external coding agent processes launch strictly on user action, preventing idle process storms.
4. **Zero-Trust Capability Gateway**: All 403 registered host operations classify exposure (`OPEN`, `OPEN-REDACTED`, `SECRET-EXCLUDED`, `INTERNAL`) and enforce caller scope on the host (`check_catalog.py` enforces `unclassified: 0`).
