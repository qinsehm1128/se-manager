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
    sync::{Arc, LazyLock},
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

struct Server {
    language: &'static str,
    binary: &'static str,
    args: &'static [&'static str],
}

const fn server(language: &'static str, binary: &'static str, stdio: bool) -> Server {
    Server {
        language,
        binary,
        args: if stdio { &["--stdio"] } else { &[] },
    }
}

const SERVERS: &[Server] = &[
    server("typescript", "typescript-language-server", true),
    server("javascript", "typescript-language-server", true),
    server("rust", "rust-analyzer", false),
    server("python", "pyright-langserver", true),
    server("go", "gopls", false),
    server("json", "vscode-json-language-server", true),
    server("css", "vscode-css-language-server", true),
    server("html", "vscode-html-language-server", true),
];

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

struct Launch {
    root: PathBuf,
    language: &'static str,
    executable: PathBuf,
    args: &'static [&'static str],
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
        .any(|p| p.is_absolute() && p.canonicalize().is_ok_and(|p| p == root));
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
}

type Workers = HashMap<(PathBuf, &'static str), Worker>;
static WORKERS: LazyLock<Mutex<Workers>> = LazyLock::new(Mutex::default);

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
    let (sender, job) = tokio::task::spawn_blocking(move || {
        let (root, uri) = validate(&req, &registry, default.as_deref())?;
        let key = (root.clone(), server.language);
        let search = crate::pty::env_refresh::path_for_resolution();
        let executable = resolve(&search, server.binary);
        let mut workers = WORKERS.lock();
        workers.retain(|_, w| !w.task.is_finished());
        if !workers.contains_key(&key) {
            if !matches!(
                req.action,
                Action::Sync | Action::Completion | Action::Hover | Action::Definition
            ) || executable.is_none()
            {
                return Ok((None, None));
            }
            if workers.len() >= 24 {
                return Err("LSP_BUSY");
            }
            let launch = Launch {
                root,
                language: server.language,
                executable: executable.ok_or("LSP_MISSING")?,
                args: server.args,
                search,
            };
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
        Value::Array(SERVERS.iter().map(|s| json!({"language":s.language, "server":s.binary,"installed":resolve(&search,s.binary).is_some()})).collect())
    }).await.map_err(|_| "LSP_PROBE_FAILED")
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
