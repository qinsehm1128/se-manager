<div align="center">

<img src="src-tauri/icons/128x128@2x.png" width="128" height="128" alt="Se Manager logo">

# Se Manager

**以软件项目为一等公民的跨平台终端、AI 编码 Agent、无限空间画布与远程协同工作区。**

[English](README.md) · **简体中文** · [架构与文档索引](docs/index.md) · [插件开发指南](docs/plugin-development-guide.md) · [快捷键手册](docs/keyboard-shortcuts.md) · [iOS 原生客户端](ios/README.md) · [贡献指南](CONTRIBUTING.md)

[![GitHub Stars](https://img.shields.io/github/stars/qinsehm1128/se-manager?style=social)](https://github.com/qinsehm1128/se-manager/stargazers)
[![GitHub Issues](https://img.shields.io/github/issues/qinsehm1128/se-manager)](https://github.com/qinsehm1128/se-manager/issues)
[![License](https://img.shields.io/github/license/qinsehm1128/se-manager)](LICENSE)
[![Latest Release](https://img.shields.io/github/v/release/qinsehm1128/se-manager?include_prereleases)](https://github.com/qinsehm1128/se-manager/releases)

[![Platform](https://img.shields.io/badge/Platform-macOS%20%7C%20Windows%20%7C%20Linux%20%7C%20iOS-blue)](https://github.com/qinsehm1128/se-manager/releases)
[![Tauri](https://img.shields.io/badge/Tauri-2.0-FFC131?logo=tauri&logoColor=white)](https://tauri.app)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![React](https://img.shields.io/badge/React-18-61DAFB?logo=react&logoColor=white)](https://react.dev)
[![TypeScript](https://img.shields.io/badge/TypeScript-7-3178C6?logo=typescript&logoColor=white)](https://www.typescriptlang.org)

_由 [qinsehm1128](https://github.com/qinsehm1128) 独立维护与演进的开源项目（原仓库名 `qinsehm1128/termul-new`），早期代码衍生自 MIT 协议开源项目 [gnoviawan/termul](https://github.com/gnoviawan/termul)。_

</div>

## 项目定位

**Se Manager** 不把视野局限于单个命令行窗口，而是将**软件项目（Project）**作为核心组织容器：每个项目都拥有独立的持久 PTY 终端会话、ACP 多智能体对话、Git Worktree 子工作区、代码/文档编辑缓冲区、Skills 技能投射以及空间布局状态。

项目基于 **Tauri 2.0**、**17 个模块化 Rust 子 Crate** 与 **React 18 + TypeScript** 构建。同一套共享 Rust 宿主服务同时驱动四种形态，并通过自动化一致性测试（`parity-checklist.test.ts`）确保跨端对等：

1. **桌面客户端**（macOS Apple Silicon / Intel、Windows x64、Linux x64）
2. **桌面 Shared-Live 远程宿主**（浏览器与手机实时附着同一桌面活跃会话）
3. **独立无头服务端 `se-server`**（单文件内置完整 Web 前端，面向 Linux 服务器自托管）
4. **原生 iOS 伴侣端 `SeRemote`**（纯 SwiftUI + `SwiftTerm` 编写，零 WebView 套壳）

## 核心架构亮点

| 核心维度 | Se Manager 的工程设计 |
| :--- | :--- |
| **项目一等公民与空间画布** | 切换项目**绝不销毁或重建活跃 PTY**；支持将活跃终端标签在传统**可调分屏（Split Panes）**与按项目容器组织的**无限空间画布（Infinite Spatial Canvas）**之间实时切换。 |
| **多子核进程隔离与退窗保活** | 后端按职责拆分为 `se-terminal-core`、`acp-core`、`se-plugin-host` 与 `se-mcp` 独立进程。普通退出应用会保留后台核心进程供下次启动无缝接管；**严格懒加载 `acp-core`** 仅在用户主动交互时才按需唤醒 Agent 子进程。 |
| **`xterm.js` + `ghostty-vt` 双层终端栈** | 前端采用 WebGL 加速的 `xterm.js`（iOS 端采用 `SwiftTerm`），Rust 宿主侧内嵌 Zig 编写的 **`ghostty-vt`** 状态机（`se-ghostty-vt` / `se-ghostty-observer`），在服务端维护虚拟屏幕快照并基于 Agent 行为证据精准判定运行态。 |
| **开放 ACP 多 Agent 聚合与宿主 MCP** | 在终端旁统一托管 Claude Code、Codex、Cursor、OpenCode 等 **ACP 1.3** 智能体，完整支持执行计划（Plans）、工具权限审批、附件与会话恢复，内置 `rmcp 3.4` 宿主 MCP 服务与 `se-mcp` 标准输入输出桥接器。 |
| **私有记忆索引、Skills Hub 与定时任务** | `memory_index` 在宿主机私有索引本地 Agent 历史对话，不污染业务代码仓库；**Skills Hub** 支持从 GitHub / npm / HTTPS 异步预览、修复并安装技能至全局或指定项目；支持在对话中直接创建 Cron 循环或延迟工作区任务。 |
| **零信任插件平台与能力网关** | 原生插件运行在独立的 `se-plugin-host` 进程中，提供 `.seplugin` 打包、`window.se` SDK、透明置顶悬浮窗与内置多级拓扑看板 `qin-board-plugin`；全部 **403 项**宿主能力按 `OPEN` / `OPEN-REDACTED`（密钥自动脱敏为布尔状态）/ `SECRET-EXCLUDED` 分级鉴权。 |
| **反向隧道扫码配对、QUIC 与原生 iOS** | 支持局域网、Cloudflare、FRP 或 SSH 反向隧道发布配对二维码（凭证置于 URL `#access_token` 锚点段，防止反代日志泄露），结合 `se-transport`（QUIC）/ `se-relay`、H.264 远程画面流与纯 SwiftUI `SeRemote` 客户端。 |

## 功能全景

### 工作区、无限空间画布与终端引擎

| 功能模块 | 详细说明 |
| :--- | :--- |
| **项目工作区与快照** | 按项目目录隔离终端会话、环境变量、工作区布局快照与个性化配置；项目间高频切换零掉线。 |
| **分屏 ↔ 无限空间画布** | 支持终端、代码编辑器、Agent 对话与内置浏览器自由并排分屏，或一键切换至项目容器空间画布视图。 |
| **快捷终端与多 Shell 识别** | 内置 `se-quick-terminal` 轻量目录终端，自动识别 `zsh`、`bash`、`fish`、PowerShell、CMD、Git Bash 与 WSL，可按标签独立指定 Shell。 |
| **服务端 `ghostty-vt` 屏幕观察器** | 通过 `se-ghostty-observer` 与 `se-screen-protocol` 在无头或远程场景同步虚拟屏幕，基于真实进程与 Agent 证据汇报繁忙/空闲状态。 |

### AI 编码智能体、记忆、技能与自动化

| 功能模块 | 详细说明 |
| :--- | :--- |
| **ACP 1.3 智能体对话** | 原生集成 Claude、Codex、Cursor、OpenCode 及自定义 ACP 服务，支持任务计划视图、逐次/作用域权限确认、多模态附件与宿主机会话持久化。 |
| **Strict Lazy `acp-core`** | 彻底消除发消息前的预启动开销，休眠会话与 Web 代理访问均不会误唤醒未使用的 Agent 进程。 |
| **宿主 MCP 网关与 `se-mcp`** | 内置基于 `rmcp 3.4` 的宿主 MCP Server（向 Agent 暴露 `plan` 等宿主工具）与按需客户端探测，随包附带轻量级 `se-mcp` 桥接二进制文件。 |
| **宿主机私有记忆索引** | 本地高速检索历史 Agent 会话上下文与决策记录，无需将聊天语料拷贝到项目源码树中。 |
| **Skills Hub（技能中心）** | 集中浏览、校验、修复技能包；支持后台任务拉取预览 GitHub / npm / HTTPS 远程技能并一键投射至 **Global（全局）**或任意已注册项目路径。 |
| **工作区定时任务** | 直接通过对话编排周期性（Cron）或延迟执行的自动化工作区任务，由宿主后台可靠调度。 |

### 原生插件平台与 `qin-board`

| 功能模块 | 详细说明 |
| :--- | :--- |
| **进程外插件宿主** | 插件在 `se-plugin-host`（Plugin Core）独立进程中隔离运行，绝不阻塞 GUI 主线程，通过 `se-plugin-abi` 与 `se-plugin-protocol` 通信。 |
| **全开放防泄密能力网关** | 遵循“除密钥明文外全开放”原则：所有能力统一注册为 `se.<domain>.<verb>`，在宿主侧强制校验作用域（`project` / `session` / `terminal` / `sshConnection` / `pluginSelf`）、确认级别（`none` / `grant` / `per-call`）与自动脱敏（`OPEN-REDACTED`）。 |
| **原生悬浮窗与 `qin-board`** | 支持带自定义命中测试（Hit-Test）的透明置顶插件悬浮窗，内置 `qin-board-plugin` 多级组织/Unit 容器拓扑与可视化状态自愈看板。 |

### 代码编辑、富文本、Git 与网页标注

| 功能模块 | 详细说明 |
| :--- | :--- |
| **代码与 BlockNote 编辑器** | 内置基于 CodeMirror 6 的多语言语法高亮编辑器（带脏缓冲区追踪）与基于 BlockNote 的富文本 Markdown 编辑器（支持内联 Mermaid 图表与大纲导航）。 |
| **Git 面板与 Worktree 管理** | 支持文件级/行级暂存（Partial Staging）、内联与并排 Diff、全分支提交历史图谱、提交/追加/推送，并将 Git Worktree 作为子项目工作区直接管理与切换。 |
| **文件树与内置 `ripgrep`** | 基于 `notify 9` 的低开销实时文件监听（修复 macOS `fseventsd` 高占用问题），内置 `rg` 侧车二进制实现流式全文检索。 |
| **内嵌浏览器与视觉标注** | 基于多 WebView 在工作区内直接打开本地开发服务或文档网页，支持元素框选、严重度/意图标签批注及结构化导出供 AI 审查。 |

### 远程协同、`se-server`、SSH 与 iOS 客户端

| 功能模块 | 详细说明 |
| :--- | :--- |
| **Shared-Live 宿主与 `se-server`** | 桌面端可直接共享实时会话，也可在 Linux 服务器部署单文件 `se-server`（内嵌 Web 客户端并支持基于 minisign 签名校验的可选自动升级）。 |
| **反向隧道安全扫码配对** | 支持绑定 `0.0.0.0` 并配合 Cloudflare Quick Tunnel、FRP 或 SSH 反向隧道生成配对二维码；访问令牌保存在 `#access_token` URL 片段中，不经服务端请求头裸奔。 |
| **SSH 连接与凭据安全存储** | 支持导入 `~/.ssh/config`、OpenSSH `known_hosts` 主机密钥校验及本地端口转发；密码与密钥口令保存在宿主受保护的用户级凭据存储（`credentials.rs`）中，绝不明文落盘至配置文件。 |
| **Se Remote（`ios/SeRemote`）** | 纯 SwiftUI + `SwiftTerm` 原生 iOS 客户端，提供 150 ms 防抖自适应手机键盘网格缩放（离开手机页面自动恢复桌面终端尺寸）、`liveTerminalCount` 活跃项目分组、ACP 对话与只读文件树。 |
| **原生中英双语（`zh-CN` / `en`）** | 桌面端、Web 客户端与 iOS 客户端全链路覆盖简体中文与英文界面。 |

## 界面预览

| 工作区主页 | ACP 智能体对话 |
| :---: | :---: |
| ![工作区主页](img/01-home.jpg) | ![ACP 智能体对话](img/02-agent-chat.jpg) |

| Markdown 与 Mermaid 编辑 | 智能体工具与权限审批 |
| :---: | :---: |
| ![Markdown 编辑器](img/03-markdown-editor.jpg) | ![智能体工具](img/04-agent-tools.jpg) |

| 内置代码编辑器 | Git 面板与提交历史图谱 |
| :---: | :---: |
| ![代码编辑器](img/05-code-editor.jpg) | ![Git 提交历史](img/07-git-history.jpg) |

## 下载与安装

官方 GitHub Releases 构建覆盖 **macOS（Apple Silicon 与 Intel）**、**Windows（x64）** 以及 **Linux（x64 桌面安装包与独立无头 `se-server`）**。所有发布资产与自动更新清单均经过 minisign（公钥 ID `B7E0282B828EF719`）签名校验，macOS 安装包均已完成 Apple Developer ID 签名与公证（Notarization）。

### macOS 与 Linux（一键安装脚本）

```bash
curl -fsSL https://raw.githubusercontent.com/qinsehm1128/se-manager/main/scripts/install.sh | bash
```

> macOS 用户推荐优先通过上述 `curl` 脚本安装，可避免浏览器直接下载 `.dmg` 触发的 Gatekeeper 隔离弹窗。

### Windows

前往 [GitHub Releases](https://github.com/qinsehm1128/se-manager/releases) 下载最新的 `.msi` 或 `.exe` 安装程序即可。

### Linux 独立无头服务端（`se-server`）

从 [GitHub Releases](https://github.com/qinsehm1128/se-manager/releases) 下载 `se-server` 二进制文件，赋予可执行权限即可直接启动（配套 Web 前端已通过 `rust-embed` 编译进单文件二进制内部，无需额外部署静态目录）。

## 本地开发与源码构建

### 环境依赖

| 依赖项 | 版本要求 | 用途说明 |
| :--- | :--- | :--- |
| [Bun](https://bun.sh) | `1.3+` | 前端包管理、脚本执行与测试运行器 |
| [Rust](https://www.rust-lang.org/tools/install) | `1.89+` | 编译 Tauri 2 宿主、ACP 1.3（Rust 2024 Edition）及 17 个工作区子 Crate |

<details>
<summary>各操作系统底层编译依赖（macOS / Windows / Linux）</summary>

**macOS**

```bash
xcode-select --install
```

**Windows**

- Microsoft Visual C++ Build Tools（包含在 Visual Studio 2022 中）
- [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/)（Windows 10/11 已预装）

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

### 快速启动

```bash
git clone https://github.com/qinsehm1128/se-manager.git
cd se-manager

# 安装前端与工具链依赖
bun install

# 启动桌面端热重载开发模式
bun run dev
```

### 生产环境打包

```bash
# 构建当前平台生产包（依次打包 Web 端、plugins-lite 与 Tauri 桌面包）
bun run build

# 指定目标平台桌面打包
bun run build:tauri:mac-arm    # macOS (Apple Silicon)
bun run build:tauri:mac-x64    # macOS (Intel)
bun run build:tauri:win        # Windows (x64)
bun run build:tauri:linux      # Linux (x64)

# 单独编译无头服务端 se-server
bun run build:web
cargo build --manifest-path src-tauri/Cargo.toml --release --bin se-server --features standalone-server
```

## 技术栈与仓库结构

### 技术选型一览

| 层级 | 核心技术 |
| :--- | :--- |
| **桌面与原生宿主** | Tauri 2.0 + Rust 1.89（`tokio`、`axum`、`quinn` QUIC、`notify` 9、`rusqlite`） |
| **前端框架与样式** | React 18.3、TypeScript 7、Vite 8、Tailwind CSS 4、Radix UI / shadcn/ui、Framer Motion |
| **状态管理与国际化** | Zustand 5、TanStack Query 5、`i18next`（`en` + `zh-CN`） |
| **终端渲染与状态机** | `portable-pty`（`se-pty`）、`xterm.js` 6.1（WebGL + DOM 回退）、内嵌 `ghostty-vt`、iOS `SwiftTerm` |
| **Agent 与 MCP 协议** | `agent-client-protocol` 1.3（ACP）、`rmcp` 3.4（Rust MCP SDK）、`se-mcp-bridge` |
| **编辑器与图表渲染** | CodeMirror 6、BlockNote 0.46、Mermaid 11、Streamdown |
| **代码质量与测试** | Biome 2.4、Vitest 4、Bats、`cargo clippy` 工作区静态护栏 |

### 目录与模块划分

| 路径 | 职责说明 |
| :--- | :--- |
| `src/renderer/` | 桌面端（`TauriApp.tsx`）与 Web 端（`App.tsx`）共享的 React 前端、Zustand 状态库、多语言包及跨端传输门面（`src/renderer/lib/`） |
| `src/shared/` | 与运行时无关的 TypeScript 契约定义及新旧品牌兼容接缝（`brand.ts`） |
| `src-tauri/src/` | Rust 主宿主入口（`se-manager`）、独立服务端 `se-server`（`server_main.rs`）、`se-mcp`、`se-terminal-core`、ACP 编排、记忆索引、Skills、定时任务、SSH 与插件能力网关 |
| `src-tauri/crates/` | **17 个独立 Rust 子 Crate**：`se-foundation`、`se-ipc`、`se-transport`、`se-relay`、`se-pty`、`se-terminal-core`、`se-quick-terminal`、`se-ghostty-vt`、`se-ghostty-observer`、`se-screen-protocol`、`se-agent-session`、`se-mcp-bridge`、`se-plugin-abi`、`se-plugin-protocol`、`se-plugin-host`、`se-plugin-example`、`qin-board-plugin` |
| `src-tauri/vendor/ghostty-vt/` | 内嵌的 Zig 终端 VT 解析核心，供服务端屏幕观察器调用 |
| `ios/SeRemote/` | 原生 SwiftUI + SwiftTerm iOS 客户端工程（Bundle ID：`com.se-manager.remote`） |
| `ios/landing/` | 基于 Vite + React SSG 的独立产品落地页工程（部署于 Cloudflare Pages） |
| `docs/` | 架构详解、IPC 接口契约、全量快捷键手册与插件开发权威指南 |

## 开发规范与质量门禁

向 `main` 分支提交改动前，请先阅读 [`AGENTS.md`](AGENTS.md) 并确保通过全部本地门禁：

```bash
bun run ci                                                            # Biome 严格代码检查、格式化与导入排序
bun run typecheck                                                     # Node / Web / Test 全量 TypeScript 类型校验
bun run test                                                          # Vitest 单元测试与四端对等性测试套件
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
python3 .agents/skills/plugin-capability-sync/scripts/check_catalog.py # 插件能力目录同步校验（必须输出 unclassified: 0）
bash scripts/check-brand-residue.sh                                   # 历史品牌字面量与环境变量冻结清单校验
```

## Star 趋势

[![Star History Chart](https://api.star-history.com/chart?repos=qinsehm1128/se-manager&type=date&legend=top-left)](https://www.star-history.com/?type=date&repos=qinsehm1128%2Fse-manager)

## 参与贡献

欢迎提交 Issue、功能建议、插件创意或 Pull Request！动手前请先参阅 [`CONTRIBUTING.md`](CONTRIBUTING.md) 与 [`AGENTS.md`](AGENTS.md)。

## 开源许可与溯源声明

本项目基于 [MIT License](LICENSE) 开源发布。

### 独立演进与原始署名

**Se Manager**（`qinsehm1128/se-manager`，曾用仓库名 `qinsehm1128/termul-new`）为独立开发、签名与发布的项目，非 GitHub Fork，不跟踪上游远端，亦使用独立的 minisign 自动更新签名密钥（`B7E0282B828EF719`）。本项目的反馈与 PR 请直接提交至本仓库。

本项目早期代码衍生自 MIT 协议开源项目 [gnoviawan/termul](https://github.com/gnoviawan/termul)，按 MIT 许可要求在 [`LICENSE`](LICENSE) 中完整保留原作者版权声明：

```text
Copyright (c) 2025 gnoviawan
Copyright (c) 2026 mannnrachman (Tauri porting contributions)
Copyright (c) 2026 qinsehm1128
```

## 致谢

- [gnoviawan](https://github.com/gnoviawan) — 原版 [Termul](https://github.com/gnoviawan/termul) 项目作者
- [mannnrachman](https://github.com/mannnrachman) — 早期 Tauri 2 架构迁移贡献
- [Ghostty (`libghostty-vt`)](https://ghostty.org/) — 驱动 `se-ghostty-observer` 的高性能 VT 状态机
- [xterm.js](https://xtermjs.org/) 与 [SwiftTerm](https://github.com/migueldeicaza/SwiftTerm) — 桌面/Web 端与 iOS 端终端渲染引擎
- [Agent Client Protocol (ACP)](https://agentclientprotocol.com/) 与 [rmcp](https://crates.io/crates/rmcp) — 智能体与 MCP 协议生态
- [Tauri](https://tauri.app/)、[shadcn/ui](https://ui.shadcn.com/)、[CodeMirror](https://codemirror.net/) 与 [BlockNote](https://www.blocknotejs.org/)

<div align="center">

<img src="src-tauri/icons/32x32.png" width="32" height="32" alt="Se Manager icon">

**Se Manager** · 由 [qinsehm1128](https://github.com/qinsehm1128) 维护演进

</div>
