//! Local user CLI. Keep this bridge separate from the MCP policy and credentials:
//! it accepts only the three desktop actions, never arbitrary host calls.
use super::CliErrorBody;
use crate::mcp_core::{
    host_bridge::{HostBridge, RemoteHostBackend},
    host_capabilities::{HostCapabilityBackend, HostCapabilityError as Error, WORKSPACE_PROVIDER},
    host_service::{OpenTerminalRequest, WorkspaceHostActions},
};
use crate::{DesktopWorkspaceActions, ProjectRegistry};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

fn descriptor() -> Option<PathBuf> {
    let parent = crate::web::config::state_root_parent()?;
    if !parent.is_absolute() {
        return None;
    }
    let brand = crate::brand::canonical();
    #[cfg(windows)]
    let dir = brand.state_dir_windows;
    #[cfg(not(windows))]
    let dir = brand.state_dir;
    Some(parent.join(dir).join("termul-cli.host.json"))
}

fn offline() -> CliErrorBody {
    CliErrorBody {
        code: "HOST_UNAVAILABLE".into(),
        message: "Desktop app is not running or unreachable. Start Se Manager and try again."
            .into(),
    }
}

pub(super) fn request(tool: &str, mut arguments: Value) -> Result<Value, CliErrorBody> {
    if arguments["projectId"].is_null() {
        let key = if tool == "terminal_open" {
            "cwd"
        } else {
            "filePath"
        };
        if matches!(tool, "terminal_open" | "file_open") {
            let cwd = std::env::current_dir()
                .map_err(|_| super::invalid("Cannot resolve working directory"))?;
            arguments[key] = json!(cwd.join(arguments[key].as_str().unwrap_or(".")));
        }
    }
    let path = descriptor().ok_or_else(offline)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| offline())?
        .block_on(call(path, tool, arguments))
}

async fn call(path: PathBuf, tool: &str, arguments: Value) -> Result<Value, CliErrorBody> {
    let Value::Object(args) = arguments else {
        return Err(super::invalid("Expected an object"));
    };
    let client = RemoteHostBackend::new(path).map_err(|_| offline())?;
    tokio::time::timeout(
        Duration::from_secs(if tool == "doctor" { 30 } else { 15 }),
        client.call(WORKSPACE_PROVIDER, tool, args, CancellationToken::new()),
    )
    .await
    .map_err(|_| CliErrorBody {
        code: "TIMEOUT".into(),
        message: "Desktop request timed out; check the app before retrying".into(),
    })?
    .map_err(|err| {
        if err.code == "HOST_UNAVAILABLE" {
            offline()
        } else {
            CliErrorBody {
                code: err.code,
                message: err.message,
            }
        }
    })
}

pub(crate) fn start(app: AppHandle, registry: Arc<ProjectRegistry>) {
    let Some(path) = descriptor() else {
        log::warn!("cli: state directory unavailable");
        return;
    };
    app.manage(Captures::default());
    tauri::async_runtime::spawn(async move {
        let backend = DesktopWorkspaceActions {
            app: app.clone(),
            registry,
        };
        let Ok(bridge) = HostBridge::bind(Arc::new(backend)).await else {
            log::warn!("cli: bind failed");
            return;
        };
        let endpoint = bridge.endpoint.clone();
        if matches!(
            tokio::task::spawn_blocking(move || endpoint.publish(&path)).await,
            Ok(Ok(()))
        ) {
            // Newtype via tuple avoids colliding with the MCP bridge's managed state.
            app.manage((bridge,));
            log::info!("cli: desktop bridge ready");
        } else {
            log::warn!("cli: descriptor publication failed");
        }
    });
}

fn invalid() -> Error {
    Error::new("INVALID_ARGUMENTS", "Invalid desktop command arguments")
}
fn forbidden() -> Error {
    Error::new(
        "FORBIDDEN",
        "Use a registered project directory or pass --project <id>",
    )
}
fn not_found() -> Error {
    Error::new(
        "NOT_FOUND",
        "File, directory or live project terminal not found",
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Args {
    project_id: Option<String>,
    file_path: Option<PathBuf>,
    line: Option<u32>,
    column: Option<u32>,
    cwd: Option<PathBuf>,
    title: Option<String>,
    initial_command: Option<String>,
    terminal_id: Option<String>,
    include_scrollback: Option<bool>,
    max_lines: Option<usize>,
}

// Resolve symlinks before checking membership. Prefer the deepest registered project.
async fn resolve(
    roots: Vec<(String, PathBuf)>,
    project: Option<&str>,
    path: PathBuf,
) -> Result<(String, PathBuf), Error> {
    let mut best = None;
    let mut depth = 0;
    for (id, root) in roots {
        if project.is_some_and(|p| p != id) {
            continue;
        }
        if project.is_none() && !path.is_absolute() {
            return Err(invalid());
        }
        let Ok(root) = tokio::fs::canonicalize(root).await else {
            continue;
        };
        let target = tokio::fs::canonicalize(root.join(&path))
            .await
            .map_err(|_| not_found())?;
        if target.starts_with(&root) && root.components().count() > depth {
            depth = root.components().count();
            best = Some((id, target));
        }
    }
    best.ok_or_else(forbidden)
}

#[async_trait::async_trait]
impl HostCapabilityBackend for DesktopWorkspaceActions {
    async fn call(
        &self,
        provider: &str,
        tool: &str,
        arguments: Map<String, Value>,
        cancel: CancellationToken,
    ) -> Result<Value, Error> {
        if provider != WORKSPACE_PROVIDER {
            return Err(forbidden());
        }
        let args: Args = serde_json::from_value(Value::Object(arguments)).map_err(|_| invalid())?;
        let result = tokio::select! {
            ()=cancel.cancelled()=>Err(Error::new("CANCELLED","Desktop request cancelled")),
            result=self.execute_cli(tool,args)=>result,
        };
        match &result {
            Ok(_) => log::info!("cli: action completed"),
            Err(err) => log::warn!("cli: action failed code={}", err.code),
        }
        result
    }
}

impl DesktopWorkspaceActions {
    async fn execute_cli(&self, tool: &str, args: Args) -> Result<Value, Error> {
        let project = args.project_id.as_deref();
        let path = match tool {
            "doctor" => {
                let rows = tokio::task::spawn_blocking(|| {
                    crate::doctor::remote::checks(std::path::Path::new(""), None)
                })
                .await
                .map_err(|_| Error::unavailable())?;
                return serde_json::to_value(rows).map_err(|_| invalid());
            }
            "terminal_read" => return self.capture(args).await,
            "file_open" => args.file_path.ok_or_else(invalid)?,
            "terminal_open" => args.cwd.unwrap_or_default(),
            _ => {
                return Err(Error::new(
                    "UNSUPPORTED",
                    "Command not supported by the desktop bridge",
                ))
            }
        };
        let roots = self
            .registry
            .snapshot()
            .projects
            .iter()
            .filter_map(|p| Some((p.id.clone(), PathBuf::from(p.path.as_deref()?))))
            .collect();
        let (project_id, path) = resolve(roots, project, path).await?;
        let meta = tokio::fs::metadata(&path).await.map_err(|_| not_found())?;
        let path = path.to_str().ok_or_else(invalid)?;
        #[cfg(windows)]
        let path = path
            .strip_prefix(r"\\?\")
            .filter(|p| !p.starts_with("UNC"))
            .unwrap_or(path);
        if tool == "file_open" {
            if !meta.is_file() || args.line == Some(0) || args.column == Some(0) {
                return Err(invalid());
            }
            let payload = json!({"projectId":project_id,"filePath":path,"line":args.line,"column":args.column});
            let window = self
                .app
                .get_webview_window("main")
                .ok_or_else(Error::unavailable)?;
            window
                .show()
                .and_then(|()| window.unminimize())
                .and_then(|()| window.set_focus())
                .and_then(|()| window.emit_to("main", "se:cli-open-file", payload.clone()))
                .map_err(|_| Error::unavailable())?;
            return Ok(payload);
        }
        if !meta.is_dir()
            || args.initial_command.as_ref().is_some_and(|c| {
                c.trim().is_empty() || c.len() > 8192 || c.chars().any(char::is_control)
            })
        {
            return Err(invalid());
        }
        let result = self
            .open_terminal(OpenTerminalRequest {
                project_id: Some(project_id),
                cwd: path.into(),
                title: args.title,
                initial_command: args.initial_command,
                focus_window: true,
            })
            .await?;
        serde_json::to_value(result).map_err(|_| invalid())
    }

    async fn capture(&self, args: Args) -> Result<Value, Error> {
        let terminal_id = args.terminal_id.ok_or_else(invalid)?;
        if terminal_id.is_empty()
            || terminal_id.len() > 256
            || terminal_id.chars().any(char::is_control)
            || args.max_lines.is_some_and(|n| !(1..=10000).contains(&n))
        {
            return Err(invalid());
        }
        let terminal = self
            .app
            .try_state::<crate::core::TerminalServiceHandle>()
            .ok_or_else(Error::unavailable)?;
        if !terminal.runtime().is_live(&terminal_id) {
            return Err(not_found());
        }
        let id = uuid::Uuid::new_v4().to_string();
        let pending = self.app.state::<Captures>();
        let (tx, rx) = oneshot::channel();
        pending.lock().insert(id.clone(), tx);
        let _cleanup = Cleanup(&pending, &id);
        let payload = json!({
            "requestId": id, "terminalId": terminal_id,
            "scrollback": args.include_scrollback.unwrap_or(false), "lines": args.max_lines
        });
        self.app
            .emit_to("main", "se:cli-capture", payload)
            .map_err(|_| Error::unavailable())?;
        let (project, text) = tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .map_err(|_| Error::new("TIMEOUT", "Desktop screen did not respond"))?
            .map_err(|_| not_found())?
            .ok_or_else(not_found)?;
        if args.project_id.is_some_and(|p| p != project)
            || self.registry.find_path(&project).is_none()
        {
            return Err(forbidden());
        }
        if text.len() > 1_000_000 {
            return Err(Error::new("TOO_LARGE", "Try a smaller --lines value"));
        }
        Ok(Value::String(text))
    }
}

type Captures = parking_lot::Mutex<HashMap<String, oneshot::Sender<Option<(String, String)>>>>;
struct Cleanup<'a>(&'a Captures, &'a str);
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        self.0.lock().remove(self.1);
    }
}

#[tauri::command]
pub(crate) fn cli_complete_capture(
    window: tauri::WebviewWindow,
    pending: tauri::State<'_, Captures>,
    request_id: String,
    project_id: Option<String>,
    text: Option<String>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Only the main window can answer capture".into());
    }
    let tx = pending
        .lock()
        .remove(&request_id)
        .ok_or("Capture expired")?;
    tx.send(project_id.zip(text))
        .map_err(|_| "Capture cancelled".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn missing_descriptor_reports_offline() {
        let dir = tempfile::tempdir().unwrap();
        let err = call(dir.path().join("missing"), "file_open", json!({}))
            .await
            .unwrap_err();
        assert_eq!(err.code, "HOST_UNAVAILABLE");
        assert!(err.message.contains("not running"));
    }
    #[tokio::test]
    async fn paths_must_resolve_inside_requested_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        tokio::fs::create_dir(&root).await.unwrap();
        let roots = vec![("id".to_string(), root.clone())];
        assert_eq!(resolve(roots.clone(), None, root).await.unwrap().0, "id");
        assert_eq!(
            resolve(roots.clone(), Some("id"), "..".into())
                .await
                .unwrap_err()
                .code,
            "FORBIDDEN"
        );
        assert!(resolve(roots, Some("other"), ".".into()).await.is_err());
    }
}
