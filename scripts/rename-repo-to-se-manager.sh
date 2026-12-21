#!/usr/bin/env bash
#
# Atomically switches repository URLs, updater endpoints, release scripts, and
# documentation from `qinsehm1128/termul-new` to `qinsehm1128/se-manager` once
# the GitHub repository has been renamed in GitHub Settings.
#
# Usage:
#   bash scripts/rename-repo-to-se-manager.sh --check   # Dry-run preview
#   bash scripts/rename-repo-to-se-manager.sh --apply   # Apply in-place

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

mode="${1:---check}"
if [[ "$mode" != "--check" && "$mode" != "--apply" ]]; then
  echo "Usage: bash scripts/rename-repo-to-se-manager.sh [--check|--apply]" >&2
  exit 1
fi

python3 - "$mode" << 'PY'
import pathlib
import sys

mode = sys.argv[1]
root = pathlib.Path.cwd()

targets = [
    ".github/ISSUE_TEMPLATE/config.yml",
    ".github/workflows/publish-homebrew.yml",
    ".github/workflows/star-history.yml",
    "CONTRIBUTING.md",
    "README.md",
    "README.zh-CN.md",
    "docs/deployment-guide.md",
    "docs/index.md",
    "docs/project-overview.md",
    "ios/landing/index.html",
    "ios/landing/src/lib/links.ts",
    "package.json",
    "scripts/canary-profile.mjs",
    "scripts/install.sh",
    "scripts/release/component-identity-release.test.ts",
    "scripts/release/homebrew.sh",
    "scripts/release/merge-updater-manifests.mjs",
    "scripts/release/merge-updater-manifests.test.ts",
    "scripts/release/prepare-platform-artifacts.mjs",
    "scripts/release/prepare-platform-artifacts.test.ts",
    "scripts/release/prepare-server-artifacts.mjs",
    "scripts/release/prepare-server-artifacts.test.ts",
    "scripts/tests/install.bats",
    "src-tauri/src/lib.rs",
    "src-tauri/src/remote/tunnel/se_relay.rs",
    "src-tauri/src/updater_api.rs",
    "src-tauri/tauri.conf.canary.json",
    "src-tauri/tauri.conf.json",
    "src/renderer/App.test.tsx",
    "src/renderer/lib/__tests__/tauri-opener-api.web.test.ts",
    "src/renderer/lib/__tests__/tauri-release-notes.test.ts",
    "src/renderer/lib/__tests__/tauri-updater-api.test.ts",
    "src/renderer/lib/tauri-release-notes.ts",
    "src/renderer/lib/tauri-updater-api.test.ts",
    "src/renderer/lib/tauri-updater-api.ts",
]

changed = []

for rel in targets:
    path = root / rel
    if not path.exists():
        continue
    orig = path.read_text(encoding="utf-8")
    updated = orig
    if rel in ("README.md", "README.zh-CN.md"):
        updated = updated.replace(
            "(currently hosted at `qinsehm1128/termul-new`)",
            "(formerly hosted under `qinsehm1128/termul-new`)",
        ).replace(
            "（当前仓库路径 `qinsehm1128/termul-new`）",
            "（原仓库名 `qinsehm1128/termul-new`）",
        ).replace(
            "(`qinsehm1128/termul-new`)",
            "(`qinsehm1128/se-manager`, formerly `qinsehm1128/termul-new`)",
        ).replace(
            "（`qinsehm1128/termul-new`）",
            "（`qinsehm1128/se-manager`，曾用仓库名 `qinsehm1128/termul-new`）",
        )
    updated = updated.replace("qinsehm1128/termul-new", "qinsehm1128/se-manager")
    updated = updated.replace("qinsehm1128%2Ftermul-new", "qinsehm1128%2Fse-manager")
    updated = updated.replace("YOUR_USERNAME/termul-new", "YOUR_USERNAME/se-manager")
    updated = updated.replace("homebrew-termul-new", "homebrew-se-manager")
    updated = updated.replace('REPO="termul-new"', 'REPO="se-manager"')
    updated = updated.replace("cd termul-new", "cd se-manager")
    updated = updated.replace(
        "formerly hosted under `qinsehm1128/se-manager`",
        "formerly hosted under `qinsehm1128/termul-new`",
    ).replace(
        "原仓库名 `qinsehm1128/se-manager`",
        "原仓库名 `qinsehm1128/termul-new`",
    ).replace(
        "formerly `qinsehm1128/se-manager`",
        "formerly `qinsehm1128/termul-new`",
    ).replace(
        "曾用仓库名 `qinsehm1128/se-manager`",
        "曾用仓库名 `qinsehm1128/termul-new`",
    )
    if updated != orig:
        changed.append(rel)
        if mode == "--apply":
            path.write_text(updated, encoding="utf-8")

su_path = root / "src-tauri/src/server_update.rs"
if su_path.exists():
    su_orig = su_path.read_text(encoding="utf-8")
    su_new = su_orig.replace(
        "https://github.com/qinsehm1128/termul-new/releases/latest/download/latest-stable.json",
        "https://github.com/qinsehm1128/se-manager/releases/latest/download/latest-stable.json",
    ).replace(
        "https://github.com/qinsehm1128/termul-new/releases/download/insider/latest-insider.json",
        "https://github.com/qinsehm1128/se-manager/releases/download/insider/latest-insider.json",
    ).replace(
        "https://github.com/qinsehm1128/termul-new/releases/download/nightly/latest-nightly.json",
        "https://github.com/qinsehm1128/se-manager/releases/download/nightly/latest-nightly.json",
    ).replace(
        "http://github.com/qinsehm1128/termul-new/x",
        "http://github.com/qinsehm1128/se-manager/x",
    )
    if su_new != su_orig:
        changed.append("src-tauri/src/server_update.rs")
        if mode == "--apply":
            su_path.write_text(su_new, encoding="utf-8")

print(f"[{mode}] {len(changed)} file(s) targeted for qinsehm1128/se-manager switch.")
PY
