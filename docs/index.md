# Se Manager Documentation Index

**Type:** Multi-crate Rust + Tauri 2 Workspace
**Primary Languages:** Rust, TypeScript (React 18), and Swift (iOS)
**Last Updated:** 2026-12-20

## Project Overview

**Se Manager** is a project-first desktop workspace built with Tauri 2.0, a 17-crate Rust workspace, and React 18. It unifies persistent PTY terminals, spatial project canvases, vendor-neutral ACP 1.3 agent conversations, host-private memory indexing, Skills Hub, scheduled tasks, an out-of-process capability-gated plugin platform, standalone `se-server` hosting, and a native SwiftUI iOS companion (`SeRemote`).

## Entry Points & User Guides

- [README (English)](../README.md) — Product architecture, capabilities, installation, and build guide
- [README (简体中文)](../README.zh-CN.md) — 简体中文完整产品说明、架构亮点与构建指南
- [Agent Instructions (`AGENTS.md`)](../AGENTS.md) — Mandatory engineering policies, cross-surface parity rules, and Rust guardrails
- [Contributing Guide (`CONTRIBUTING.md`)](../CONTRIBUTING.md) — PR workflow, quality gates, and release conventions
- [iOS Companion (`ios/README.md`)](../ios/README.md) — Native SwiftUI + SwiftTerm `SeRemote` pairing and viewport design

## Core Technical Documentation

- [Project Overview](./project-overview.md) — Executive summary, current technology versions, and 17-crate workspace map
- [Architecture](./architecture.md) — Detailed runtime, renderer, IPC, and remote server architecture
- [Source Tree Analysis](./source-tree-analysis.md) — Annotated directory and subsystem layout
- [Component Inventory](./component-inventory.md) — Catalog of workspace, terminal, agent, editor, and browser UI components
- [API Contracts](./api-contracts.md) — Internal Tauri IPC command and event contracts
- [插件开发指南 (Plugin Development Guide)](./plugin-development-guide.md) — `.seplugin` packaging, `window.se` SDK, transparent floating windows, and the 403-operation capability gateway
- [快捷键参考文档 (Keyboard Shortcuts)](./keyboard-shortcuts.md) — Full customizable keybinding reference and terminal passthrough rules
- [Development Guide](./development-guide.md) — Local environment setup, persistence files, and developer commands
- [Deployment Guide](./deployment-guide.md) — GitHub Actions release pipeline, minisign updater signing, macOS notarization, and Homebrew/AUR workflows
- [Contribution Guide (Summary)](./contribution-guide.md) — Quick summary of commit and CI conventions

## Specialized & Historical Design Notes

- [ACP Agent Plan Compliance](./acp-agent-plan-compliance.md) — ACP plan fence and protocol conformance notes
- [会话列表与终端列表盘点](./list-ui-inventory.md) — Conversation, CLI session, and terminal list UI audit
- [Terminal Runtime Evaluation](./terminal-runtime-evaluation.md) — Terminal rendering audit and multiplexer architecture evaluation
- [Leftover / Stacked Glyphs Handoff](./leftover-glyphs-handoff.md) — WebGL glyph atlas investigation notes
- [优化借鉴目录 (External Reference Evaluations)](./borrowing/README.md) — Comparative architecture evaluations (`grok-bot`, `ThinkRail`, `NyaTerm`, and local document/vector notes)
- [Legacy Project Context](./project-context.md) — Historical snapshot retained for reference only (superseded by `../AGENTS.md`)

## CI & Release Workflows

- [PR Template](../.github/PULL_REQUEST_TEMPLATE.md) — Required pull request sections enforced by `scripts/validate-pr-body.ts`
- [PR Validation](../.github/workflows/pr-validation.yml) — Biome, TypeScript, Vitest, Rust clippy/tests, and `check-brand-residue.sh`
- [Release Pipeline](../.github/workflows/release.yml) — Multi-platform Tauri bundler, `se-server` build, notarization, and `latest.json` publisher
- [Ghostty Native Preflight](../.github/workflows/ghostty-native-preflight.yml) — Cross-platform `ghostty-vt` native toolchain verification
- [Code Review](../.github/workflows/code-review.yml) — Automated PR review targeting `main`
