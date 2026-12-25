//! Installed-only language servers. Both transports share this registry and the
//! same closed protocol; neither accepts executables, flags or raw JSON-RPC.
use super::{fs_api::IpcBody, AppState, ProjectRegistry};
use axum::{extract::State, routing::post, Json, Router};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock,
    },
    time::Duration,
};
use tauri::Emitter;
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};
use url::Url;

#[path = "lsp/protocol.rs"]
mod protocol;
#[cfg(test)]
#[path = "lsp/tests.rs"]
mod tests;
#[path = "lsp/worker.rs"]
mod worker;

type Result<T> = std::result::Result<T, &'static str>;
type Notify = Arc<dyn Fn(Value) + Send + Sync>;
const OUTSIDE: &str = "OUTSIDE_PROJECT_ROOT";
const MAX_TEXT: usize = 512 * 1024;

struct Program {
    binary: &'static str,
    args: &'static [&'static str],
    /// The server only reports diagnostics when asked for them.
    pull: bool,
}

const fn program(binary: &'static str, args: &'static [&'static str]) -> Program {
    Program {
        binary,
        args,
        pull: false,
    }
}

struct Server {
    language: &'static str,
    /// In order of preference; a later one runs when an earlier one cannot start.
    programs: &'static [Program],
}

const STDIO: &[&str] = &["--stdio"];
// typescript-language-server drives the `tsserver.js` that TypeScript 7 dropped
// in favour of a language server built into `tsc`.
const TYPESCRIPT: &[Program] = &[
    program("typescript-language-server", STDIO),
    Program {
        binary: "tsc",
        args: &["--lsp", "--stdio"],
        pull: true,
    },
];
const RUST: &[Program] = &[program("rust-analyzer", &[])];
const PYTHON: &[Program] = &[program("pyright-langserver", STDIO)];
const GO: &[Program] = &[program("gopls", &[])];
const JSON: &[Program] = &[program("vscode-json-language-server", STDIO)];
const CSS: &[Program] = &[program("vscode-css-language-server", STDIO)];
const HTML: &[Program] = &[program("vscode-html-language-server", STDIO)];

const fn server(language: &'static str, programs: &'static [Program]) -> Server {
    Server { language, programs }
}

const SERVERS: &[Server] = &[
    server("typescript", TYPESCRIPT),
    server("javascript", TYPESCRIPT),
    server("rust", RUST),
    server("python", PYTHON),
    server("go", GO),
    server("json", JSON),
    server("css", CSS),
    server("html", HTML),
];

/// Only TypeScript 7 and later answer `tsc --lsp`.
fn tsc_serves_lsp(tsc: &Path) -> bool {
    let Ok(real) = tsc.canonicalize() else {
        return false;
    };
    real.ancestors()
        .skip(1)
        .take(3)
        .map(|dir| dir.join("package.json"))
        // npm installs a wrapper script instead of a symlink on Windows.
        .chain(
            tsc.parent()
                .map(|dir| dir.join("node_modules/typescript/package.json")),
        )
        .filter_map(|path| std::fs::read(path).ok())
        .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .find(|package| package["name"] == "typescript")
        .and_then(|package| {
            let major = package["version"].as_str()?.split('.').next()?;
            major.parse::<u32>().ok()
        })
        .is_some_and(|major| major >= 7)
}

fn installed(search: &OsStr, server: &Server) -> Vec<Installed> {
    server
        .programs
        .iter()
        .filter_map(|program| {
            let executable = resolve(search, program.binary)?;
            (program.binary != "tsc" || tsc_serves_lsp(&executable)).then_some(Installed {
                binary: program.binary,
                executable,
                args: program.args,
                pull: program.pull,
            })
        })
        .collect()
}

fn resolve(search: &OsStr, name: &str) -> Option<PathBuf> {
    let suffixes = if cfg!(windows) {
        &[".exe", ".cmd"][..]
    } else {
        &[""][..]
    };
    std::env::split_paths(search)
        .filter(|p| p.is_absolute())
        .find_map(|dir| {
            suffixes
                .iter()
                .map(|ext| dir.join(format!("{name}{ext}")))
                .find(|path| {
                    let Ok(meta) = path.metadata() else {
                        return false;
                    };
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        if meta.permissions().mode() & 0o111 == 0 {
                            return false;
                        }
                    }
                    meta.is_file()
                })
        })
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Action {
    Sync,
    Completion,
    Hover,
    Definition,
    Diagnostics,
    Cancel,
    Close,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct Position {
    line: u32,
    character: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    action: Action,
    root: PathBuf,
    path: PathBuf,
    language: String,
    editor: String,
    version: u32,
    #[serde(default)]
    id: u32,
    position: Option<Position>,
    text: Option<String>,
}

struct Installed {
    binary: &'static str,
    executable: PathBuf,
    args: &'static [&'static str],
    pull: bool,
}

struct Launch {
    root: PathBuf,
    language: &'static str,
    programs: Vec<Installed>,
    search: OsString,
}

struct Job {
    req: Request,
    uri: String,
    notify: Notify,
    reply: oneshot::Sender<Result<Value>>,
}

fn validate(
    req: &Request,
    registry: &ProjectRegistry,
    default: Option<&Path>,
) -> Result<(PathBuf, String)> {
    if !req.root.is_absolute() || !req.path.is_absolute() {
        return Err(OUTSIDE);
    }
    let root = req.root.canonicalize().map_err(|_| OUTSIDE)?;
    let known = registry
        .snapshot()
        .projects
        .into_iter()
        .filter(|p| !p.is_archived)
        .filter_map(|p| p.path.map(PathBuf::from))
        .chain(default.map(Path::to_owned))
        .filter(|p| p.is_absolute())
        .filter_map(|p| p.canonicalize().ok())
        // A worktree inside the project is its own checkout with its own server.
        .any(|p| p == root || (root.starts_with(&p) && root.join(".git").exists()));
    if !known || !root.is_dir() {
        return Err(OUTSIDE);
    }
    let file = req.path.canonicalize().map_err(|_| OUTSIDE)?;
    if !file.starts_with(&root) || !file.is_file() {
        return Err(OUTSIDE);
    }
    Ok((root, Url::from_file_path(file).map_err(|_| OUTSIDE)?.into()))
}

struct Worker {
    tx: mpsc::Sender<Job>,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
    /// Set while none of its files is open.
    idle: Arc<AtomicBool>,
}

const MAX_WORKERS: usize = 24;

type Workers = HashMap<(PathBuf, &'static str), Worker>;
static WORKERS: LazyLock<Mutex<Workers>> = LazyLock::new(Mutex::default);

/// A server without open files gives its place to a project that needs one.
fn make_room(workers: &mut Workers) -> Result<()> {
    if workers.len() < MAX_WORKERS {
        return Ok(());
    }
    let idle = workers
        .iter()
        .find(|(_, w)| w.idle.load(Ordering::Relaxed))
        .map(|(key, _)| key.clone())
        .ok_or("LSP_BUSY")?;
    // Dropping the worker closes its stop channel, which ends the task.
    workers.remove(&idle);
    Ok(())
}

pub async fn shutdown() {
    let workers = std::mem::take(&mut *WORKERS.lock());
    let mut tasks = Vec::new();
    for worker in workers.into_values() {
        if worker.stop.send(()).is_err() {
            log::debug!("[lsp] already stopped");
        }
        tasks.push(worker.task);
    }
    for task in tasks {
        if task.await.is_err() {
            log::warn!("[lsp] worker join failed");
        }
    }
}

async fn dispatch(
    req: Request,
    registry: Arc<ProjectRegistry>,
    default: Option<PathBuf>,
    notify: Notify,
) -> Result<Value> {
    let Some(server) = SERVERS.iter().find(|s| s.language == req.language) else {
        return Ok(Value::Null);
    };
    if req.editor.is_empty()
        || req.editor.len() > 64
        || !req
            .editor
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || req.text.as_ref().is_some_and(|s| s.len() > MAX_TEXT)
    {
        return Err("INVALID_LSP_REQUEST");
    }
    let (tx, rx) = oneshot::channel();
    let (sender, job) = tokio::task::spawn_blocking(move || -> Result<_> {
        let (root, uri) = validate(&req, &registry, default.as_deref())?;
        let key = (root.clone(), server.language);
        let running = WORKERS
            .lock()
            .get(&key)
            .is_some_and(|w| !w.task.is_finished());
        let launch = (!running).then(|| {
            let search = crate::pty::env_refresh::path_for_resolution();
            Launch {
                root,
                language: server.language,
                programs: installed(&search, server),
                search,
            }
        });
        let mut workers = WORKERS.lock();
        workers.retain(|_, w| !w.task.is_finished());
        if !workers.contains_key(&key) {
            let launch = launch.ok_or("LSP_BUSY")?;
            if !matches!(
                req.action,
                Action::Sync | Action::Completion | Action::Hover | Action::Definition
            ) || launch.programs.is_empty()
            {
                return Ok((None, None));
            }
            make_room(&mut workers)?;
            workers.insert(key.clone(), worker::start(launch));
        }
        Ok((
            workers.get(&key).map(|w| w.tx.clone()),
            Some(Job {
                req,
                uri,
                notify,
                reply: tx,
            }),
        ))
    })
    .await
    .map_err(|_| "LSP_WORKER_FAILED")??;
    let (Some(sender), Some(job)) = (sender, job) else {
        return Ok(Value::Null);
    };
    sender.try_send(job).map_err(|_| "LSP_BUSY")?;
    timeout(Duration::from_secs(15), rx)
        .await
        .map_err(|_| "LSP_TIMEOUT")?
        .map_err(|_| "LSP_STOPPED")?
}

async fn status() -> Result<Value> {
    tokio::task::spawn_blocking(|| {
        let search = crate::pty::env_refresh::path_for_resolution();
        Value::Array(
            SERVERS
                .iter()
                .map(|server| {
                    let found = installed(&search, server);
                    json!({
                        "language": server.language,
                        "server": found.first().map_or(server.programs[0].binary, |p| p.binary),
                        "installed": !found.is_empty(),
                    })
                })
                .collect(),
        )
    })
    .await
    .map_err(|_| "LSP_PROBE_FAILED")
}

#[tauri::command]
pub async fn lsp_status() -> Result<Value> {
    status().await
}

#[tauri::command]
pub async fn lsp_request(
    app: tauri::AppHandle,
    registry: tauri::State<'_, Arc<ProjectRegistry>>,
    request: Request,
) -> Result<Value> {
    let result = dispatch(
        request,
        registry.inner().clone(),
        None,
        Arc::new(move |notice| {
            if app.emit("acp:lsp_diagnostics", notice).is_err() {
                log::warn!("[lsp] event delivery failed");
            }
        }),
    )
    .await;
    if let Err(code) = result {
        log::debug!("[lsp] request failed code={code}");
    }
    result
}

async fn route(
    State(state): State<AppState>,
    Json(request): Json<Request>,
) -> Json<IpcBody<Value>> {
    let default = state.project_root.read().clone();
    let relay = Arc::downgrade(&state.relay);
    let result = dispatch(
        request,
        state.registry,
        Some(default),
        Arc::new(move |notice| {
            if let Some(sink) = relay.upgrade() {
                if super::fan_out(&[sink], None, "acp:lsp_diagnostics", &notice).is_err() {
                    tracing::warn!("lsp notification delivery failed");
                }
            }
        }),
    )
    .await;
    body(result)
}

fn body(result: Result<Value>) -> Json<IpcBody<Value>> {
    Json(match result {
        Ok(value) => IpcBody::ok(value),
        Err(code) => {
            tracing::debug!(code, "lsp request failed");
            IpcBody::err(code.to_string(), code)
        }
    })
}

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/processes/lsp", post(route)).route(
        "/processes/lsp/status",
        axum::routing::get(|| async { body(status().await) }),
    )
}
