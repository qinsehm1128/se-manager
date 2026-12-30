//! Phone-to-desktop file receiving routes.
//!
//! An upload belongs to the paired device that created it and is written to a
//! hidden `.part` file in the downloads folder. Every file step runs to its end
//! in a blocking task under the upload's own lock, so a request the phone gave
//! up on can neither mix with the next one nor lose a finished file.

use std::{
    collections::HashMap,
    convert::Infallible,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant, SystemTime},
};

use axum::{
    body::Body,
    extract::{FromRequestParts, Path as AxumPath, Query},
    http::{request::Parts, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    auth::{RemoteAccessAuthority, RemotePrincipal},
    ws::AppState,
};
use crate::{remote::desktop::DesktopService, remote_attachments::sanitize_file_name};

pub const CHUNK_BYTES: usize = 4 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_UPLOADS_PER_DEVICE: usize = 4;
const PART_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// A closed phone app never cancels its uploads. Once a device has used up its
/// uploads, one that has been idle this long makes room for the next.
const RECLAIM_AFTER: Duration = Duration::from_secs(10 * 60);
const COMPLETED_MAX_AGE: Duration = Duration::from_secs(10 * 60);
const PART_PREFIX: &str = ".se-mobile-upload-";
const PART_SUFFIX: &str = ".part";
const LOG_TARGET: &str = "se_manager::web::desktop_files";

static GLOBAL_UPLOADS: OnceLock<Arc<UploadManager>> = OnceLock::new();

/// Its methods block on the file system; call them through [`blocking`].
pub struct UploadManager {
    root: PathBuf,
    uploads: Mutex<HashMap<Uuid, Arc<Upload>>>,
    completed: Mutex<HashMap<Uuid, Completed>>,
    clock: Box<dyn Fn() -> SystemTime + Send + Sync>,
}

struct Upload {
    owner: String,
    name: String,
    size: u64,
    part: PathBuf,
    /// Taken before `UploadManager::uploads`, never after it.
    io: Mutex<()>,
}

#[derive(Clone)]
struct Completed {
    owner: String,
    file_name: String,
    size: u64,
    at: SystemTime,
}

#[derive(Debug, PartialEq)]
struct Failure {
    code: &'static str,
    offset: Option<u64>,
}

impl Failure {
    fn at(code: &'static str, offset: u64) -> Self {
        Self {
            code,
            offset: Some(offset),
        }
    }
}

impl From<&'static str> for Failure {
    fn from(code: &'static str) -> Self {
        Self { code, offset: None }
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let status = match self.code {
            "UNAUTHORIZED" => StatusCode::UNAUTHORIZED,
            "FORBIDDEN" | "CONTROL_DISABLED" | "DOWNLOADS_DENIED" => StatusCode::FORBIDDEN,
            "UPLOAD_NOT_FOUND" => StatusCode::NOT_FOUND,
            "OFFSET_MISMATCH" => StatusCode::CONFLICT,
            "PAYLOAD_TOO_LARGE" => StatusCode::PAYLOAD_TOO_LARGE,
            "TOO_MANY_UPLOADS" => StatusCode::TOO_MANY_REQUESTS,
            "SCREEN_UNSUPPORTED" => StatusCode::NOT_IMPLEMENTED,
            "DISK_FULL" => StatusCode::INSUFFICIENT_STORAGE,
            _ => StatusCode::BAD_REQUEST,
        };
        let mut body = serde_json::json!({ "code": self.code });
        if let Some(offset) = self.offset {
            body["offset"] = offset.into();
        }
        (status, Json(body)).into_response()
    }
}

/// Never logs the path or the file name.
fn storage_failure(step: &'static str, error: &io::Error) -> Failure {
    let code = match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::WriteZero => {
            "DISK_FULL"
        }
        _ => "DOWNLOADS_DENIED",
    };
    log::warn!(
        target: LOG_TARGET,
        "operation=storage step={step} stable_code={code} error_kind={:?}",
        error.kind()
    );
    code.into()
}

impl UploadManager {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Arc<Self> {
        Self::with_clock(root, SystemTime::now)
    }

    fn with_clock(
        root: impl Into<PathBuf>,
        clock: impl Fn() -> SystemTime + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            root: root.into(),
            uploads: Mutex::default(),
            completed: Mutex::default(),
            clock: Box::new(clock),
        })
    }

    fn create(&self, owner: &str, name: String, size: u64) -> Result<Uuid, Failure> {
        if size > MAX_FILE_BYTES {
            return Err("PAYLOAD_TOO_LARGE".into());
        }
        fs::create_dir_all(&self.root).map_err(|error| storage_failure("folder", &error))?;
        self.remove_expired_parts();
        let mut uploads = self.uploads.lock();
        uploads.retain(|_, upload| part_metadata(&upload.part).is_ok());
        let owned = uploads.values().filter(|upload| upload.owner == owner);
        if owned.count() >= MAX_UPLOADS_PER_DEVICE {
            let stalest = uploads
                .iter()
                .filter(|(_, upload)| upload.owner == owner)
                .filter_map(|(id, upload)| Some((self.idle(&upload.part)?, *id)))
                .max()
                .filter(|(idle, _)| *idle > RECLAIM_AFTER)
                .and_then(|(_, id)| uploads.remove(&id))
                .ok_or("TOO_MANY_UPLOADS")?;
            if let Err(error) = remove_part(&stalest.part) {
                storage_failure("reclaim", &error);
            }
        }
        let id = Uuid::new_v4();
        let part = self.root.join(format!("{PART_PREFIX}{id}{PART_SUFFIX}"));
        create_part(&part).map_err(|error| storage_failure("create", &error))?;
        uploads.insert(
            id,
            Arc::new(Upload {
                owner: owner.to_string(),
                name,
                size,
                part,
                io: Mutex::default(),
            }),
        );
        Ok(id)
    }

    fn get(&self, id: Uuid, owner: &str) -> Result<Arc<Upload>, Failure> {
        self.uploads
            .lock()
            .get(&id)
            .filter(|upload| upload.owner == owner)
            .cloned()
            .ok_or_else(|| "UPLOAD_NOT_FOUND".into())
    }

    fn offset(&self, id: Uuid, owner: &str) -> Result<u64, Failure> {
        let upload = self.get(id, owner)?;
        let _io = upload.io.lock();
        upload.offset()
    }

    /// Checks the offset and writes under one lock, so of two requests for the
    /// same position only one succeeds.
    fn append(&self, id: Uuid, owner: &str, offset: u64, bytes: &[u8]) -> Result<u64, Failure> {
        let upload = self.get(id, owner)?;
        let _io = upload.io.lock();
        let current = upload.offset()?;
        if offset != current {
            return Err(Failure::at("OFFSET_MISMATCH", current));
        }
        let end = current.saturating_add(bytes.len() as u64);
        if end > upload.size {
            return Err(Failure::at("PAYLOAD_TOO_LARGE", current));
        }
        open_part(&upload.part)
            .and_then(|mut file| file.write_all(bytes))
            .map_err(|error| Failure {
                // A failed write may still have added some of the bytes.
                offset: Some(upload.offset().unwrap_or(current)),
                ..storage_failure("write", &error)
            })?;
        Ok(end)
    }

    fn complete(&self, id: Uuid, owner: &str) -> Result<Completed, Failure> {
        let upload = self.get(id, owner).ok();
        let _io = upload.as_ref().map(|upload| upload.io.lock());
        // Looked up under the lock: a repeated request may have waited here for
        // the first one to finish.
        if let Some(completed) = self.completed(id, owner) {
            return Ok(completed);
        }
        let upload = upload.as_ref().ok_or("UPLOAD_NOT_FOUND")?;
        let current = upload.offset()?;
        if current != upload.size {
            return Err(Failure::at("OFFSET_MISMATCH", current));
        }
        let file_name = open_part(&upload.part)
            .and_then(|file| file.sync_data())
            .and_then(|()| move_to_free_name(&upload.part, &self.root, &upload.name))
            .map_err(|error| storage_failure("save", &error))?;
        let completed = Completed {
            owner: owner.to_string(),
            file_name,
            size: upload.size,
            at: (self.clock)(),
        };
        self.completed.lock().insert(id, completed.clone());
        self.uploads.lock().remove(&id);
        Ok(completed)
    }

    fn completed(&self, id: Uuid, owner: &str) -> Option<Completed> {
        let now = (self.clock)();
        let mut completed = self.completed.lock();
        completed.retain(|_, record| {
            now.duration_since(record.at).unwrap_or_default() <= COMPLETED_MAX_AGE
        });
        completed
            .get(&id)
            .filter(|record| record.owner == owner)
            .cloned()
    }

    fn remove(&self, id: Uuid, owner: &str) -> Result<(), Failure> {
        let upload = self.get(id, owner)?;
        let _io = upload.io.lock();
        remove_part(&upload.part).map_err(|error| storage_failure("delete", &error))?;
        self.uploads.lock().remove(&id);
        Ok(())
    }

    /// Also covers parts left behind by an earlier run of the app.
    fn remove_expired_parts(&self) {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) => {
                storage_failure("cleanup", &error);
                return;
            }
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            let is_part = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix(PART_PREFIX)?.strip_suffix(PART_SUFFIX))
                .is_some_and(|id| Uuid::parse_str(id).is_ok());
            if is_part && self.idle(&path).is_some_and(|idle| idle > PART_MAX_AGE) {
                if let Err(error) = remove_part(&path) {
                    storage_failure("cleanup", &error);
                }
            }
        }
    }

    fn idle(&self, part: &Path) -> Option<Duration> {
        let modified = part_metadata(part).ok()?.modified().ok()?;
        (self.clock)().duration_since(modified).ok()
    }
}

impl Upload {
    fn offset(&self) -> Result<u64, Failure> {
        part_metadata(&self.part)
            .map(|metadata| metadata.len())
            .map_err(|_| "UPLOAD_NOT_FOUND".into())
    }
}

/// Fails for anything but a regular file, so a planted link is never followed.
fn part_metadata(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_file() {
        Ok(metadata)
    } else {
        Err(io::Error::other("upload part is not a regular file"))
    }
}

fn create_part(path: &Path) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).map(drop)
}

fn open_part(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
    options.open(path)
}

fn remove_part(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Numbers the name until it is free and returns the one used.
fn move_to_free_name(part: &Path, root: &Path, name: &str) -> io::Result<String> {
    for index in 0..100_000_u32 {
        let candidate = match (index, name.rsplit_once('.')) {
            (0, _) => name.to_string(),
            (_, Some((stem, extension))) => format!("{stem} ({index}).{extension}"),
            (_, None) => format!("{name} ({index})"),
        };
        match rename_new(part, &root.join(&candidate)) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Renames without ever replacing an existing entry.
#[cfg(target_os = "macos")]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both pointers come from NUL-terminated strings that outlive the call.
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Links the new name first: that fails when the name is taken.
#[cfg(not(target_os = "macos"))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    if let Err(error) = fs::remove_file(from) {
        // The file is saved; the leftover part goes with the next cleanup.
        storage_failure("unlink", &error);
    }
    Ok(())
}

/// Keeps running when the request is dropped, unlike work done in the handler.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(storage_failure("task", &io::Error::other(error))))
}

/// Who is asking, and for what. Extensions are optional so that a route missing
/// its authentication layer refuses instead of failing to extract.
struct Access {
    authority: Option<Arc<RemoteAccessAuthority>>,
    principal: Option<RemotePrincipal>,
    service: Option<Arc<DesktopService>>,
    manager: Option<Arc<UploadManager>>,
}

impl<S: Send + Sync> FromRequestParts<S> for Access {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Infallible> {
        let extensions = &parts.extensions;
        Ok(Self {
            authority: extensions.get().cloned(),
            principal: extensions.get().cloned(),
            service: extensions
                .get()
                .cloned()
                .or_else(DesktopService::try_global),
            manager: extensions.get().cloned(),
        })
    }
}

impl Access {
    fn open(&self) -> Result<(Arc<UploadManager>, String), Failure> {
        let owner = self.check(platform_supported())?.device_id().to_string();
        if let Some(manager) = &self.manager {
            return Ok((Arc::clone(manager), owner));
        }
        let root = dirs::download_dir().ok_or("DOWNLOADS_DENIED")?;
        let manager = GLOBAL_UPLOADS.get_or_init(|| UploadManager::new(root));
        Ok((Arc::clone(manager), owner))
    }

    fn check(&self, platform_supported: bool) -> Result<&RemotePrincipal, Failure> {
        let (Some(authority), Some(principal)) = (&self.authority, &self.principal) else {
            return Err("UNAUTHORIZED".into());
        };
        authority
            .require_scope(principal, "screen.control")
            .map_err(|_| "FORBIDDEN")?;
        if !platform_supported {
            return Err("SCREEN_UNSUPPORTED".into());
        }
        match &self.service {
            Some(service) if service.control_enabled() => Ok(principal),
            _ => Err("CONTROL_DISABLED".into()),
        }
    }
}

fn platform_supported() -> bool {
    cfg!(test) || (!cfg!(feature = "standalone-server") && crate::screen::supported())
}

/// One request, logged once when it is answered.
struct Operation {
    name: &'static str,
    started: Instant,
    bytes: u64,
}

impl Operation {
    fn start(name: &'static str) -> Self {
        Self {
            name,
            started: Instant::now(),
            bytes: 0,
        }
    }

    fn finish(self, result: Result<impl IntoResponse, Failure>) -> Response {
        let code = result
            .as_ref()
            .map_or_else(|failure| failure.code, |_| "OK");
        log::info!(
            target: LOG_TARGET,
            "operation={} stable_code={code} elapsed_ms={} bytes={}",
            self.name,
            self.started.elapsed().as_millis(),
            self.bytes
        );
        result.into_response()
    }
}

#[derive(Deserialize)]
struct CreateRequest {
    name: String,
    size: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateResponse {
    upload_id: Uuid,
    offset: u64,
    chunk_bytes: usize,
}

#[derive(Serialize, Deserialize)]
struct Offset {
    offset: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReceiptOptions {
    #[serde(default)]
    include_path: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CompleteResponse {
    file_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_path: Option<String>,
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

fn parse_id(id: &str) -> Result<Uuid, Failure> {
    Uuid::parse_str(id).map_err(|_| "UPLOAD_NOT_FOUND".into())
}

async fn create(access: Access, Json(request): Json<CreateRequest>) -> Response {
    let mut operation = Operation::start("create");
    operation.bytes = request.size;
    let result = async {
        let (manager, owner) = access.open()?;
        let name = sanitize_file_name(&request.name);
        blocking(move || manager.create(&owner, name, request.size)).await
    };
    operation.finish(result.await.map(|upload_id| {
        Json(CreateResponse {
            upload_id,
            offset: 0,
            chunk_bytes: CHUNK_BYTES,
        })
    }))
}

async fn status(access: Access, AxumPath(id): AxumPath<String>) -> Response {
    let mut operation = Operation::start("status");
    let result = async {
        let (manager, owner) = access.open()?;
        let id = parse_id(&id)?;
        blocking(move || manager.offset(id, &owner)).await
    };
    let result = result.await;
    operation.bytes = *result.as_ref().unwrap_or(&0);
    operation.finish(result.map(|offset| Json(Offset { offset })))
}

async fn put_chunk(
    access: Access,
    AxumPath(id): AxumPath<String>,
    Query(from): Query<Offset>,
    body: Body,
) -> Response {
    let mut operation = Operation::start("put");
    let result = receive(&access, &id, from.offset, body, &mut operation.bytes).await;
    operation.finish(result.map(|offset| Json(Offset { offset })))
}

async fn receive(
    access: &Access,
    id: &str,
    from: u64,
    body: Body,
    received: &mut u64,
) -> Result<u64, Failure> {
    let (manager, owner) = access.open()?;
    let id = parse_id(id)?;
    let mut offset = {
        let (manager, owner) = (Arc::clone(&manager), owner.clone());
        blocking(move || manager.offset(id, &owner)).await?
    };
    if from != offset {
        return Err(Failure::at("OFFSET_MISMATCH", offset));
    }
    let mut body = body.into_data_stream();
    while let Some(piece) = body.next().await {
        let piece = piece.map_err(|_| Failure::at("UPLOAD_INTERRUPTED", offset))?;
        let total = *received + piece.len() as u64;
        if total > CHUNK_BYTES as u64 {
            return Err(Failure::at("PAYLOAD_TOO_LARGE", offset));
        }
        // Access can end while the body is still arriving.
        access
            .check(platform_supported())
            .map_err(|failure| Failure::at(failure.code, offset))?;
        let (manager, owner) = (Arc::clone(&manager), owner.clone());
        offset = blocking(move || manager.append(id, &owner, offset, &piece)).await?;
        *received = total;
    }
    Ok(offset)
}

async fn complete(
    access: Access,
    AxumPath(id): AxumPath<String>,
    Query(options): Query<ReceiptOptions>,
) -> Response {
    let mut operation = Operation::start("complete");
    let result = async {
        let (manager, owner) = access.open()?;
        let id = parse_id(&id)?;
        let root = manager.root.clone();
        let saved = blocking(move || manager.complete(id, &owner)).await?;
        // Permission can be revoked during sync/rename. Only the uploading
        // device can request this receipt, including on an idempotent retry.
        access.check(platform_supported())?;
        let file_path = if options.include_path && root.is_absolute() {
            root.join(&saved.file_name).to_str().map(str::to_owned)
        } else {
            None
        };
        Ok::<_, Failure>((saved, file_path))
    };
    let result = result.await;
    operation.bytes = result.as_ref().map_or(0, |(saved, _)| saved.size);
    operation.finish(result.map(|(saved, file_path)| {
        (
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(CompleteResponse {
                file_name: saved.file_name,
                file_path,
            }),
        )
    }))
}

async fn delete_upload(access: Access, AxumPath(id): AxumPath<String>) -> Response {
    let operation = Operation::start("delete");
    let result = async {
        let (manager, owner) = access.open()?;
        let id = parse_id(&id)?;
        blocking(move || manager.remove(id, &owner)).await
    };
    operation.finish(result.await.map(|()| StatusCode::NO_CONTENT))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::auth::{test_tracing, IngressProvenance};
    use axum::{
        body::to_bytes,
        extract::ConnectInfo,
        http::{Method, Request},
        Extension,
    };
    use bytes::Bytes;
    use futures_util::stream;
    use serde_json::{json, Value};
    use std::net::SocketAddr;
    use tempfile::{tempdir, TempDir};
    use tokio::sync::oneshot;
    use tower::ServiceExt;

    const ROOT: &str = "/remote/desktop/files";

    /// The production routes over a temporary downloads folder.
    struct Host {
        dir: TempDir,
        authority: Arc<RemoteAccessAuthority>,
        service: Arc<DesktopService>,
        now: Arc<Mutex<SystemTime>>,
        app: Router,
    }

    struct Phone {
        id: String,
        token: String,
    }

    type Reply = (StatusCode, Value);

    impl Host {
        fn new() -> Self {
            let dir = tempdir().expect("tempdir");
            let authority = Arc::new(RemoteAccessAuthority::for_tests("files-test"));
            let service = DesktopService::for_tests(true, true);
            let now = Arc::new(Mutex::new(SystemTime::now()));
            let clock = Arc::clone(&now);
            let manager = UploadManager::with_clock(dir.path(), move || *clock.lock());
            let app = crate::web::router::api_routes(IngressProvenance::PublicTunnel)
                .with_state(state(dir.path()))
                .layer(Extension(IngressProvenance::PublicTunnel))
                .layer(Extension(Arc::clone(&authority)))
                .layer(Extension(Arc::clone(&service)))
                .layer(Extension(manager));
            Self {
                dir,
                authority,
                service,
                now,
                app,
            }
        }

        fn pair(&self) -> Phone {
            let code = self.authority.issue_pairing_code().expect("pairing code");
            let paired = self
                .authority
                .pair_device(crate::web::devices::PairRequest {
                    code: code.code,
                    name: "test phone".into(),
                    platform: "test".into(),
                })
                .expect("pair");
            Phone {
                id: paired.device_id,
                token: paired.device_token,
            }
        }

        fn advance(&self, by: Duration) {
            *self.now.lock() += by;
        }

        async fn send(
            &self,
            phone: Option<&Phone>,
            method: Method,
            path: &str,
            body: impl Into<Body>,
        ) -> Reply {
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 43123))));
            if let Some(phone) = phone {
                request = request.header("authorization", format!("Bearer {}", phone.token));
            }
            let request = request.body(body.into()).expect("request");
            let response = self.app.clone().oneshot(request).await.expect("response");
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 64 * 1024)
                .await
                .expect("body");
            (status, serde_json::from_slice(&bytes).unwrap_or_default())
        }

        async fn try_create(&self, phone: &Phone, name: &str, size: u64) -> Reply {
            let body = json!({ "name": name, "size": size }).to_string();
            self.send(Some(phone), Method::POST, ROOT, body).await
        }

        async fn create(&self, phone: &Phone, name: &str, size: u64) -> String {
            let (status, body) = self.try_create(phone, name, size).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["offset"], 0);
            assert_eq!(body["chunkBytes"], CHUNK_BYTES);
            body["uploadId"].as_str().expect("upload id").to_string()
        }

        async fn status(&self, phone: &Phone, id: &str) -> Reply {
            let path = format!("{ROOT}/{id}");
            self.send(Some(phone), Method::GET, &path, "").await
        }

        async fn put(&self, phone: &Phone, id: &str, from: u64, body: impl Into<Body>) -> Reply {
            let path = format!("{ROOT}/{id}?offset={from}");
            self.send(Some(phone), Method::PUT, &path, body).await
        }

        async fn complete(&self, phone: &Phone, id: &str) -> Reply {
            let path = format!("{ROOT}/{id}/complete");
            self.send(Some(phone), Method::POST, &path, "").await
        }

        async fn delete(&self, phone: &Phone, id: &str) -> Reply {
            let path = format!("{ROOT}/{id}");
            self.send(Some(phone), Method::DELETE, &path, "").await
        }

        fn part(&self, id: &str) -> PathBuf {
            self.dir
                .path()
                .join(format!("{PART_PREFIX}{id}{PART_SUFFIX}"))
        }

        fn files(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(self.dir.path())
                .expect("folder")
                .map(|entry| {
                    entry
                        .expect("entry")
                        .file_name()
                        .into_string()
                        .expect("name")
                })
                .collect();
            names.sort();
            names
        }

        fn read(&self, name: &str) -> Vec<u8> {
            fs::read(self.dir.path().join(name)).expect("saved file")
        }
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

    fn failure(status: StatusCode, code: &str) -> Reply {
        (status, json!({ "code": code }))
    }

    fn failure_at(status: StatusCode, code: &str, offset: u64) -> Reply {
        (status, json!({ "code": code, "offset": offset }))
    }

    fn at(offset: u64) -> Reply {
        (StatusCode::OK, json!({ "offset": offset }))
    }

    fn saved(name: &str) -> Reply {
        (StatusCode::OK, json!({ "fileName": name }))
    }

    /// Two one-byte pieces; the second waits for the returned sender.
    fn paused_body() -> (Body, oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (polled, first) = oneshot::channel();
        let (resume, resumed) = oneshot::channel::<()>();
        let body = stream::once(async move {
            polled.send(()).expect("test waits for the first piece");
            Ok::<_, Infallible>(Bytes::from_static(b"a"))
        })
        .chain(stream::once(async move {
            resumed.await.expect("test resumes the body");
            Ok(Bytes::from_static(b"b"))
        }));
        (Body::from_stream(body), first, resume)
    }

    fn endpoints() -> [(Method, String, &'static str); 5] {
        let id = Uuid::new_v4();
        [
            (Method::POST, ROOT.into(), r#"{"name":"a.txt","size":1}"#),
            (Method::GET, format!("{ROOT}/{id}"), ""),
            (Method::PUT, format!("{ROOT}/{id}?offset=0"), "x"),
            (Method::POST, format!("{ROOT}/{id}/complete"), ""),
            (Method::DELETE, format!("{ROOT}/{id}"), ""),
        ]
    }

    #[tokio::test]
    async fn every_route_needs_a_device_with_control_that_is_switched_on() {
        let host = Host::new();
        let phone = host.pair();
        for (method, path, body) in endpoints() {
            let (status, _) = host.send(None, method.clone(), &path, body).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        }
        host.service.set_settings(true, false).expect("settings");
        for (method, path, body) in endpoints() {
            let reply = host.send(Some(&phone), method.clone(), &path, body).await;
            let expected = failure(StatusCode::FORBIDDEN, "CONTROL_DISABLED");
            assert_eq!(reply, expected, "{method} {path}");
        }
        host.service.set_settings(true, true).expect("settings");
        host.authority
            .set_device_scopes(&phone.id, vec![])
            .expect("scopes");
        for (method, path, body) in endpoints() {
            let (status, reply) = host.send(Some(&phone), method.clone(), &path, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
            assert_eq!(reply["code"], "FORBIDDEN", "{method} {path}");
        }
        assert!(host.files().is_empty());
    }

    #[test]
    fn a_host_without_screen_control_says_so() {
        let authority = Arc::new(RemoteAccessAuthority::for_tests("files-test"));
        let access = Access {
            principal: Some(authority.verify_bearer("files-test").expect("principal")),
            authority: Some(authority),
            service: Some(DesktopService::for_tests(true, true)),
            manager: None,
        };
        assert!(access.check(true).is_ok());
        let refused = access.check(false).expect_err("unsupported");
        assert_eq!(refused.code, "SCREEN_UNSUPPORTED");
        assert_eq!(
            refused.into_response().status(),
            StatusCode::NOT_IMPLEMENTED
        );
    }

    #[tokio::test]
    async fn an_upload_resumes_from_the_reported_offset() {
        let host = Host::new();
        let phone = host.pair();
        let id = host.create(&phone, "../../notes.txt", 6).await;
        assert_eq!(host.put(&phone, &id, 0, "abc").await, at(3));
        assert_eq!(host.status(&phone, &id).await, at(3));
        assert_eq!(
            host.put(&phone, &id, 0, "abc").await,
            failure_at(StatusCode::CONFLICT, "OFFSET_MISMATCH", 3)
        );
        assert_eq!(
            host.complete(&phone, &id).await,
            failure_at(StatusCode::CONFLICT, "OFFSET_MISMATCH", 3)
        );
        assert_eq!(host.put(&phone, &id, 3, "def").await, at(6));
        assert_eq!(host.complete(&phone, &id).await, saved("notes.txt"));
        assert_eq!(host.files(), ["notes.txt"], "no part may stay behind");
        assert_eq!(host.read("notes.txt"), b"abcdef");
    }

    #[tokio::test]
    async fn an_interrupted_body_keeps_what_arrived() {
        let host = Host::new();
        let phone = host.pair();
        let id = host.create(&phone, "a.bin", 4).await;
        let pieces = [
            Ok(Bytes::from_static(b"ab")),
            Err(io::Error::from(io::ErrorKind::ConnectionReset)),
        ];
        let body = Body::from_stream(stream::iter(pieces));
        assert_eq!(
            host.put(&phone, &id, 0, body).await,
            failure_at(StatusCode::BAD_REQUEST, "UPLOAD_INTERRUPTED", 2)
        );
        assert_eq!(host.put(&phone, &id, 2, "cd").await, at(4));
    }

    #[tokio::test]
    async fn only_one_of_two_simultaneous_puts_is_written() {
        let host = Host::new();
        let phone = host.pair();
        let id = host.create(&phone, "a.bin", 4).await;
        let (a, b) = tokio::join!(
            host.put(&phone, &id, 0, "aaaa"),
            host.put(&phone, &id, 0, "bbbb")
        );
        let refused = failure_at(StatusCode::CONFLICT, "OFFSET_MISMATCH", 4);
        let written = fs::read(host.part(&id)).expect("part");
        if a == at(4) {
            assert_eq!((b, written), (refused, b"aaaa".to_vec()));
        } else {
            assert_eq!((a, b, written), (refused, at(4), b"bbbb".to_vec()));
        }
    }

    #[tokio::test]
    async fn sizes_are_limited_per_file_and_per_request() {
        let host = Host::new();
        let phone = host.pair();
        assert_eq!(
            host.try_create(&phone, "a.bin", MAX_FILE_BYTES + 1).await,
            failure(StatusCode::PAYLOAD_TOO_LARGE, "PAYLOAD_TOO_LARGE")
        );
        let id = host.create(&phone, "a.bin", CHUNK_BYTES as u64 + 1).await;
        assert_eq!(
            host.put(&phone, &id, 0, vec![0; CHUNK_BYTES + 1]).await,
            failure_at(StatusCode::PAYLOAD_TOO_LARGE, "PAYLOAD_TOO_LARGE", 0)
        );
        let full = CHUNK_BYTES as u64;
        assert_eq!(
            host.put(&phone, &id, 0, vec![0; CHUNK_BYTES]).await,
            at(full)
        );
        assert_eq!(
            host.put(&phone, &id, full, "xy").await,
            failure_at(StatusCode::PAYLOAD_TOO_LARGE, "PAYLOAD_TOO_LARGE", full)
        );
    }

    #[tokio::test]
    async fn a_taken_name_is_numbered_and_never_replaced() {
        let host = Host::new();
        let phone = host.pair();
        for (existing, name, expected) in [
            ("report.txt", "report.txt", "report (1).txt"),
            ("README", "README", "README (1)"),
        ] {
            fs::write(host.dir.path().join(existing), b"old").expect("existing");
            let id = host.create(&phone, name, 3).await;
            assert_eq!(host.put(&phone, &id, 0, "new").await, at(3));
            assert_eq!(host.complete(&phone, &id).await, saved(expected));
            assert_eq!(host.read(existing), b"old");
            assert_eq!(host.read(expected), b"new");
            assert!(!host.part(&id).exists());
        }
    }

    #[tokio::test]
    async fn path_receipt_is_opt_in_owner_only_and_uses_the_collision_safe_name() {
        let host = Host::new();
        let (phone, other) = (host.pair(), host.pair());
        let id = host.create(&phone, "a b.txt", 1).await;
        assert_eq!(host.put(&phone, &id, 0, "1").await, at(1));
        assert_eq!(host.complete(&phone, &id).await, saved("a b.txt"));
        let id = host.create(&phone, "a b.txt", 1).await;
        assert_eq!(host.put(&phone, &id, 0, "2").await, at(1));
        let path = format!("{ROOT}/{id}/complete?includePath=true");
        for _ in 0..2 {
            let reply = host.send(Some(&phone), Method::POST, &path, "").await;
            assert_eq!(
                reply,
                (
                    StatusCode::OK,
                    json!({"fileName":"a b (1).txt", "filePath":host.dir.path().join("a b (1).txt")})
                )
            );
        }
        assert_eq!(host.complete(&phone, &id).await, saved("a b (1).txt"));
        assert_eq!(
            host.send(Some(&other), Method::POST, &path, "").await,
            failure(StatusCode::NOT_FOUND, "UPLOAD_NOT_FOUND")
        );
    }

    #[tokio::test]
    async fn a_repeated_complete_reports_the_same_file_for_ten_minutes() {
        let host = Host::new();
        let (phone, other) = (host.pair(), host.pair());
        let id = host.create(&phone, "a.txt", 1).await;
        assert_eq!(host.put(&phone, &id, 0, "x").await, at(1));
        let (first, second) = tokio::join!(host.complete(&phone, &id), host.complete(&phone, &id));
        assert_eq!((first, second), (saved("a.txt"), saved("a.txt")));
        assert_eq!(host.files(), ["a.txt"]);

        let missing = failure(StatusCode::NOT_FOUND, "UPLOAD_NOT_FOUND");
        assert_eq!(host.complete(&other, &id).await, missing);
        host.advance(COMPLETED_MAX_AGE);
        assert_eq!(host.complete(&phone, &id).await, saved("a.txt"));
        host.advance(Duration::from_secs(1));
        assert_eq!(host.complete(&phone, &id).await, missing);
    }

    #[tokio::test]
    async fn an_upload_is_only_visible_to_its_device() {
        let host = Host::new();
        let (phone, other) = (host.pair(), host.pair());
        let id = host.create(&phone, "a.txt", 1).await;
        let missing = failure(StatusCode::NOT_FOUND, "UPLOAD_NOT_FOUND");
        assert_eq!(host.status(&other, &id).await, missing);
        assert_eq!(host.put(&other, &id, 0, "x").await, missing);
        assert_eq!(host.complete(&other, &id).await, missing);
        assert_eq!(host.delete(&other, &id).await, missing);
        assert!(host.part(&id).exists());

        let (status, _) = host.delete(&phone, &id).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(host.files().is_empty());
        assert_eq!(host.status(&phone, &id).await, missing);
    }

    #[tokio::test]
    async fn abandoned_uploads_do_not_lock_the_device_out() {
        let host = Host::new();
        let (phone, other) = (host.pair(), host.pair());
        for _ in 0..MAX_UPLOADS_PER_DEVICE {
            host.create(&phone, "a.txt", 1).await;
        }
        assert_eq!(
            host.try_create(&phone, "a.txt", 1).await,
            failure(StatusCode::TOO_MANY_REQUESTS, "TOO_MANY_UPLOADS")
        );
        host.create(&other, "b.txt", 1).await;

        host.advance(RECLAIM_AFTER + Duration::from_secs(1));
        host.create(&phone, "a.txt", 1).await;
        let count = host.files().len();
        assert_eq!(count, MAX_UPLOADS_PER_DEVICE + 1, "one part is replaced");
    }

    #[tokio::test]
    async fn a_new_upload_clears_only_expired_parts_of_this_feature() {
        let host = Host::new();
        let phone = host.pair();
        let abandoned = host.create(&phone, "a.txt", 1).await;
        let leftover = Uuid::new_v4().to_string();
        fs::write(host.part(&leftover), b"x").expect("part of an earlier run");
        let foreign = [
            format!("{PART_PREFIX}not-an-id{PART_SUFFIX}"),
            ".other-upload.part".to_string(),
        ];
        for name in &foreign {
            fs::write(host.dir.path().join(name), b"x").expect("foreign file");
        }
        host.create(&phone, "b.txt", 1).await;
        assert!(host.part(&leftover).exists(), "too early");

        host.advance(PART_MAX_AGE + Duration::from_secs(1));
        host.create(&phone, "c.txt", 1).await;
        assert_eq!(host.files().len(), foreign.len() + 1);
        for name in &foreign {
            assert!(host.dir.path().join(name).exists(), "{name}");
        }
        assert_eq!(
            host.status(&phone, &abandoned).await,
            failure(StatusCode::NOT_FOUND, "UPLOAD_NOT_FOUND")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_are_never_followed() {
        use std::os::unix::fs::symlink;
        let host = Host::new();
        let phone = host.pair();
        let outside = tempdir().expect("outside");
        let secret = outside.path().join("secret");
        fs::write(&secret, b"secret").expect("secret");

        let id = host.create(&phone, "a.txt", 7).await;
        fs::remove_file(host.part(&id)).expect("part");
        symlink(&secret, host.part(&id)).expect("link");
        let missing = failure(StatusCode::NOT_FOUND, "UPLOAD_NOT_FOUND");
        assert_eq!(host.put(&phone, &id, 6, "x").await, missing);
        assert_eq!(host.complete(&phone, &id).await, missing);

        // Even a link that leads nowhere counts as a taken name.
        let nowhere = outside.path().join("nowhere");
        symlink(&nowhere, host.dir.path().join("b.txt")).expect("link");
        let id = host.create(&phone, "b.txt", 1).await;
        assert_eq!(host.put(&phone, &id, 0, "x").await, at(1));
        assert_eq!(host.complete(&phone, &id).await, saved("b (1).txt"));
        assert!(!nowhere.exists());
        assert_eq!(fs::read(&secret).expect("secret"), b"secret");
    }

    #[tokio::test]
    async fn losing_access_during_a_put_stops_before_the_next_piece() {
        for revoke in [true, false] {
            let host = Host::new();
            let phone = host.pair();
            let id = host.create(&phone, "a.bin", 2).await;
            let (body, first, resume) = paused_body();
            let (reply, ()) = tokio::join!(host.put(&phone, &id, 0, body), async {
                first.await.expect("first piece");
                if revoke {
                    host.authority
                        .set_device_scopes(&phone.id, vec![])
                        .expect("scopes");
                } else {
                    host.service.set_settings(true, false).expect("settings");
                }
                resume.send(()).expect("body still open");
            });
            let code = if revoke {
                "FORBIDDEN"
            } else {
                "CONTROL_DISABLED"
            };
            assert_eq!(reply, failure_at(StatusCode::FORBIDDEN, code, 1));
            assert_eq!(fs::read(host.part(&id)).expect("part"), b"a");
        }
    }

    #[tokio::test]
    async fn logs_carry_real_numbers_and_no_file_names() {
        let host = Host::new();
        let phone = host.pair();
        let logs = test_tracing::lock().await;
        let id = host.create(&phone, "private-name.txt", 2).await;
        let (body, first, resume) = paused_body();
        let (reply, ()) = tokio::join!(host.put(&phone, &id, 0, body), async {
            first.await.expect("first piece");
            tokio::time::sleep(Duration::from_millis(40)).await;
            resume.send(()).expect("body still open");
        });
        assert_eq!(reply, at(2));
        assert_eq!(host.complete(&phone, &id).await, saved("private-name.txt"));

        // Other tests may log at the same time, so look for matching lines.
        let lines = test_tracing::messages_for(logs.id(), LOG_TARGET);
        let slow_put = lines.iter().any(|line| {
            line.strip_prefix("operation=put stable_code=OK elapsed_ms=")
                .and_then(|rest| rest.strip_suffix(" bytes=2"))
                .and_then(|elapsed| elapsed.parse::<u64>().ok())
                .is_some_and(|elapsed| elapsed >= 40)
        });
        assert!(slow_put, "{lines:?}");
        for operation in ["create", "complete"] {
            let prefix = format!("operation={operation} stable_code=OK ");
            let logged = lines
                .iter()
                .any(|line| line.starts_with(&prefix) && line.ends_with(" bytes=2"));
            assert!(logged, "{operation}: {lines:?}");
        }
        assert!(!lines.iter().any(|line| line.contains("private-name")));
    }
}
