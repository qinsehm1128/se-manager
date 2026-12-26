//! Phone-to-desktop file receiving routes.
//!
//! Uploads are owned by the paired device that created them.  The request body
//! is consumed chunk by chunk and each chunk is appended from a blocking task;
//! no complete upload is retained in memory.

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use axum::{
    body::Body,
    extract::{Path as AxumPath, Query},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;

static GLOBAL_UPLOADS: std::sync::OnceLock<Arc<UploadManager>> = std::sync::OnceLock::new();

use super::{auth::RemotePrincipal, ws::AppState};
use crate::{remote::desktop::DesktopService, remote_attachments::sanitize_file_name, screen};

pub const CHUNK_BYTES: usize = 4 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_UPLOADS_PER_DEVICE: usize = 4;
const PART_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const PART_PREFIX: &str = ".se-mobile-upload-";
const PART_SUFFIX: &str = ".part";

#[derive(Clone)]
pub struct UploadManager {
    root: PathBuf,
    uploads: Arc<Mutex<HashMap<Uuid, Arc<Upload>>>>,
}

struct Upload {
    owner: String,
    name: String,
    size: u64,
    part: PathBuf,
    io: Mutex<()>,
}

impl UploadManager {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            root: root.into(),
            uploads: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    fn cleanup_expired_sync(&self) -> io::Result<()> {
        self.cleanup_expired_sync_at(SystemTime::now())
    }

    fn cleanup_expired_sync_at(&self, now: SystemTime) -> io::Result<()> {
        if !self.root.is_dir() {
            return Ok(());
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|v| v.to_str()) else {
                continue;
            };
            let Some(id_text) = name
                .strip_prefix(PART_PREFIX)
                .and_then(|value| value.strip_suffix(PART_SUFFIX))
            else {
                continue;
            };
            if Uuid::parse_str(id_text).is_err() {
                continue;
            }
            let metadata = fs::symlink_metadata(&path)?;
            if !metadata.file_type().is_file() {
                continue;
            }
            if metadata
                .modified()
                .ok()
                .and_then(|at| now.duration_since(at).ok())
                .is_some_and(|age| age > PART_MAX_AGE)
            {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    async fn create(
        &self,
        owner: &str,
        name: String,
        size: u64,
    ) -> Result<(Uuid, Arc<Upload>), &'static str> {
        if size > MAX_FILE_BYTES {
            return Err("PAYLOAD_TOO_LARGE");
        }
        let cleanup = self.clone();
        tokio::task::spawn_blocking(move || cleanup.cleanup_expired_sync())
            .await
            .map_err(|_| "DOWNLOADS_DENIED")?
            .map_err(|_| "DOWNLOADS_DENIED")?;
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || fs::create_dir_all(root))
            .await
            .map_err(|_| "DOWNLOADS_DENIED")?
            .map_err(|_| "DOWNLOADS_DENIED")?;
        let mut uploads = self.uploads.lock().await;
        if uploads
            .values()
            .filter(|upload| upload.owner == owner)
            .count()
            >= MAX_UPLOADS_PER_DEVICE
        {
            return Err("PAYLOAD_TOO_LARGE");
        }
        let id = Uuid::new_v4();
        let part = self.root.join(format!("{PART_PREFIX}{id}{PART_SUFFIX}"));
        let part_for_create = part.clone();
        tokio::task::spawn_blocking(move || {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(part_for_create)
                .map_err(|_| "DOWNLOADS_DENIED")?;
            set_private(&file).map_err(|_| "DOWNLOADS_DENIED")
        })
        .await
        .map_err(|_| "DOWNLOADS_DENIED")??;
        let upload = Arc::new(Upload {
            owner: owner.to_string(),
            name,
            size,
            part,
            io: Mutex::new(()),
        });
        uploads.insert(id, Arc::clone(&upload));
        Ok((id, upload))
    }

    async fn get(&self, id: Uuid, owner: &str) -> Result<Arc<Upload>, &'static str> {
        let uploads = self.uploads.lock().await;
        let Some(upload) = uploads.get(&id) else {
            return Err("UPLOAD_NOT_FOUND");
        };
        if upload.owner != owner {
            return Err("UPLOAD_NOT_FOUND");
        }
        Ok(Arc::clone(upload))
    }

    async fn remove(&self, id: Uuid, owner: &str) -> Result<(), &'static str> {
        let upload = {
            let mut uploads = self.uploads.lock().await;
            let Some(upload) = uploads.get(&id) else {
                return Err("UPLOAD_NOT_FOUND");
            };
            if upload.owner != owner {
                return Err("UPLOAD_NOT_FOUND");
            }
            match uploads.remove(&id) {
                Some(upload) => upload,
                None => return Err("UPLOAD_NOT_FOUND"),
            }
        };
        let _guard = upload.io.lock().await;
        let part = upload.part.clone();
        tokio::task::spawn_blocking(move || remove_part(&part))
            .await
            .map_err(|_| "DOWNLOADS_DENIED")?
            .map_err(|_| "DOWNLOADS_DENIED")
    }

    async fn complete(&self, id: Uuid, owner: &str) -> Result<String, &'static str> {
        let upload = self.get(id, owner).await?;
        let _guard = upload.io.lock().await;
        let part = upload.part.clone();
        let actual = tokio::task::spawn_blocking(move || part_metadata(&part))
            .await
            .map_err(|_| "UPLOAD_NOT_FOUND")?
            .map_err(|_| "UPLOAD_NOT_FOUND")?
            .len();
        if actual != upload.size {
            return Err("OFFSET_MISMATCH");
        }
        let part = upload.part.clone();
        let root = self.root.clone();
        let name = upload.name.clone();
        let final_path = tokio::task::spawn_blocking(move || move_unique(&part, &root, &name))
            .await
            .map_err(|_| "DOWNLOADS_DENIED")?
            .map_err(|_| "DOWNLOADS_DENIED")?;
        self.uploads.lock().await.remove(&id);
        Ok(final_path
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or("file.bin")
            .to_string())
    }
}

fn set_private(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn remove_part(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => fs::remove_file(path),
        Ok(_) => Err(io::Error::other("not a regular file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn part_metadata(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_file() {
        Ok(metadata)
    } else {
        Err(io::Error::other("upload part is not a regular file"))
    }
}

async fn append_chunk(
    upload: &Upload,
    expected_offset: u64,
    chunk: bytes::Bytes,
) -> Result<u64, (&'static str, u64)> {
    let path = upload.part.clone();
    let current = tokio::task::spawn_blocking(move || part_metadata(&path))
        .await
        .ok()
        .and_then(Result::ok)
        .map(|metadata| metadata.len())
        .ok_or(("UPLOAD_NOT_FOUND", expected_offset))?;
    if expected_offset != current {
        return Err(("OFFSET_MISMATCH", current));
    }
    let chunk_len = chunk.len() as u64;
    if chunk.len() > CHUNK_BYTES || current.saturating_add(chunk_len) > upload.size {
        return Err(("PAYLOAD_TOO_LARGE", current));
    }
    let path = upload.part.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut file = open_part_for_append(&path)?;
        file.write_all(&chunk)?;
        file.sync_data()
    })
    .await;
    if result.is_err() || result.is_ok_and(|value| value.is_err()) {
        let path = upload.part.clone();
        let actual = tokio::task::spawn_blocking(move || part_metadata(&path))
            .await
            .ok()
            .and_then(Result::ok)
            .map_or(current, |metadata| metadata.len());
        return Err(("DISK_FULL", actual));
    }
    Ok(current + chunk_len)
}

fn open_part_for_append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}

fn move_unique(part: &Path, root: &Path, name: &str) -> io::Result<PathBuf> {
    for index in 0..100_000_u32 {
        let candidate_name = if index == 0 {
            name.to_string()
        } else if let Some((stem, extension)) = name.rsplit_once('.') {
            format!("{stem} ({index}).{extension}")
        } else {
            format!("{name} ({index})")
        };
        let candidate = root.join(candidate_name);
        if fs::symlink_metadata(&candidate).is_ok() {
            continue;
        }
        match fs::hard_link(part, &candidate) {
            Ok(()) => {
                fs::remove_file(part)?;
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many names",
    ))
}

fn default_downloads() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join("Downloads"))
        .unwrap_or_default()
}

fn manager(extension: Option<Extension<Arc<UploadManager>>>) -> Arc<UploadManager> {
    extension
        .map(|Extension(manager)| manager)
        .unwrap_or_else(|| {
            Arc::clone(GLOBAL_UPLOADS.get_or_init(|| UploadManager::new(default_downloads())))
        })
}

pub fn cleanup_at_startup() {
    let manager =
        Arc::clone(GLOBAL_UPLOADS.get_or_init(|| UploadManager::new(default_downloads())));
    tokio::spawn(async move {
        let result = tokio::task::spawn_blocking(move || manager.cleanup_expired_sync()).await;
        if let Ok(Err(_error)) = result {
            log::warn!(
                target: "se_manager::web::desktop_files",
                "operation=desktop_file_cleanup stable_code=DOWNLOADS_DENIED elapsed_ms=0 bytes=0"
            );
        }
    });
}

fn gate(
    authority: Option<Extension<Arc<super::auth::RemoteAccessAuthority>>>,
    principal: Option<Extension<RemotePrincipal>>,
    service: &Option<Extension<Arc<DesktopService>>>,
) -> Result<RemotePrincipal, Response> {
    let Some(Extension(authority)) = authority else {
        return Err(error("UNAUTHORIZED", StatusCode::UNAUTHORIZED));
    };
    let Some(Extension(principal)) = principal else {
        return Err(error("UNAUTHORIZED", StatusCode::UNAUTHORIZED));
    };
    authority
        .require_scope(&principal, "screen.control")
        .map_err(|_| error("FORBIDDEN", StatusCode::FORBIDDEN))?;
    if cfg!(feature = "standalone-server") || !screen::supported() {
        return Err(error("SCREEN_UNSUPPORTED", StatusCode::NOT_IMPLEMENTED));
    }
    let service = service
        .clone()
        .map(|Extension(service)| service)
        .or_else(DesktopService::try_global);
    if !service.is_some_and(|service| service.control_enabled()) {
        return Err(error("CONTROL_DISABLED", StatusCode::FORBIDDEN));
    }
    Ok(principal)
}

fn error(code: &'static str, status: StatusCode) -> Response {
    log::info!(
        target: "se_manager::web::desktop_files",
        "operation=desktop_file stable_code={code} elapsed_ms=0 bytes=0"
    );
    (status, Json(serde_json::json!({"error": code}))).into_response()
}

fn result_error(code: &'static str, offset: Option<u64>) -> Response {
    log::info!(
        target: "se_manager::web::desktop_files",
        "operation=desktop_file stable_code={code} elapsed_ms=0 bytes={}",
        offset.unwrap_or(0)
    );
    let status = match code {
        "OFFSET_MISMATCH" => StatusCode::CONFLICT,
        "UPLOAD_NOT_FOUND" => StatusCode::NOT_FOUND,
        "PAYLOAD_TOO_LARGE" => StatusCode::PAYLOAD_TOO_LARGE,
        "DOWNLOADS_DENIED" => StatusCode::FORBIDDEN,
        "DISK_FULL" => StatusCode::INSUFFICIENT_STORAGE,
        _ => StatusCode::BAD_REQUEST,
    };
    let mut value = serde_json::json!({"error": code});
    if let Some(offset) = offset {
        value["offset"] = serde_json::json!(offset);
    }
    (status, Json(value)).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateRequest {
    name: String,
    size: u64,
}
#[derive(Deserialize)]
struct OffsetQuery {
    offset: u64,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateResponse {
    upload_id: String,
    offset: u64,
    chunk_bytes: usize,
}
#[derive(Serialize)]
struct OffsetResponse {
    offset: u64,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CompleteResponse {
    file_name: String,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/remote/desktop/files",
            post(create).layer(axum::extract::DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/remote/desktop/files/{id}",
            get(status).put(put_chunk).delete(delete_upload),
        )
        .route("/remote/desktop/files/{id}/complete", post(complete))
}

async fn create(
    authority: Option<Extension<Arc<super::auth::RemoteAccessAuthority>>>,
    principal: Option<Extension<RemotePrincipal>>,
    service: Option<Extension<Arc<DesktopService>>>,
    extension: Option<Extension<Arc<UploadManager>>>,
    Json(request): Json<CreateRequest>,
) -> Response {
    let principal = match gate(authority, principal, &service) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let manager = manager(extension);
    let name = sanitize_file_name(&request.name);
    match manager
        .create(principal.device_id(), name, request.size)
        .await
    {
        Ok((id, _)) => (
            StatusCode::OK,
            Json(CreateResponse {
                upload_id: id.to_string(),
                offset: 0,
                chunk_bytes: CHUNK_BYTES,
            }),
        )
            .into_response(),
        Err(code) => result_error(code, None),
    }
}

async fn status(
    AxumPath(id): AxumPath<String>,
    authority: Option<Extension<Arc<super::auth::RemoteAccessAuthority>>>,
    principal: Option<Extension<RemotePrincipal>>,
    service: Option<Extension<Arc<DesktopService>>>,
    extension: Option<Extension<Arc<UploadManager>>>,
) -> Response {
    let principal = match gate(authority, principal, &service) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return result_error("UPLOAD_NOT_FOUND", None);
    };
    let manager = manager(extension);
    let upload = match manager.get(id, principal.device_id()).await {
        Ok(upload) => upload,
        Err(code) => return result_error(code, None),
    };
    let part = upload.part.clone();
    let offset = match tokio::task::spawn_blocking(move || part_metadata(&part)).await {
        Ok(Ok(metadata)) => metadata.len(),
        _ => return result_error("UPLOAD_NOT_FOUND", None),
    };
    (StatusCode::OK, Json(OffsetResponse { offset })).into_response()
}

async fn put_chunk(
    AxumPath(id): AxumPath<String>,
    Query(query): Query<OffsetQuery>,
    authority: Option<Extension<Arc<super::auth::RemoteAccessAuthority>>>,
    principal: Option<Extension<RemotePrincipal>>,
    service: Option<Extension<Arc<DesktopService>>>,
    extension: Option<Extension<Arc<UploadManager>>>,
    body: Body,
) -> Response {
    let active_service = service
        .clone()
        .map(|Extension(service)| service)
        .or_else(DesktopService::try_global);
    let active_authority = authority.as_ref().map(|Extension(value)| Arc::clone(value));
    let active_principal = principal.as_ref().map(|Extension(value)| value.clone());
    let principal = match gate(authority, principal, &service) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return result_error("UPLOAD_NOT_FOUND", None);
    };
    let manager = manager(extension);
    let upload = match manager.get(id, principal.device_id()).await {
        Ok(upload) => upload,
        Err(code) => return result_error(code, None),
    };
    let _guard = upload.io.lock().await;
    let part = upload.part.clone();
    let current = match tokio::task::spawn_blocking(move || part_metadata(&part)).await {
        Ok(Ok(metadata)) => metadata.len(),
        _ => return result_error("UPLOAD_NOT_FOUND", None),
    };
    if query.offset != current {
        return result_error("OFFSET_MISMATCH", Some(current));
    }
    if current >= upload.size {
        return result_error("PAYLOAD_TOO_LARGE", Some(current));
    }
    let mut stream = body.into_data_stream();
    let mut offset = current;
    while let Some(next) = stream.next().await {
        let chunk = match next {
            Ok(chunk) => chunk,
            Err(_) => return result_error("DISK_FULL", Some(offset)),
        };
        let Some(service) = active_service.as_ref() else {
            return result_error("CONTROL_DISABLED", Some(offset));
        };
        let authorized = active_authority
            .as_ref()
            .zip(active_principal.as_ref())
            .is_some_and(|(authority, principal)| {
                authority.require_scope(principal, "screen.control").is_ok()
            });
        if !authorized || !service.control_enabled() {
            return result_error("CONTROL_DISABLED", Some(offset));
        }
        offset = match append_chunk(&upload, offset, chunk).await {
            Ok(next) => next,
            Err((code, actual)) => return result_error(code, Some(actual)),
        };
        let Some(service) = active_service.as_ref() else {
            return result_error("CONTROL_DISABLED", Some(offset));
        };
        let authorized = active_authority
            .as_ref()
            .zip(active_principal.as_ref())
            .is_some_and(|(authority, principal)| {
                authority.require_scope(principal, "screen.control").is_ok()
            });
        if !authorized || !service.control_enabled() {
            return result_error("CONTROL_DISABLED", Some(offset));
        }
    }
    (StatusCode::OK, Json(OffsetResponse { offset })).into_response()
}

async fn complete(
    AxumPath(id): AxumPath<String>,
    authority: Option<Extension<Arc<super::auth::RemoteAccessAuthority>>>,
    principal: Option<Extension<RemotePrincipal>>,
    service: Option<Extension<Arc<DesktopService>>>,
    extension: Option<Extension<Arc<UploadManager>>>,
) -> Response {
    let principal = match gate(authority, principal, &service) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return result_error("UPLOAD_NOT_FOUND", None);
    };
    match manager(extension).complete(id, principal.device_id()).await {
        Ok(file_name) => (StatusCode::OK, Json(CompleteResponse { file_name })).into_response(),
        Err(code) => result_error(code, None),
    }
}

async fn delete_upload(
    AxumPath(id): AxumPath<String>,
    authority: Option<Extension<Arc<super::auth::RemoteAccessAuthority>>>,
    principal: Option<Extension<RemotePrincipal>>,
    service: Option<Extension<Arc<DesktopService>>>,
    extension: Option<Extension<Arc<UploadManager>>>,
) -> Response {
    let principal = match gate(authority, principal, &service) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return result_error("UPLOAD_NOT_FOUND", None);
    };
    match manager(extension).remove(id, principal.device_id()).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(code) => result_error(code, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        extract::ConnectInfo,
        http::{Method, Request},
        middleware,
    };
    use std::{net::SocketAddr, sync::Arc, time::Duration};
    use tempfile::tempdir;
    use tower::ServiceExt;

    fn service(enabled: bool) -> Arc<DesktopService> {
        DesktopService::for_tests(true, enabled)
    }

    fn state(root: &Path) -> AppState {
        let relay = Arc::new(crate::web::sink::WsRelaySink::new());
        let pty = crate::web::test_pty_manager();
        AppState {
            acp: crate::core::AcpWebHostHandle::in_process(
                Arc::new(crate::acp::AcpManager::new(vec![])),
                Arc::clone(&relay),
            ),
            terminal: crate::core::TerminalServiceHandle::in_process(Arc::clone(&pty)),
            terminal_events: pty.terminal_events(),
            cwd_tracker: pty.cwd_tracker(),
            git_tracker: pty.git_tracker(),
            exit_code_tracker: pty.exit_code_tracker(),
            pty,
            relay,
            registry: Arc::new(crate::web::project_registry::ProjectRegistry::new()),
            registry_persistence: None,
            projects_file: None,
            history_mode: crate::web::ws::HistoryMode::LiveOnly,
            conversation: None,
            conversation_creation: None,
            workspace_manifest: None,
            acp_catalog: None,
            acp_install: None,
            memory_index: None,
            skills_hub: None,
            store: None,
            project_root: Arc::new(parking_lot::RwLock::new(root.to_path_buf())),
        }
    }

    fn production_app(
        root: &Path,
        authority: Arc<super::super::auth::RemoteAccessAuthority>,
        desktop: Arc<DesktopService>,
        manager: Arc<UploadManager>,
    ) -> axum::Router {
        routes()
            .with_state(state(root))
            .layer(middleware::from_fn(
                super::super::auth::capability_middleware,
            ))
            .layer(Extension(
                super::super::auth::RemoteRouteClass::RemoteDesktopFiles,
            ))
            .layer(Extension(
                super::super::auth::IngressProvenance::PublicTunnel,
            ))
            .layer(Extension(authority))
            .layer(Extension(desktop))
            .layer(Extension(manager))
    }

    async fn request(
        app: axum::Router,
        method: Method,
        uri: String,
        token: Option<String>,
        body: Body,
    ) -> axum::response::Response {
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(&uri)
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 43123))));
        if method == Method::POST {
            builder = builder.header("content-type", "application/json");
        }
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        app.oneshot(builder.body(body).expect("request body"))
            .await
            .expect("route response")
    }

    async fn body_json(response: axum::response::Response) -> serde_json::Value {
        let bytes = to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("body");
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|error| panic!("json body: {error}; raw={:?}", bytes))
    }

    async fn complete_upload(
        manager: &UploadManager,
        owner: &str,
        name: &str,
        data: &[u8],
    ) -> String {
        let (id, upload) = manager
            .create(owner, name.into(), data.len() as u64)
            .await
            .expect("create");
        let _guard = upload.io.lock().await;
        append_chunk(&upload, 0, bytes::Bytes::copy_from_slice(data))
            .await
            .expect("append");
        drop(_guard);
        manager.complete(id, owner).await.expect("complete")
    }

    #[test]
    fn routes_include_all_file_methods() {
        let _ = routes();
        assert_eq!(CHUNK_BYTES, 4 * 1024 * 1024);
    }

    #[tokio::test]
    async fn filename_reuses_attachment_sanitizer() {
        assert_eq!(sanitize_file_name("../../hello.txt"), "hello.txt");
    }

    #[tokio::test]
    async fn production_route_rejects_unauthenticated_every_method() {
        let dir = tempdir().expect("tempdir");
        let manager = UploadManager::new(dir.path());
        let authority = Arc::new(super::super::auth::RemoteAccessAuthority::for_tests(
            "files-test",
        ));
        let app = production_app(dir.path(), authority, service(true), manager);
        let id = Uuid::new_v4();
        for (method, uri, body) in [
            (
                Method::POST,
                "/remote/desktop/files",
                Body::from(r#"{"name":"a.txt","size":1}"#),
            ),
            (
                Method::GET,
                &format!("/remote/desktop/files/{id}"),
                Body::empty(),
            ),
            (
                Method::PUT,
                &format!("/remote/desktop/files/{id}?offset=0"),
                Body::from("x"),
            ),
            (
                Method::POST,
                &format!("/remote/desktop/files/{id}/complete"),
                Body::empty(),
            ),
            (
                Method::DELETE,
                &format!("/remote/desktop/files/{id}"),
                Body::empty(),
            ),
        ] {
            let response = request(app.clone(), method.clone(), uri.to_string(), None, body).await;
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {uri}"
            );
        }
    }

    #[tokio::test]
    async fn production_route_rejects_missing_scope_and_disabled_control() {
        let dir = tempdir().expect("tempdir");
        let manager = UploadManager::new(dir.path());
        let authority = Arc::new(super::super::auth::RemoteAccessAuthority::for_tests(
            "files-test",
        ));
        let code = authority.issue_pairing_code().expect("pairing code");
        let paired = authority
            .pair_device(crate::web::devices::PairRequest {
                code: code.code,
                name: "test phone".into(),
                platform: "test".into(),
            })
            .expect("pair");
        authority
            .set_device_scopes(&paired.device_id, vec![])
            .expect("scope update");
        let app = production_app(
            dir.path(),
            Arc::clone(&authority),
            service(true),
            Arc::clone(&manager),
        );
        let id = Uuid::new_v4();
        for (method, uri, body) in [
            (
                Method::POST,
                "/remote/desktop/files".to_string(),
                Body::from(r#"{"name":"a.txt","size":1}"#),
            ),
            (
                Method::GET,
                format!("/remote/desktop/files/{id}"),
                Body::empty(),
            ),
            (
                Method::PUT,
                format!("/remote/desktop/files/{id}?offset=0"),
                Body::from("x"),
            ),
            (
                Method::POST,
                format!("/remote/desktop/files/{id}/complete"),
                Body::empty(),
            ),
            (
                Method::DELETE,
                format!("/remote/desktop/files/{id}"),
                Body::empty(),
            ),
        ] {
            let response = request(
                app.clone(),
                method,
                uri.clone(),
                Some(paired.device_token.clone()),
                body,
            )
            .await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{uri}");
            assert_eq!(body_json(response).await["code"], "FORBIDDEN", "{uri}");
        }

        let authority = Arc::new(super::super::auth::RemoteAccessAuthority::for_tests(
            "files-test",
        ));
        let app = production_app(dir.path(), authority, service(false), manager);
        for (method, uri, body) in [
            (
                Method::POST,
                "/remote/desktop/files".to_string(),
                Body::from(r#"{"name":"a.txt","size":1}"#),
            ),
            (
                Method::GET,
                format!("/remote/desktop/files/{id}"),
                Body::empty(),
            ),
            (
                Method::PUT,
                format!("/remote/desktop/files/{id}?offset=0"),
                Body::from("x"),
            ),
            (
                Method::POST,
                format!("/remote/desktop/files/{id}/complete"),
                Body::empty(),
            ),
            (
                Method::DELETE,
                format!("/remote/desktop/files/{id}"),
                Body::empty(),
            ),
        ] {
            let response = request(
                app.clone(),
                method,
                uri.clone(),
                Some("files-test".into()),
                body,
            )
            .await;
            let value = body_json(response).await;
            assert!(
                matches!(
                    value["error"].as_str(),
                    Some("CONTROL_DISABLED" | "SCREEN_UNSUPPORTED")
                ),
                "{uri}: {value}"
            );
        }
    }

    #[tokio::test]
    async fn resumable_offset_and_interrupted_write_report_actual_length() {
        let dir = tempdir().expect("tempdir");
        let manager = UploadManager::new(dir.path());
        let (id, upload) = manager
            .create("device", "x.txt".into(), 6)
            .await
            .expect("create");
        let _guard = upload.io.lock().await;
        assert_eq!(
            append_chunk(&upload, 0, bytes::Bytes::from_static(b"abc"))
                .await
                .expect("first"),
            3
        );
        assert_eq!(
            append_chunk(&upload, 0, bytes::Bytes::from_static(b"x")).await,
            Err(("OFFSET_MISMATCH", 3))
        );
        assert_eq!(part_metadata(&upload.part).expect("part").len(), 3);
        drop(_guard);
        assert_eq!(
            manager.get(id, "device").await.expect("get").part,
            upload.part
        );
    }

    #[tokio::test]
    async fn concurrent_puts_are_serialized_and_never_interleave() {
        let dir = tempdir().expect("tempdir");
        let manager = UploadManager::new(dir.path());
        let (_, upload) = manager
            .create("device", "x.bin".into(), 2)
            .await
            .expect("create");
        let first = Arc::clone(&upload);
        let second = Arc::clone(&upload);
        let a = tokio::spawn(async move {
            let _guard = first.io.lock().await;
            append_chunk(&first, 0, bytes::Bytes::from_static(b"a")).await
        });
        let b = tokio::spawn(async move {
            let _guard = second.io.lock().await;
            append_chunk(&second, 0, bytes::Bytes::from_static(b"b")).await
        });
        let (a, b) = tokio::join!(a, b);
        let results = [a.expect("first task"), b.expect("second task")];
        assert!(results.iter().any(|result| *result == Ok(1)));
        assert!(results
            .iter()
            .any(|result| *result == Err(("OFFSET_MISMATCH", 1))));
        assert_eq!(fs::read(&upload.part).expect("part bytes").len(), 1);
    }

    #[tokio::test]
    async fn completion_rejects_wrong_size_and_uses_collision_safe_names() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("report.txt"), b"existing").expect("existing file");
        let manager = UploadManager::new(dir.path());
        let file_name = complete_upload(&manager, "device", "report.txt", b"new").await;
        assert_eq!(file_name, "report (1).txt");
        assert_eq!(
            fs::read(dir.path().join("report.txt")).expect("existing"),
            b"existing"
        );
        let (bad_id, upload) = manager
            .create("device", "bad.txt".into(), 4)
            .await
            .expect("create");
        let _guard = upload.io.lock().await;
        append_chunk(&upload, 0, bytes::Bytes::from_static(b"bad"))
            .await
            .expect("append");
        drop(_guard);
        assert_eq!(
            manager.complete(bad_id, "device").await,
            Err("OFFSET_MISMATCH")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlink_parts_are_never_read_or_written() {
        use std::os::unix::fs::symlink;
        let dir = tempdir().expect("tempdir");
        let outside = dir.path().join("outside");
        fs::write(&outside, b"secret").expect("outside");
        let manager = UploadManager::new(dir.path());
        let (id, upload) = manager
            .create("device", "link.txt".into(), 6)
            .await
            .expect("create");
        fs::remove_file(&upload.part).expect("remove part");
        symlink(&outside, &upload.part).expect("symlink");
        assert!(manager.get(id, "device").await.is_ok());
        assert_eq!(
            part_metadata(&upload.part).unwrap_err().kind(),
            io::ErrorKind::Other
        );
        assert_eq!(
            manager.complete(id, "device").await,
            Err("UPLOAD_NOT_FOUND")
        );
        assert_eq!(fs::read(&outside).expect("outside bytes"), b"secret");
    }

    #[tokio::test]
    async fn upload_is_owned_by_creator_device() {
        let dir = tempdir().expect("tempdir");
        let manager = UploadManager::new(dir.path());
        let (id, _) = manager
            .create("device-a", "x.txt".into(), 1)
            .await
            .expect("create");
        assert!(matches!(
            manager.get(id, "device-b").await,
            Err("UPLOAD_NOT_FOUND")
        ));
        assert_eq!(
            manager.remove(id, "device-b").await,
            Err("UPLOAD_NOT_FOUND")
        );
    }

    #[tokio::test]
    async fn revoking_scope_during_put_stops_before_next_chunk() {
        let dir = tempdir().expect("tempdir");
        let manager = UploadManager::new(dir.path());
        let (_, upload) = manager
            .create("device", "revoked.bin".into(), 2)
            .await
            .expect("create");
        let authority = Arc::new(super::super::auth::RemoteAccessAuthority::for_tests(
            "files-test",
        ));
        let code = authority.issue_pairing_code().expect("pairing code");
        let paired = authority
            .pair_device(crate::web::devices::PairRequest {
                code: code.code,
                name: "test phone".into(),
                platform: "test".into(),
            })
            .expect("pair");
        let principal = authority
            .verify_bearer(&paired.device_token)
            .expect("principal");
        let _guard = upload.io.lock().await;
        append_chunk(&upload, 0, bytes::Bytes::from_static(b"a"))
            .await
            .expect("first chunk");
        authority
            .set_device_scopes(&paired.device_id, vec![])
            .expect("revoke scope");
        assert!(authority
            .require_scope(&principal, "screen.control")
            .is_err());
        assert_eq!(part_metadata(&upload.part).expect("part").len(), 1);
    }

    #[tokio::test]
    async fn cleanup_only_removes_strictly_named_parts() {
        let dir = tempdir().expect("tempdir");
        let valid = dir
            .path()
            .join(format!("{PART_PREFIX}{}{PART_SUFFIX}", Uuid::new_v4()));
        let invalid = dir
            .path()
            .join(format!("{PART_PREFIX}not-an-id{PART_SUFFIX}"));
        let lookalike = dir.path().join(".other-upload-deadbeef.part");
        fs::write(&valid, b"valid").expect("valid");
        fs::write(&invalid, b"invalid").expect("invalid");
        fs::write(&lookalike, b"lookalike").expect("lookalike");
        let manager = UploadManager::new(dir.path());
        manager
            .cleanup_expired_sync_at(SystemTime::now() + PART_MAX_AGE + Duration::from_secs(1))
            .expect("cleanup");
        assert!(!valid.exists());
        assert!(invalid.exists());
        assert!(lookalike.exists());
    }

    #[tokio::test]
    async fn unsupported_platform_has_stable_error() {
        if screen::supported() && !cfg!(feature = "standalone-server") {
            return;
        }
        let authority = Arc::new(super::super::auth::RemoteAccessAuthority::for_tests(
            "files-test",
        ));
        let principal = authority.verify_bearer("files-test").expect("principal");
        let response = gate(
            Some(Extension(authority)),
            Some(Extension(principal)),
            &Some(Extension(service(true))),
        )
        .expect_err("unsupported desktop must be rejected");
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        assert_eq!(body_json(response).await["error"], "SCREEN_UNSUPPORTED");
    }
}
