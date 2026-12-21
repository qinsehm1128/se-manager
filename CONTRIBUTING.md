# Contributing to Se Manager

Thank you for your interest in contributing to **Se Manager**! This document outlines the development workflow, quality gates, and release conventions for the repository.

## Code of Conduct

By participating in this project, you agree to maintain a respectful, constructive, and inclusive environment for everyone.

## Reporting Bugs & Suggesting Features

1. Search [existing issues](https://github.com/qinsehm1128/termul-new/issues) (open and closed) to avoid duplicates.
2. Test against the latest release (`v0.19.18+`) to confirm the behavior still reproduces.
3. Include your OS, architecture, **Bun** version, **Rust** version (if building from source), reproduction steps, and relevant logs (never paste tokens, keys, or secrets).

## Pull Request Workflow

### 1. Setup

1. Fork the repository and clone your fork:
   ```bash
   git clone https://github.com/YOUR_USERNAME/termul-new.git
   cd termul-new
   ```
2. Install prerequisites: **Bun 1.3+**, **Rust 1.89+**, and the platform-specific WebView/system libraries listed in [`README.md`](README.md).
3. Install JavaScript dependencies:
   ```bash
   bun install
   ```
4. Create a focused branch off `main` (submit **one real problem per PR**):
   ```bash
   git checkout -b feat/your-feature-name
   ```

### 2. Architectural Rules (`AGENTS.md`)

Read [`AGENTS.md`](AGENTS.md) before writing code. Key invariants:

- **Four-Surface Parity**: Evaluate every behavioral change across Tauri Desktop, Desktop Shared-Live Remote, standalone `se-server`, and Browser/Mobile UI (`src/renderer/lib/__tests__/parity-checklist.test.ts`). Keep `src/renderer/TauriApp.tsx` and `src/renderer/App.tsx` aligned.
- **Preserve Live PTYs**: Switching projects must never kill or recreate active PTY sessions.
- **Plugin Capability Sync**: Whenever you add, rename, remove, or change a `#[tauri::command]`, web route, emitted event, or renderer-owned user store, update `.qin-code/docs/specs/plugin-capability-catalog-spec.md` in the same commit and verify `unclassified: 0`.
- **Rust Guardrails**: Never hold a `std::sync::MutexGuard` across `.await` (`await_holding_lock = "deny"`), never block inside `async fn`, never use bare `.unwrap()`/`.expect()` on production paths, and annotate every `unsafe` block with `// SAFETY:`.

### 3. Required Local Verification Gates

Run all applicable checks before opening a PR against `main`:

```bash
bun run ci                                                            # Biome strict lint, format & import check
bun run typecheck                                                     # TypeScript checks (node, web, test)
bun run test                                                          # Vitest unit & parity suites
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
python3 .agents/skills/plugin-capability-sync/scripts/check_catalog.py # Must print unclassified: 0
bash scripts/check-brand-residue.sh                                   # Legacy brand & frozen env-var gate
```

After testing or debugging locally, stop any background core processes (`--acp-core`, `--terminal-core`, `--plugin-core`, `--mcp-core`) and clean up temporary worktrees under `.qin-code/worktrees/`.

### 4. Commit & PR Title Conventions

Both commits and PR titles follow Conventional Commits with a **lowercase** subject:

- `feat:` — new capability
- `fix:` — bug fix
- `perf:` — performance improvement
- `refactor:` — internal restructuring without behavior change
- `docs:` — documentation updates
- `test:` — test additions or updates
- `build:` / `ci:` / `chore:` — tooling, dependencies, or workflows

Fill out every section of [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md) (`scripts/validate-pr-body.ts` enforces completeness in CI).

## Repository Layout

- `src/renderer/` — Shared React 18 UI, Zustand stores, locales (`en` + `zh-CN`), and transport facades (`src/renderer/lib/`)
- `src/shared/` — Runtime-neutral contracts and canonical/legacy brand seam (`brand.ts`)
- `src-tauri/src/` — Rust host, `se-server`, `se-mcp`, `se-terminal-core`, ACP, memory index, skills, scheduled tasks, SSH, and plugin capability gateway
- `src-tauri/crates/` — 17 modular Rust workspace crates (`se-pty`, `se-ghostty-vt`, `se-ghostty-observer`, `se-agent-session`, `se-plugin-host`, `se-transport`, `se-relay`, `qin-board-plugin`, etc.)
- `ios/SeRemote/` — Native SwiftUI + SwiftTerm iOS companion app
- `ios/landing/` — Standalone Cloudflare Pages marketing site
- `docs/` — Architecture, API contracts, shortcuts, deployment, and plugin development guides

## Release Management (Maintainers)

1. Align versions across `package.json`, `src-tauri/Cargo.toml`, and `src-tauri/tauri.conf.json` (`bun scripts/align-version.ts`).
2. Push a SemVer tag (for example `git tag v0.19.19 && git push origin v0.19.19`).
3. `.github/workflows/release.yml` builds all desktop targets and `se-server`, verifies macOS Developer ID signing and notarization, merges minisign updater manifests into `latest.json`, and publishes the release.
4. For signing secrets, updater platform keys, and key-rotation precautions (`B7E0282B828EF719`), see [`docs/deployment-guide.md`](docs/deployment-guide.md).
