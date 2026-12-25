//! HTTP handlers for content search exposed to the web/remote client
//! (CAP-2: Web & Mobile 1:1 Parity).
//!
//! Mirrors the desktop `#[tauri::command] search_get_rg_info` /
//! `search_content` / `search_content_cancel` handlers over HTTP, reusing the
//! SAME ripgrep logic in `crate::commands` (`resolve_rg_path`,
//! `validated_search_root`, `build_search_args`, `detect_rg_path`,
//! `configure_background_command`, `search_processes`). The web client has no
//! Tauri runtime to invoke these commands; these routes let the Search panel
//! work on `bun run dev:web`.
//!
//! Each route:
//! - wraps results in `IpcBody<T>` so the renderer facade swaps transparently.
//! - runs blocking rg calls on `tokio::task::spawn_blocking`.
//! - logs at route boundaries via `tracing`.
//!
//! **Note:** the streaming search WS endpoint (`/search/ws`) is not yet
//! implemented. The non-streaming `POST /search/content` is wired but unused
//! (the Search panel uses streaming, which returns `WEB_UNSUPPORTED` on web
//! until the full transport lands — bounded-scrollback + `Lossy` backpressure
//! per `terminal_ws.rs`).

use std::collections::BTreeMap;

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};

use crate::commands::{
    build_search_args, configure_background_command, detect_rg_path, file_name_search_args,
    resolve_rg_path, search_processes, validated_search_root, FileSearchMatch, FileSearchResponse,
    FileSearchResult, RgInfoResponse, SearchContentCancelRequest, SearchContentRequest,
    MAX_SEARCH_QUERY_LEN,
};
use crate::search_filter::{list_paths, match_ranges, SearchError, SearchFilter};
use crate::search_replace::{self, ReplaceApplyRequest, ReplaceRequest, ReplaceResult};
use crate::web::auth::IngressProvenance;
use crate::web::fs_api::{check_local_only, IpcBody};
use crate::web::ws::AppState;

/// `GET /search/rg-info` — return the resolved ripgrep binary info. Reuses
/// `crate::commands::resolve_rg_path` (same function the
/// `#[tauri::command] search_get_rg_info` calls). Returns
/// `IpcBody::ok(RgInfoResponse)`.
pub async fn rg_info(State(_state): State<AppState>) -> impl IntoResponse {
    let (resolved_path, source) = resolve_rg_path();
    let exists = std::path::PathBuf::from(&resolved_path).exists();
    (
        StatusCode::OK,
        Json(IpcBody::ok(RgInfoResponse {
            sidecar_binary_name: "rg".to_string(),
            resolved_path,
            source,
            exists,
        })),
    )
}

/// `POST /search/content` — one-shot content search. Reuses the same ripgrep
/// logic as the desktop `search_content` command: `validated_search_root` +
/// `build_search_args` + `detect_rg_path` + JSON output parsing. Returns
/// `IpcBody::ok(FileSearchResponse)` or
/// `IpcBody::err(msg, "SEARCH_ERROR" | "PATH_VALIDATION_FAILED")`.
pub async fn content(
    State(state): State<AppState>,
    Json(req): Json<SearchContentRequest>,
) -> impl IntoResponse {
    let trimmed_query = req.query.trim().to_string();
    if trimmed_query.is_empty() {
        return (
            StatusCode::OK,
            Json(IpcBody::ok(FileSearchResponse {
                results: vec![],
                truncated: false,
                scanned_files: 0,
                failed_files: 0,
            })),
        );
    }

    let query_char_count = trimmed_query.chars().count();
    if query_char_count > MAX_SEARCH_QUERY_LEN {
        log::warn!(target: "se_manager::web::search_api", "operation=search_api stable_code=REJECTED");
        return (
            StatusCode::OK,
            Json(IpcBody::<FileSearchResponse>::err(
                format!(
                    "Search query too long: {} characters (max {})",
                    query_char_count, MAX_SEARCH_QUERY_LEN
                ),
                "QUERY_TOO_LONG",
            )),
        );
    }

    let validated_root = match validated_search_root(&req.scope_root, &req.root_path) {
        Ok(path) => path,
        Err(e) => {
            log::warn!(target: "se_manager::web::search_api", "operation=search_api stable_code=REJECTED");
            return (
                StatusCode::OK,
                Json(IpcBody::<FileSearchResponse>::err(
                    format!("Invalid search path: {}", e),
                    "PATH_VALIDATION_FAILED",
                )),
            );
        }
    };

    // Enforce `project_root` containment (web-server security boundary). The
    // Acceptance Criteria require `/search/*` to reject paths outside
    // `project_root` with `OUTSIDE_PROJECT_ROOT`, mirroring `/git/*`. Both sides
    // are canonicalized (`project_root` at startup, the search root here) so
    // `starts_with` is reliable across platforms.
    let canonical_root = match std::path::Path::new(&validated_root).canonicalize() {
        Ok(p) => p,
        Err(e) => {
            log::warn!(target: "se_manager::web::search_api", "operation=search_api stable_code=REJECTED");
            return (
                StatusCode::OK,
                Json(IpcBody::<FileSearchResponse>::err(
                    format!("Invalid search root: {e}"),
                    "PATH_VALIDATION_FAILED",
                )),
            );
        }
    };
    // CAP-1: lock-read the live boundary (may have been rebound by a project
    // switch). Scope the guard in a block so it is provably dropped before the
    // `spawn_blocking` `.await` (the guard is `!Send` — keeping it alive across
    // an `.await` would make the handler future `!Send`, failing axum's
    // `Handler` trait). CAP-2: also check all registered project roots so a
    // web client that switched to a non-default project can search.
    let outside_err = {
        let project_root = state.project_root.read();
        crate::web::git_api::ensure_within_project_boundary::<FileSearchResponse>(
            &canonical_root,
            &project_root,
            &state.registry,
        )
    };
    if let Some(err) = outside_err {
        log::warn!(target: "se_manager::web::search_api", "operation=search_api stable_code=REJECTED");
        return (StatusCode::OK, Json(err));
    }

    let max_files_with_matches: usize = 100;
    let max_matches_per_file: usize = 30;
    let filter = match SearchFilter::new(&trimmed_query, &validated_root, &req.options) {
        Ok(filter) => filter,
        Err(error) => {
            return (
                StatusCode::OK,
                Json(IpcBody::<FileSearchResponse>::err(
                    error.message,
                    error.code,
                )),
            );
        }
    };
    let args = build_search_args(
        &trimmed_query,
        &validated_root,
        max_matches_per_file,
        &req.options,
    );

    let result = tokio::task::spawn_blocking(
        move || -> Result<FileSearchResponse, (String, &'static str)> {
            let rg_path = detect_rg_path();
            let mut rg_command = std::process::Command::new(&rg_path);
            rg_command.args(args);
            configure_background_command(&mut rg_command);
            let output = match rg_command.output() {
                Ok(o) => o,
                Err(e) => {
                    return Err((
                        format!("rg spawn failed (path: {}): {}", rg_path, e),
                        "SEARCH_ERROR",
                    ))
                }
            };

            let code = output.status.code();
            // rg exits 1 when it finds no matches (a successful search with 0
            // results) — treat only `>1` or signal-death (`None`) as failure so a
            // killed rg does not return partial/empty stdout as a complete success.
            if code.is_none() || code.is_some_and(|c| c > 1) {
                let stderr = String::from_utf8_lossy(&output.stderr).to_string();
                return Err((
                    format!("rg failed (exit {code:?}): {stderr}"),
                    "SEARCH_ERROR",
                ));
            }

            let stdout = String::from_utf8_lossy(&output.stdout);
            let mut grouped: BTreeMap<String, Vec<FileSearchMatch>> = BTreeMap::new();
            let mut truncated = false;

            for line in stdout.lines() {
                let parsed: serde_json::Value = match serde_json::from_str(line) {
                    Ok(v) => v,
                    Err(_) => continue,
                };

                if parsed.get("type").and_then(|v| v.as_str()) != Some("match") {
                    continue;
                }

                let file_path = match parsed
                    .get("data")
                    .and_then(|d| d.get("path"))
                    .and_then(|p| p.get("text"))
                    .and_then(|t| t.as_str())
                {
                    Some(p) => p.replace('\\', "/"),
                    None => continue,
                };
                if !filter.accepts(&file_path) {
                    continue;
                }

                let line_number = match parsed
                    .get("data")
                    .and_then(|d| d.get("line_number"))
                    .and_then(|n| n.as_u64())
                {
                    Some(n) => n as usize,
                    None => continue,
                };

                let line_text = parsed
                    .get("data")
                    .and_then(|d| d.get("lines"))
                    .and_then(|l| l.get("text"))
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .trim_end_matches(['\r', '\n'])
                    .to_string();

                if !grouped.contains_key(&file_path) {
                    if grouped.len() >= max_files_with_matches {
                        truncated = true;
                        break;
                    }
                    grouped.insert(file_path.clone(), Vec::new());
                }

                if let Some(matches) = grouped.get_mut(&file_path) {
                    if matches.len() >= max_matches_per_file {
                        truncated = true;
                        continue;
                    }
                    matches.push(FileSearchMatch {
                        line_number,
                        ranges: match_ranges(&parsed, &line_text),
                        line_text,
                    });
                }
            }

            let results: Vec<FileSearchResult> = grouped
                .into_iter()
                .map(|(file_path, matches)| FileSearchResult { file_path, matches })
                .collect();

            Ok(FileSearchResponse {
                results,
                truncated,
                scanned_files: 0,
                failed_files: 0,
            })
        },
    )
    .await
    .map_err(|e| format!("search task failed: {e}"));

    let body = match result {
        Ok(Ok(data)) => IpcBody::ok(data),
        Ok(Err((msg, code))) => IpcBody::<FileSearchResponse>::err(msg, code),
        Err(e) => {
            IpcBody::<FileSearchResponse>::err(format!("search task failed: {e}"), "SEARCH_ERROR")
        }
    };
    (StatusCode::OK, Json(body))
}

const MAX_FILE_NAMES: usize = 100;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileNameSearchResponse {
    pub files: Vec<String>,
    pub truncated: bool,
}

/// `POST /search/file-names` — file name search with the root boundary, query
/// limit and options of [`content`], capped like the desktop stream.
pub async fn file_names(
    State(state): State<AppState>,
    Json(req): Json<SearchContentRequest>,
) -> impl IntoResponse {
    let result = file_name_search(&state, req).await;
    (
        StatusCode::OK,
        Json(match result {
            Ok(found) => IpcBody::ok(found),
            Err((message, code)) => {
                log::warn!(target: "se_manager::web::search_api", "operation=search_file_names stable_code={code}");
                IpcBody::err(message, code)
            }
        }),
    )
}

async fn file_name_search(
    state: &AppState,
    req: SearchContentRequest,
) -> Result<FileNameSearchResponse, (String, String)> {
    let fail = |code: &str, message: String| (message, code.to_string());
    let query = req.query.trim().to_string();
    if query.is_empty() {
        return Ok(FileNameSearchResponse {
            files: vec![],
            truncated: false,
        });
    }
    if query.chars().count() > MAX_SEARCH_QUERY_LEN {
        return Err(fail(
            "QUERY_TOO_LONG",
            format!("Search query too long (max {MAX_SEARCH_QUERY_LEN} characters)"),
        ));
    }
    let root = project_search_root(state, &req.scope_root, &req.root_path)?;
    let filter = SearchFilter::new(&query, &root, &req.options)
        .map_err(|error| fail(error.code, error.message))?;
    let args = file_name_search_args(&query, &root, false, &req.options);
    tokio::task::spawn_blocking(move || {
        list_paths(args, MAX_FILE_NAMES, |path| filter.accepts_name(path))
    })
    .await
    .unwrap_or_else(|error| Err(format!("search task failed: {error}")))
    .map(|(paths, truncated)| FileNameSearchResponse {
        files: paths.iter().map(|path| path.replace('\\', "/")).collect(),
        truncated,
    })
    .map_err(|message| fail("SEARCH_ERROR", message))
}

/// The search root, if it lies inside its scope and a project of this host.
fn project_search_root(
    state: &AppState,
    scope_root: &str,
    root_path: &str,
) -> Result<String, (String, String)> {
    let invalid = |error: String| {
        (
            format!("Invalid search path: {error}"),
            "PATH_VALIDATION_FAILED".to_string(),
        )
    };
    let root = validated_search_root(scope_root, root_path).map_err(invalid)?;
    let canonical = std::path::Path::new(&root)
        .canonicalize()
        .map_err(|error| invalid(error.to_string()))?;
    let project_root = state.project_root.read();
    let outside = crate::web::git_api::ensure_within_project_boundary::<()>(
        &canonical,
        &project_root,
        &state.registry,
    );
    if outside.is_some() {
        return Err((
            "Search root is outside the project".to_string(),
            "OUTSIDE_PROJECT_ROOT".to_string(),
        ));
    }
    Ok(root)
}

/// `POST /search/replace-preview` — what a project-wide replace would change.
pub async fn replace_preview(
    State(state): State<AppState>,
    Json(req): Json<ReplaceRequest>,
) -> impl IntoResponse {
    let root = project_search_root(&state, &req.scope_root, &req.root_path);
    let authorized_root = root.clone().ok();
    replace_response("preview", root, move || {
        let root = authorized_root.ok_or_else(|| fail_search("PATH_VALIDATION_FAILED", "Invalid search path"))?;
        let mut req = req;
        req.scope_root.clone_from(&root);
        req.root_path = root;
        search_replace::preview(&req)
    })
    .await
}

/// `POST /search/replace-apply` — writes the chosen files. Local operator only,
/// like every other file write.
pub async fn replace_apply(
    State(state): State<AppState>,
    axum::Extension(provenance): axum::Extension<IngressProvenance>,
    Json(req): Json<ReplaceApplyRequest>,
) -> impl IntoResponse {
    if let Some(forbidden) = check_local_only::<ReplaceResult>(provenance) {
        log::warn!(target: "se_manager::web::search_api", "operation=replace_apply stable_code=FORBIDDEN");
        return (StatusCode::OK, Json(forbidden));
    }
    let root = project_search_root(&state, &req.replace.scope_root, &req.replace.root_path);
    let authorized_root = root.clone().ok();
    replace_response("apply", root, move || {
        let root = authorized_root.ok_or_else(|| fail_search("PATH_VALIDATION_FAILED", "Invalid search path"))?;
        let mut req = req;
        req.replace.scope_root.clone_from(&root);
        req.replace.root_path = root;
        search_replace::apply(&req)
    })
    .await
}

fn fail_search(code: &'static str, message: &'static str) -> SearchError {
    SearchError { code, message: message.to_string() }
}

async fn replace_response<T: Send + 'static>(
    stage: &str,
    root: Result<String, (String, String)>,
    work: impl FnOnce() -> Result<T, SearchError> + Send + 'static,
) -> (StatusCode, Json<IpcBody<T>>) {
    let result = match root {
        Ok(_) => search_replace::run(work)
            .await
            .map_err(|error| (error.message, error.code.to_string())),
        Err(error) => Err(error),
    };
    let body = match result {
        Ok(data) => IpcBody::ok(data),
        Err((message, code)) => {
            log::warn!(target: "se_manager::web::search_api", "operation=replace stage={stage} stable_code={code}");
            IpcBody::err(message, code)
        }
    };
    (StatusCode::OK, Json(body))
}

/// `POST /search/cancel` — cancel a running streaming search. Reuses
/// `crate::commands::search_processes` (the same static hashmap the desktop
/// `search_content_cancel` command uses). No-op (returns success) when the
/// `searchId` is not found — matching the desktop contract.
///
/// **Note:** the non-streaming `POST /search/content` handler does NOT register
/// its rg child in `search_processes()` (parity with the desktop
/// `search_content` command, which is also unregistered). So this cancel
/// route is currently inert for one-shot content searches — it becomes
/// functional once the deferred streaming `/search/ws` endpoint lands and
/// registers its streaming rg children. Left wired now for protocol parity.
pub async fn cancel(
    State(_state): State<AppState>,
    Json(req): Json<SearchContentCancelRequest>,
) -> impl IntoResponse {
    let search_id = req.search_id;
    let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let mut guard = search_processes().lock().map_err(|e| e.to_string())?;
        if let Some(child_handle) = guard.remove(&search_id) {
            if let Ok(mut child) = child_handle.lock() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("search cancel task failed: {e}"));

    let body = match result {
        Ok(Ok(())) => IpcBody::<()>::ok(()),
        Ok(Err(e)) => IpcBody::<()>::err(e, "SEARCH_CANCEL_ERROR"),
        Err(e) => IpcBody::<()>::err(
            format!("search cancel task failed: {e}"),
            "SEARCH_CANCEL_ERROR",
        ),
    };
    (StatusCode::OK, Json(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::AcpManager;
    use crate::web::project_registry::ProjectRegistry;
    use crate::web::sink::WsRelaySink;
    use crate::web::test_pty_manager;
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::{get, post};
    use std::sync::Arc;
    use tower::ServiceExt;

    fn test_state() -> AppState {
        let relay = Arc::new(WsRelaySink::new());
        let pty = test_pty_manager();
        AppState {
            acp: crate::core::AcpWebHostHandle::in_process(
                Arc::new(AcpManager::new(vec![])),
                Arc::clone(&relay),
            ),
            terminal: crate::core::TerminalServiceHandle::in_process(Arc::clone(&pty)),
            terminal_events: pty.terminal_events(),
            cwd_tracker: pty.cwd_tracker(),
            git_tracker: pty.git_tracker(),
            exit_code_tracker: pty.exit_code_tracker(),
            pty,
            relay,
            registry: Arc::new(ProjectRegistry::new()),
            registry_persistence: None,
            projects_file: None,
            history_mode: crate::web::ws::HistoryMode::LiveOnly,
            conversation: None,
            conversation_creation: None,
            project_root: Arc::new(parking_lot::RwLock::new(
                std::env::temp_dir()
                    .canonicalize()
                    .unwrap_or_else(|_| std::env::temp_dir()),
            )),
            workspace_manifest: None,
            acp_catalog: None,
            acp_install: None,
            memory_index: None,
            skills_hub: None,
            store: None,
        }
    }

    fn test_router(state: AppState) -> axum::Router {
        axum::Router::new()
            .route("/search/rg-info", get(rg_info))
            .route("/search/content", post(content))
            .route("/search/file-names", post(file_names))
            .route("/search/replace-preview", post(replace_preview))
            .route("/search/replace-apply", post(replace_apply))
            .route("/search/cancel", post(cancel))
            .with_state(state)
    }

    async fn get_request(state: AppState, uri: &str) -> axum::http::Response<Body> {
        test_router(state)
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(uri)
                    .body(Body::empty())
                    .expect("build request"),
            )
            .await
            .expect("router response")
    }

    async fn post_json(
        state: AppState,
        uri: &str,
        body: &serde_json::Value,
    ) -> axum::http::Response<Body> {
        let bytes = serde_json::to_vec(body).expect("serialize body");
        test_router(state)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(bytes))
                    .expect("build request"),
            )
            .await
            .expect("router response")
    }

    async fn body_as_json<T: serde::de::DeserializeOwned>(body: Body) -> T {
        let bytes = axum::body::to_bytes(body, usize::MAX)
            .await
            .expect("read body");
        serde_json::from_slice(&bytes).expect("deserialize IpcBody")
    }

    #[tokio::test]
    async fn rg_info_returns_info() {
        let resp = get_request(test_state(), "/search/rg-info").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: IpcBody<RgInfoResponse> = body_as_json(resp.into_body()).await;
        assert!(body.success, "rg-info should succeed: {:?}", body.error);
        let data = body.data.expect("RgInfoResponse");
        assert!(!data.resolved_path.is_empty());
    }

    #[tokio::test]
    async fn content_search_empty_query_returns_empty() {
        let req = serde_json::json!({
            "scopeRoot": "/tmp",
            "rootPath": "/tmp",
            "query": ""
        });
        let resp = post_json(test_state(), "/search/content", &req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: IpcBody<FileSearchResponse> = body_as_json(resp.into_body()).await;
        assert!(body.success, "empty query should succeed: {:?}", body.error);
        let data = body.data.expect("FileSearchResponse");
        assert!(data.results.is_empty());
    }

    #[tokio::test]
    async fn content_search_too_long_query_rejected() {
        let huge_query = "x".repeat(MAX_SEARCH_QUERY_LEN + 10);
        let req = serde_json::json!({
            "scopeRoot": "/tmp",
            "rootPath": "/tmp",
            "query": huge_query
        });
        let resp = post_json(test_state(), "/search/content", &req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: IpcBody<FileSearchResponse> = body_as_json(resp.into_body()).await;
        assert!(!body.success, "too-long query should be rejected");
        assert_eq!(body.code.as_deref(), Some("QUERY_TOO_LONG"));
    }

    #[tokio::test]
    async fn cancel_unknown_search_id_returns_success() {
        let req = serde_json::json!({ "searchId": "nonexistent-id" });
        let resp = post_json(test_state(), "/search/cancel", &req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: IpcBody<()> = body_as_json(resp.into_body()).await;
        assert!(body.success, "cancel of unknown id should succeed");
    }

    async fn search<T: serde::de::DeserializeOwned>(
        route: &str,
        root: &std::path::Path,
        query: &str,
        options: serde_json::Value,
    ) -> IpcBody<T> {
        let request = serde_json::json!({
            "scopeRoot": root, "rootPath": root, "query": query, "options": options
        });
        body_as_json(post_json(test_state(), route, &request).await.into_body()).await
    }

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let base = std::env::temp_dir().canonicalize().unwrap();
        let dir = tempfile::tempdir_in(base).unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    fn names(paths: impl IntoIterator<Item = String>) -> Vec<String> {
        let mut names: Vec<String> = paths
            .into_iter()
            .map(|path| path.rsplit('/').next().unwrap_or_default().to_string())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn content_search_applies_options_without_opening_built_in_exclusions() {
        let dir = project(&[
            ("src/a.ts", "const Tab = 1"),
            ("src/b.ts", "const tab = 1"),
            ("src/c.md", "Tab"),
            ("node_modules/x/d.ts", "Tab"),
        ]);
        for (query, options, wanted) in [
            ("tab", serde_json::json!({}), vec!["a.ts", "b.ts", "c.md"]),
            (
                "Tab",
                serde_json::json!({ "caseSensitive": true, "include": ["*.ts"] }),
                vec!["a.ts"],
            ),
            (
                "t.b = \\d",
                serde_json::json!({ "regex": true, "exclude": ["b.*"] }),
                vec!["a.ts"],
            ),
            ("ta", serde_json::json!({ "wholeWord": true }), vec![]),
        ] {
            let body: IpcBody<FileSearchResponse> =
                search("/search/content", dir.path(), query, options).await;
            let found = body.data.expect("search succeeds").results;
            assert_eq!(names(found.into_iter().map(|file| file.file_path)), wanted);
        }
    }

    #[tokio::test]
    async fn file_name_search_applies_options_and_reports_the_cap() {
        let dir = project(&[
            ("src/Tab.tsx", ""),
            ("src/TabBar.tsx", ""),
            ("lib/tab.ts", ""),
            ("node_modules/tab.js", ""),
        ]);
        for (options, wanted) in [
            (
                serde_json::json!({}),
                vec!["Tab.tsx", "TabBar.tsx", "tab.ts"],
            ),
            (
                serde_json::json!({ "include": ["src"] }),
                vec!["Tab.tsx", "TabBar.tsx"],
            ),
            (
                serde_json::json!({ "wholeWord": true }),
                vec!["Tab.tsx", "tab.ts"],
            ),
            (
                serde_json::json!({ "caseSensitive": true, "exclude": ["*Bar*"] }),
                vec![],
            ),
        ] {
            let query = if wanted.is_empty() { "tAB" } else { "tab" };
            let body: IpcBody<FileNameSearchResponse> =
                search("/search/file-names", dir.path(), query, options).await;
            let found = body.data.expect("search succeeds");
            assert_eq!(names(found.files), wanted);
            assert!(!found.truncated);
        }

        let many: Vec<String> = (0..MAX_FILE_NAMES + 5)
            .map(|at| format!("n{at}.txt"))
            .collect();
        let files: Vec<(&str, &str)> = many.iter().map(|name| (name.as_str(), "")).collect();
        let dir = project(&files);
        let body: IpcBody<FileNameSearchResponse> = search(
            "/search/file-names",
            dir.path(),
            ".txt",
            serde_json::json!({}),
        )
        .await;
        let found = body.data.expect("search succeeds");
        assert_eq!(found.files.len(), MAX_FILE_NAMES);
        assert!(found.truncated);
    }

    #[tokio::test]
    async fn unusable_searches_are_refused_with_a_code() {
        let dir = project(&[("a.txt", "x")]);
        for route in ["/search/content", "/search/file-names"] {
            for (query, options, code) in [
                ("(", serde_json::json!({ "regex": true }), "INVALID_REGEX"),
                (
                    "x",
                    serde_json::json!({ "include": ["{a"] }),
                    "INVALID_GLOB",
                ),
            ] {
                let body: IpcBody<serde_json::Value> =
                    search(route, dir.path(), query, options).await;
                assert_eq!(body.code.as_deref(), Some(code), "{route}");
            }
            let outside = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            let body: IpcBody<serde_json::Value> =
                search(route, outside, "x", serde_json::json!({})).await;
            assert_eq!(
                body.code.as_deref(),
                Some("OUTSIDE_PROJECT_ROOT"),
                "{route}"
            );
        }
    }

    async fn replace(
        provenance: IngressProvenance,
        route: &str,
        body: serde_json::Value,
    ) -> IpcBody<serde_json::Value> {
        let response = test_router(test_state())
            .layer(axum::Extension(provenance))
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(route)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        body_as_json(response.into_body()).await
    }

    #[tokio::test]
    async fn replace_routes_preview_for_all_but_write_for_the_local_operator() {
        let dir = project(&[("a.txt", "old text")]);
        let mut request = serde_json::json!({
            "scopeRoot": dir.path(), "rootPath": dir.path(),
            "query": "old", "replacement": "new"
        });
        let remote = IngressProvenance::PublicTunnel;
        let found = replace(remote, "/search/replace-preview", request.clone()).await;
        let file = &found.data.expect("preview")["files"][0];
        assert_eq!(file["path"], "a.txt");
        request["files"] = serde_json::json!([{ "path": "a.txt", "digest": file["digest"] }]);

        let refused = replace(remote, "/search/replace-apply", request.clone()).await;
        assert_eq!(refused.code.as_deref(), Some("FORBIDDEN"));
        let path = dir.path().join("a.txt");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old text");

        let local = IngressProvenance::LocalOperator;
        let done = replace(local, "/search/replace-apply", request).await;
        assert_eq!(done.data.expect("result")["replaced"][0]["count"], 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new text");
    }

    #[tokio::test]
    async fn replace_routes_stay_inside_the_project() {
        let request = serde_json::json!({
            "scopeRoot": "/usr", "rootPath": "/usr", "query": "old", "replacement": "new",
            "files": []
        });
        for route in ["/search/replace-preview", "/search/replace-apply"] {
            let body = replace(IngressProvenance::LocalOperator, route, request.clone()).await;
            assert_eq!(
                body.code.as_deref(),
                Some("OUTSIDE_PROJECT_ROOT"),
                "{route}"
            );
        }
    }
}
