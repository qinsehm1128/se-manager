//! Authenticated remote desktop transport. Pixels and input text never enter logs.
use std::{
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use axum::{
    body::Body,
    extract::{
        ws::{CloseFrame, Message, WebSocket},
        ConnectInfo, Extension, Query, WebSocketUpgrade,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{pin::Pin, task::Poll};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::{
    auth::{RemoteAccessAuthority, RemoteAuthError, RemotePrincipal},
    desktop_caps::{self, Capabilities},
    quic_bridge::{desktop_carrier_context, DesktopCarrierContext},
    upgraded_connections::{UpgradedConnectionKind, UpgradedConnectionTicket},
};
use crate::{
    remote::{
        desktop::{DesktopService, DesktopSettingsUpdate, MediaConsent},
        desktop_disconnect_policy::{self, DisconnectPolicy, DisconnectPolicyMode},
        wake_target::discover_wake_target,
    },
    screen::{
        self,
        clipboard_follow::{clipboard_backend, ClipboardFollow},
        host_state, image_clipboard,
        macos_actions::{self, SystemKey},
        AudioStatus, CaptureOptions, ImageFormat, InputController, Modifiers, MouseButton,
        StreamCodec, StreamConfig, StreamEvent, StreamReceiver, StreamSession,
    },
};

#[cfg(test)]
use crate::screen::clipboard_follow::set_test_clipboard;

const VIDEO_QUEUE: usize = 4;
/// Slots video never takes, so a congested link delays control messages and
/// heartbeats instead of ending the session.
const CONTROL_RESERVE: usize = 32;
const HEARTBEAT: Duration = Duration::from_secs(10);
/// Unanswered heartbeats after which the client counts as lost (~50 s).
const MAX_UNANSWERED_HEARTBEATS: u32 = 4;
/// Time an older session gets to answer once its device opens a new one.
const SUPERSEDED_PROBE: Duration = Duration::from_secs(5);
/// Picture repair the transport asks for on the client's behalf.
pub(crate) const RECOVER_REQUEST: &str = r#"{"type":"recover","fromSeq":0}"#;
static NEXT_VIEWER: AtomicU64 = AtomicU64::new(1);

/// Live desktop loss rate in permille (0..=1000), updated from client `stats`
/// reports and host queue drops. The QUIC transport reads it to toggle FEC
/// without depending on any streaming internals.
static DESKTOP_LOSS_PERMILLE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Live loss rate for transport FEC. Reset to 0 when a stream starts/stops.
pub(crate) fn current_loss_permille() -> u32 {
    DESKTOP_LOSS_PERMILLE.load(Ordering::Relaxed)
}

fn record_desktop_loss_permille(value: u32) {
    DESKTOP_LOSS_PERMILLE.store(value.min(1000), Ordering::Relaxed);
}

type DesktopResult<T> = Result<T, &'static str>;

/// Test-only capture override: the transport start path runs on the test
/// thread (current-thread runtime), so a thread-local fake capture lets the
/// wire negotiation be exercised without screen-recording permission.
#[cfg(test)]
type TestCapture =
    Box<dyn FnMut(&str, u32) -> Result<image::RgbaImage, screen::ScreenError> + Send + 'static>;

#[cfg(test)]
thread_local! {
    static TEST_CAPTURE: std::cell::RefCell<Option<TestCapture>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn set_test_capture(capture: TestCapture) {
    TEST_CAPTURE.with(|slot| *slot.borrow_mut() = Some(capture));
}

/// Starts a capture session, honoring the test-only fake capture if installed.
fn start_session(
    config: StreamConfig,
) -> Result<(StreamSession, StreamReceiver), screen::ScreenError> {
    #[cfg(test)]
    if let Some(capture) = TEST_CAPTURE.with(|slot| slot.borrow_mut().take()) {
        return StreamSession::start_with_capture(config, capture);
    }
    StreamSession::start(config)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AccessFailure {
    code: &'static str,
    capability: &'static str,
}
impl AccessFailure {
    fn new(code: &'static str, capability: &'static str) -> Self {
        Self { code, capability }
    }
}

fn error_body(code: &'static str, capability: Option<&'static str>, websocket: bool) -> Value {
    let mut value = json!({"code":code});
    if websocket {
        value["type"] = json!("error");
    } else {
        value["error"] = json!(code);
    }
    if let Some(capability) = capability {
        value["capability"] = json!(capability);
    }
    value
}
fn error(code: &'static str) -> Response {
    error_with_capability(code, None)
}
fn access_error(failure: AccessFailure) -> Response {
    error_with_capability(failure.code, Some(failure.capability))
}
fn error_with_capability(code: &'static str, capability: Option<&'static str>) -> Response {
    let status = match code {
        "UNAUTHORIZED" | "DEVICE_REVOKED" => StatusCode::UNAUTHORIZED,
        "DISPLAY_NOT_FOUND" => StatusCode::NOT_FOUND,
        "SCREEN_UNSUPPORTED" => StatusCode::NOT_IMPLEMENTED,
        "CAPTURE_FAILED" | "INPUT_FAILED" => StatusCode::INTERNAL_SERVER_ERROR,
        "INVALID_REQUEST" => StatusCode::BAD_REQUEST,
        _ => StatusCode::FORBIDDEN,
    };
    (status, Json(error_body(code, capability, false))).into_response()
}

fn gate(supported: bool, view: bool, control: bool, input: bool) -> DesktopResult<()> {
    if !supported {
        return Err("SCREEN_UNSUPPORTED");
    }
    if !view {
        return Err("DESKTOP_DISABLED");
    }
    if input && !control {
        return Err("CONTROL_DISABLED");
    }
    Ok(())
}

fn authorize(
    authority: &RemoteAccessAuthority,
    principal: &RemotePrincipal,
    service: &DesktopService,
    input: bool,
) -> Result<(), AccessFailure> {
    authorize_for_state(authority, principal, service, input, screen::supported())
}

fn authorize_for_state(
    authority: &RemoteAccessAuthority,
    principal: &RemotePrincipal,
    service: &DesktopService,
    input: bool,
    supported: bool,
) -> Result<(), AccessFailure> {
    authority
        .require_scope(principal, "screen.view")
        .map_err(|e| AccessFailure::new(e.code(), "screen.view"))?;
    if input {
        authority
            .require_scope(principal, "screen.control")
            .map_err(|e| AccessFailure::new(e.code(), "screen.control"))?;
    }
    gate(
        supported,
        service.view_enabled(),
        service.control_enabled(),
        input,
    )
    .map_err(|code| {
        AccessFailure::new(
            code,
            if code == "CONTROL_DISABLED" {
                "screen.control"
            } else {
                "screen.view"
            },
        )
    })
}

pub(crate) async fn info(
    Extension(authority): Extension<Arc<RemoteAccessAuthority>>,
    Extension(principal): Extension<RemotePrincipal>,
    service: Option<Extension<Arc<DesktopService>>>,
    carrier: Option<Extension<DesktopCarrierContext>>,
    headers: HeaderMap,
) -> Response {
    let service = service.map_or_else(DesktopService::global, |Extension(s)| s);
    if let Err(e) = authority.require_scope(&principal, "screen.view") {
        return access_error(AccessFailure::new(e.code(), "screen.view"));
    }
    // Unsupported info is deliberately discoverable; no native display API is called on Linux.
    if screen::supported() && !service.view_enabled() {
        return error("DESKTOP_DISABLED");
    }
    let host = host_state::snapshot();
    let settings = service.settings();
    // Explicit projection: local-only consent is not public Desktop information.
    let mut value = json!({
        "supported":settings.supported || (host.blocks_frames() && service.view_enabled()),
        "viewEnabled":settings.view_enabled,
        "controlEnabled":settings.control_enabled,
        "permissions":settings.permissions,
        "desktopCapsVersion":desktop_caps::VERSION,
        "hostState":host,
    });
    if service.view_enabled()
        && !principal.is_legacy()
        && service.opt_ins().allow_wake_on_lan
        && desktop_carrier_context(carrier, None, &headers)
            .is_some_and(|carrier| !carrier.is_relayed())
    {
        if let Some(target) = discover_wake_target() {
            value["wakeTarget"] = json!(target);
        }
    }
    let displays = if screen::supported() {
        match screen::list_displays_async().await {
            Ok(v) => v,
            Err(screen::ScreenError::ScreenPermissionRequired) => vec![],
            Err(e) => return error(e.code()),
        }
    } else {
        vec![]
    };
    // Seams are additive: clients that do not know `displayTopology` keep the
    // flat `displays` list and stay on the per-display pointer model.
    value["displayTopology"] = json!(screen::Topology::new(displays.iter().cloned()).links());
    value["displays"] = json!(displays);
    // `codecs` is additive: old clients ignore it, new clients only send
    // `codec`/`bitrate` when `h264` is listed. Probed once and cached.
    value["codecs"] = json!(screen::available_codecs());
    // `streamFeatures` is additive too: it tells a new client that this host
    // accepts `start.features`, so the very first stream can negotiate them
    // (an old host rejects unknown `start` keys). `meta.features` remains the
    // per-stream answer.
    value["streamFeatures"] = json!(host_stream_features());
    let mut response = Json(value).into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

/// Optional stream features this host can offer on some codec right now.
fn host_stream_features() -> Vec<&'static str> {
    let mut features = Vec::new();
    if screen::ltr_supported(screen::VideoCodec::H264)
        || screen::ltr_supported(screen::VideoCodec::Hevc)
    {
        features.push("ltr");
    }
    features.push("delayAbr");
    // Info-only advertisement: clients must never send this in `start.features`.
    features.push("clarityV1");
    features
}

#[derive(Deserialize)]
pub struct ScreenshotQuery {
    display: String,
    format: Option<String>,
    quality: Option<u8>,
    x: Option<String>,
    y: Option<String>,
    w: Option<String>,
    h: Option<String>,
}

enum ScreenshotRequest {
    Default(ImageFormat),
    Detail(screen::DetailRegion),
}

fn parse_screenshot_request(query: &ScreenshotQuery) -> Result<ScreenshotRequest, &'static str> {
    match query.format.as_deref().unwrap_or("jpeg") {
        "jpeg" => Ok(ScreenshotRequest::Default(ImageFormat::Jpeg {
            quality: query.quality.unwrap_or(80).clamp(1, 100),
        })),
        "png" => Ok(ScreenshotRequest::Default(ImageFormat::Png)),
        "detail" => {
            let parse =
                |value: &Option<String>| value.as_deref().and_then(|raw| raw.parse::<f64>().ok());
            let (Some(x), Some(y), Some(w), Some(h)) = (
                parse(&query.x),
                parse(&query.y),
                parse(&query.w),
                parse(&query.h),
            ) else {
                return Err("INVALID_REQUEST");
            };
            screen::DetailRegion::new(x, y, w, h)
                .map(ScreenshotRequest::Detail)
                .ok_or("INVALID_REQUEST")
        }
        _ => Err("INVALID_REQUEST"),
    }
}

/// Native-region screenshots capture the full display, so bound how many can
/// run at once. The permit moves into the blocking task: a timed-out or
/// cancelled request cannot release capacity while capture is still running.
const DETAIL_CONCURRENCY: usize = 2;
const DETAIL_TIMEOUT: Duration = Duration::from_secs(8);
static DETAIL_WORK: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(DETAIL_CONCURRENCY);

async fn capture_detail_limited(
    display_id: String,
    region: screen::DetailRegion,
) -> Result<screen::EncodedImage, screen::ScreenError> {
    let permit = DETAIL_WORK
        .acquire()
        .await
        .map_err(|_| screen::ScreenError::CaptureFailed("detail worker closed".into()))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        screen::capture_detail(&display_id, region)
    })
    .await
    .map_err(|e| screen::ScreenError::CaptureFailed(format!("detail worker: {e}")))?
}

async fn capture_screenshot(
    display: String,
    request: ScreenshotRequest,
) -> Result<screen::EncodedImage, screen::ScreenError> {
    match request {
        ScreenshotRequest::Default(format) => {
            screen::capture_async(
                display,
                CaptureOptions {
                    format,
                    ..Default::default()
                },
            )
            .await
        }
        ScreenshotRequest::Detail(region) => {
            match tokio::time::timeout(DETAIL_TIMEOUT, capture_detail_limited(display, region))
                .await
            {
                Ok(result) => result,
                Err(_) => Err(screen::ScreenError::CaptureFailed(
                    "detail capture timed out".into(),
                )),
            }
        }
    }
}

pub async fn screenshot(
    Extension(authority): Extension<Arc<RemoteAccessAuthority>>,
    Extension(principal): Extension<RemotePrincipal>,
    service: Option<Extension<Arc<DesktopService>>>,
    Query(query): Query<ScreenshotQuery>,
) -> Response {
    let service = service.map_or_else(DesktopService::global, |Extension(service)| service);
    if let Err(failure) = authorize(&authority, &principal, &service, false) {
        return access_error(failure);
    }
    if host_blocks_capture(host_state::snapshot()) {
        log::info!(
            "operation=desktop_screenshot stable_code=SCREEN_UNSUPPORTED reason=host_unavailable"
        );
        return access_error(AccessFailure::new("SCREEN_UNSUPPORTED", "screen.view"));
    }
    let request = match parse_screenshot_request(&query) {
        Ok(request) => request,
        Err(code) => return error(code),
    };
    let id = NEXT_VIEWER.fetch_add(1, Ordering::Relaxed);
    let mut stop = service.subscribe_stop();
    service.viewer_started(id, query.display.clone());
    let result = tokio::select! {
        biased;
        _ = stop.recv() => Err(screen::ScreenError::CaptureFailed("desktop stopped".into())),
        result = capture_screenshot(query.display.clone(), request) => result,
    };
    service.viewer_stopped(id);
    // Do not deliver a capture that raced desktop consent or device revocation.
    let result = authorize(&authority, &principal, &service, false).and_then(|_| {
        if host_blocks_capture(host_state::snapshot()) {
            return Err(AccessFailure::new("SCREEN_UNSUPPORTED", "screen.view"));
        }
        result.map_err(|e| AccessFailure::new(e.code(), "screen.view"))
    });
    let code = result.as_ref().map(|_| "OK").unwrap_or_else(|e| e.code);
    log::info!("operation=desktop_screenshot stable_code={code}");
    match result {
        Ok(image) => Response::builder()
            .header("content-type", image.mime)
            .header("cache-control", "no-store")
            .body(Body::from(image.bytes))
            .unwrap()
            .into_response(),
        Err(failure) => access_error(failure),
    }
}

// Defense in depth: a paired device cannot grant itself consent, even via loopback.
fn require_desktop_operator(
    principal: Option<Extension<RemotePrincipal>>,
    ingress: Option<Extension<super::auth::IngressProvenance>>,
    peer: SocketAddr,
) -> DesktopResult<()> {
    let Some(Extension(principal)) = principal else {
        return Err("UNAUTHORIZED");
    };
    if !peer.ip().is_loopback()
        || !principal.is_legacy()
        || !matches!(
            ingress,
            Some(Extension(super::auth::IngressProvenance::LocalOperator))
        )
    {
        return Err("FORBIDDEN");
    }
    Ok(())
}
// These routes are classified LocalOperator, never remotely callable even with a paired token.
pub async fn get_settings(
    principal: Option<Extension<RemotePrincipal>>,
    ingress: Option<Extension<super::auth::IngressProvenance>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> Response {
    if let Err(code) = require_desktop_operator(principal, ingress, peer) {
        return error(code);
    }
    Json(DesktopService::global().settings()).into_response()
}
pub async fn set_settings(
    principal: Option<Extension<RemotePrincipal>>,
    ingress: Option<Extension<super::auth::IngressProvenance>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(body): Json<DesktopSettingsUpdate>,
) -> Response {
    if let Err(code) = require_desktop_operator(principal, ingress, peer) {
        return error(code);
    }
    match DesktopService::global().update_settings(body) {
        Ok(settings) => Json(settings).into_response(),
        Err(code) if code == "SCREEN_UNSUPPORTED" => error("SCREEN_UNSUPPORTED"),
        Err(_) => error("SETTINGS_FAILED"),
    }
}
pub async fn emergency_stop(
    principal: Option<Extension<RemotePrincipal>>,
    ingress: Option<Extension<super::auth::IngressProvenance>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> Response {
    if let Err(code) = require_desktop_operator(principal, ingress, peer) {
        return error(code);
    }
    match DesktopService::global().emergency_stop() {
        Ok(()) => Json(json!({"ok":true})).into_response(),
        Err(_) => error("SETTINGS_FAILED"),
    }
}

pub(crate) async fn stream(
    Extension(authority): Extension<Arc<RemoteAccessAuthority>>,
    registry: Option<Extension<Arc<super::upgraded_connections::UpgradedConnectionRegistry>>>,
    service: Option<Extension<Arc<DesktopService>>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    carrier: Option<Extension<DesktopCarrierContext>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let principal = match upgrade_principal(&authority, peer.ip(), &headers) {
        Ok(v) => v,
        Err(e) => return access_error(AccessFailure::new(e.code(), "screen.view")),
    };
    let registry = registry.map_or_else(
        super::upgraded_connections::UpgradedConnectionRegistry::global,
        |Extension(r)| r,
    );
    let service = service.map_or_else(DesktopService::global, |Extension(s)| s);
    let carrier = desktop_carrier_context(carrier, Some(Extension(ConnectInfo(peer))), &headers);
    // Tungstenite limits are fixed at upgrade. v1 clipboard requires the
    // larger bound; below we preserve the legacy application limit until
    // negotiation, without parsing a legacy message above that limit.
    ws.max_message_size(image_clipboard::MAX_PNG_ENCODED + 16 * 1024)
        .on_upgrade(move |socket| async move {
            let ticket = match &principal {
                Some(p) => registry.admit_device(UpgradedConnectionKind::Desktop, p.device_id()),
                None => registry.admit(UpgradedConnectionKind::Desktop),
            };
            if let Some(ticket) = ticket {
                run_with_input(
                    socket,
                    authority,
                    principal,
                    peer.ip(),
                    ticket,
                    service,
                    None,
                    carrier,
                )
                .await;
            }
        })
        .into_response()
}
fn upgrade_principal(
    authority: &RemoteAccessAuthority,
    peer: IpAddr,
    headers: &HeaderMap,
) -> Result<Option<RemotePrincipal>, RemoteAuthError> {
    authority.verify_origin(headers.get(axum::http::header::ORIGIN))?;
    let Some(header) = headers.get(axum::http::header::AUTHORIZATION) else {
        return Ok(None);
    };
    let token = header
        .to_str()
        .ok()
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or(RemoteAuthError::InvalidCredential)?;
    let principal = authority.verify_bearer_for_peer(token, peer)?;
    authority.require_scope(&principal, "screen.view")?;
    Ok(Some(principal))
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ClientMessage {
    Authenticate {
        #[serde(default)]
        id: Option<String>,
        payload: AuthPayload,
    },
    DesktopCapabilities {
        #[serde(rename = "requestId")]
        request_id: String,
        version: u32,
        capabilities: Capabilities,
    },
    SetVisibility {
        visible: bool,
    },
    SystemKey {
        #[serde(rename = "requestId")]
        request_id: String,
        key: SystemKey,
    },
    DictationText {
        #[serde(rename = "requestId")]
        request_id: String,
        text: String,
    },
    SetDisconnectPolicy {
        #[serde(rename = "requestId")]
        request_id: String,
        mode: String,
    },
    DesktopUnlock {
        #[serde(rename = "requestId")]
        request_id: String,
        #[serde(rename = "lockRevision")]
        _lock_revision: u64,
        #[serde(rename = "password", deserialize_with = "discard_password")]
        _password: (),
    },
    CopyImageToClipboard {
        #[serde(rename = "requestId")]
        request_id: String,
        #[serde(rename = "pngBase64")]
        png_base64: String,
    },
    /// T14: start/stop system audio. Only honoured when `audioCodecs` was
    /// negotiated (datagram carrier) and the local `allowAudio` opt-in is on.
    SetAudio {
        #[serde(rename = "requestId")]
        request_id: String,
        enabled: bool,
    },
    /// T15: create/switch/release the virtual display lease.
    SetVirtualDisplay {
        #[serde(rename = "requestId")]
        request_id: String,
        mode: String,
        #[serde(rename = "viewportWidthPt")]
        viewport_width_pt: Option<u32>,
        #[serde(rename = "viewportHeightPt")]
        viewport_height_pt: Option<u32>,
        #[serde(rename = "moveWindows")]
        move_windows: bool,
    },
    Start {
        display: String,
        fps: Option<u32>,
        #[serde(rename = "maxWidth")]
        max_width: Option<u32>,
        quality: Option<u8>,
        /// Frozen P1 protocol: `"h264"` or `"jpeg"`, default JPEG.
        codec: Option<StreamCodec>,
        /// H.264 average bitrate in kbps (500..=20000, default 4000).
        bitrate: Option<u32>,
        /// Client-declared optional features (`"ltr"`, `"delayAbr"`). Absent
        /// on old iOS, which then gets exactly the pre-feature behaviour.
        #[serde(default)]
        features: Vec<String>,
    },
    SwitchDisplay {
        display: String,
    },
    Keyframe,
    Stop,
    Pointer {
        display: String,
        u: f64,
        v: f64,
    },
    Button {
        button: MouseButton,
        down: bool,
        #[serde(default)]
        display: Option<String>,
        #[serde(default)]
        u: Option<f64>,
        #[serde(default)]
        v: Option<f64>,
        #[serde(default)]
        modifiers: Modifiers,
    },
    Click {
        display: String,
        button: MouseButton,
        count: u8,
        #[serde(default)]
        u: Option<f64>,
        #[serde(default)]
        v: Option<f64>,
        #[serde(default)]
        modifiers: Modifiers,
    },
    Scroll {
        display: String,
        dx: i32,
        dy: i32,
        #[serde(default)]
        unit: Option<ScrollUnit>,
        #[serde(default)]
        modifiers: Modifiers,
    },
    Key {
        code: String,
        down: bool,
        #[serde(default)]
        modifiers: Modifiers,
        #[serde(default)]
        physical: bool,
    },
    Modifiers {
        modifiers: Modifiers,
    },
    Text {
        text: String,
    },
    ClipboardSet {
        text: String,
    },
    ClipboardGet,
    Reconfigure {
        fps: Option<u32>,
        #[serde(rename = "maxWidth")]
        max_width: Option<u32>,
        bitrate: Option<u32>,
        quality: Option<u32>,
    },
    /// Client reception report for closed-loop ABR. View-only: a viewer that
    /// cannot control the desktop still reports loss so the host can adapt.
    Stats {
        #[serde(rename = "ackedSeq")]
        acked_seq: u32,
        #[serde(rename = "lostFrames")]
        lost_frames: u32,
        #[serde(rename = "receivedFrames")]
        received_frames: u32,
        #[serde(rename = "jitterMs")]
        jitter_ms: u32,
        #[serde(rename = "rttMs")]
        rtt_ms: u32,
        /// Long-term-reference tokens the client decoded and now holds. Only
        /// meaningful after `meta.features` listed `ltr`.
        #[serde(default, rename = "ltrAcks")]
        ltr_acks: Option<Vec<u64>>,
        /// Queuing-delay estimate in ms; only after `delayAbr` was negotiated.
        #[serde(default, rename = "queueMs")]
        queue_ms: Option<u32>,
        /// Delay trend (ms per 4 frames); only after `delayAbr` was negotiated.
        #[serde(default, rename = "trendMs")]
        trend_ms: Option<i32>,
    },
    /// Client lost picture continuity after `fromSeq` and asks for an LTR
    /// refresh. Same permission as `stats`; the wire key is camelCase.
    Recover {
        #[serde(rename = "fromSeq")]
        _from_seq: u64,
    },
}

fn discard_password<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    // Consume a string without retaining a second owned password.
    struct Password;
    impl serde::de::Visitor<'_> for Password {
        type Value = ();
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a password string")
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<(), E> {
            Ok(())
        }
    }
    deserializer.deserialize_str(Password)
}

/// Server-initiated text messages that are not tied to a request id.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ServerMessage {
    ClipboardSync { text: String },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum ScrollUnit {
    Wheel,
    Pixel,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthPayload {
    token: String,
}
impl ClientMessage {
    fn versioned_action(&self) -> bool {
        matches!(
            self,
            Self::SetVisibility { .. }
                | Self::SystemKey { .. }
                | Self::DictationText { .. }
                | Self::SetDisconnectPolicy { .. }
                | Self::DesktopUnlock { .. }
                | Self::CopyImageToClipboard { .. }
                | Self::SetAudio { .. }
                | Self::SetVirtualDisplay { .. }
        )
    }

    fn input(&self) -> bool {
        matches!(
            self,
            Self::Pointer { .. }
                | Self::Button { .. }
                | Self::Click { .. }
                | Self::Scroll { .. }
                | Self::Key { .. }
                | Self::Text { .. }
                | Self::ClipboardSet { .. }
                | Self::ClipboardGet
                | Self::Modifiers { .. }
        )
    }

    fn requires_input_v2(&self) -> bool {
        match self {
            Self::Button {
                display,
                u,
                v,
                modifiers,
                ..
            } => {
                display.is_some()
                    || u.is_some()
                    || v.is_some()
                    || *modifiers != Modifiers::default()
            }
            Self::Click {
                u, v, modifiers, ..
            } => u.is_some() || v.is_some() || *modifiers != Modifiers::default(),
            Self::Scroll {
                unit, modifiers, ..
            } => unit.is_some() || *modifiers != Modifiers::default(),
            Self::Key { physical, .. } => *physical,
            Self::Modifiers { .. } => true,
            _ => false,
        }
    }
}

struct LiveStream {
    session: StreamSession,
    receiver: StreamReceiver,
    display: String,
    /// Negotiated `meta.features` for this stream; every later meta echoes it.
    features: Vec<&'static str>,
    cursor_epoch: u32,
    cursor_seq: u32,
    cursor_datagram_seq: u32,
    cursor_gate: screen::cursor::CursorGate,
    meta: Value,
}
fn next_cursor_epoch() -> u32 {
    static EPOCH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    EPOCH.fetch_add(1, Ordering::Relaxed)
}

impl LiveStream {
    fn reset_cursor(&mut self) {
        self.cursor_epoch = next_cursor_epoch();
        self.cursor_seq = 0;
        self.cursor_datagram_seq = 0;
        self.cursor_gate = screen::cursor::CursorGate::default();
    }
}

impl Drop for LiveStream {
    fn drop(&mut self) {
        self.session.stop();
    }
}

fn stream_meta(live: &LiveStream, caps: &Capabilities) -> Value {
    let mut meta = live.meta.clone();
    // Both cursor modes key on the same epoch so a client switching between the
    // reliable sample and the 0x17 datagram can drop stale updates.
    if caps.reliable_cursor() || caps.separate_cursor() {
        meta["cursorEpoch"] = json!(live.cursor_epoch);
    }
    meta
}

/// Builds the `audio_state` event of the frozen contract.
fn audio_state(request_id: Option<&str>, enabled: bool, epoch: u32, code: Option<&str>) -> Value {
    let mut event = json!({
        "type": "audio_state",
        "enabled": enabled,
        "epoch": epoch,
        "codec": screen::audio::CODEC,
        "sampleRate": screen::audio::SAMPLE_RATE,
        "channels": screen::audio::CHANNELS,
        "frameSamples": screen::audio::FRAME_SAMPLES,
    });
    if let Some(request_id) = request_id {
        event["requestId"] = json!(request_id);
    }
    if let Some(code) = code {
        event["code"] = json!(code);
    }
    event
}

/// Builds the `virtual_display_state` event of the frozen contract.
fn virtual_display_state(
    request_id: Option<&str>,
    status: &str,
    code: Option<&str>,
    lease: Option<(u32, u32, u32)>,
) -> Value {
    let mut event = json!({"type": "virtual_display_state", "status": status});
    if let Some(request_id) = request_id {
        event["requestId"] = json!(request_id);
    }
    if let Some((display_id, width, height)) = lease {
        event["displayId"] = json!(display_id.to_string());
        event["width"] = json!(width);
        event["height"] = json!(height);
    }
    if let Some(code) = code {
        event["code"] = json!(code);
    }
    event
}

/// Outcome of moving the live stream onto another display.
enum SwitchOutcome {
    /// Switched and queued the refreshed `meta`.
    Switched,
    /// The display exists but the stream refused it (stable code).
    Failed(&'static str),
    /// The socket closed while switching.
    Closed,
}

/// Moves the live stream to `target` through the existing display-switch path:
/// `StreamSession::switch_display` (which reopens SCK on the new CGDirectDisplayID),
/// rebinds the input controller, bumps the cursor epoch and republishes `meta`.
async fn switch_live_display(
    live: &mut LiveStream,
    target: &str,
    input: &mut Option<InputController>,
    tx: &mpsc::Sender<Outbound>,
    authority: &Arc<RemoteAccessAuthority>,
    principal: &RemotePrincipal,
    service: &DesktopService,
    id: u64,
    control_active: bool,
    caps: &Capabilities,
    frame_fence: &FrameFence,
) -> SwitchOutcome {
    let displays = match screen::list_displays_async().await {
        Ok(displays) if displays.iter().any(|d| d.id == target) => displays,
        Ok(_) => return SwitchOutcome::Failed("DISPLAY_NOT_FOUND"),
        Err(error) => return SwitchOutcome::Failed(error.code()),
    };
    if let Err(error) = live.session.switch_display(target.to_owned()) {
        return SwitchOutcome::Failed(error.code());
    }
    frame_fence.invalidate();
    // Preserve active control: flush input queued for the old display and
    // rebind the cached topology instead of dropping the controller.
    rebind_controller(input);
    live.display = target.to_owned();
    service.set_viewer_display(id, target.to_owned());
    let settings = live.session.settings();
    if !send_json(
        tx,
        json!({"type":"control_state","enabled":service.control_enabled() && authority.require_scope(principal,"screen.control").is_ok(),"active":control_active && input.is_some()}),
    ) {
        return SwitchOutcome::Closed;
    }
    live.reset_cursor();
    live.meta = json!({"type":"meta","displays":displays,"display":target,"fps":settings.fps,"codec":live.session.codec().as_str(),"bitrate":settings.bitrate_kbps,"maxWidth":settings.max_width,"cursorHidden":live.session.cursor_hidden(),"features":live.features});
    if !send_json(tx, stream_meta(live, caps)) {
        return SwitchOutcome::Closed;
    }
    SwitchOutcome::Switched
}

/// Polls CoreGraphics until `display` is enumerated or `timeout` elapses.
async fn wait_for_display(display: &str, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Ok(displays) = screen::list_displays_async().await {
            if displays.iter().any(|d| d.id == display) {
                return true;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct SetVirtualDisplayRequest<'a> {
    request_id: &'a str,
    mode: &'a str,
    viewport_width_pt: Option<u32>,
    viewport_height_pt: Option<u32>,
    move_windows: bool,
}

/// Everything the virtual-display handler needs from the connection loop.
struct VirtualDisplayContext<'a> {
    stream: &'a mut Option<LiveStream>,
    input: &'a mut Option<InputController>,
    tx: &'a mpsc::Sender<Outbound>,
    authority: &'a Arc<RemoteAccessAuthority>,
    principal: &'a RemotePrincipal,
    service: &'a DesktopService,
    id: u64,
    control_active: bool,
    caps: &'a Capabilities,
    frame_fence: &'a FrameFence,
    owner: &'a Arc<VirtualDisplayOwner>,
    admission_cancel: &'a CancellationToken,
    ticket_cancel: &'a CancellationToken,
    display_grant: &'a mut Option<MediaConsent>,
    restore: &'a mut Option<String>,
}

struct VirtualDisplayOwner {
    id: u64,
    attempted: std::sync::atomic::AtomicBool,
}

impl Drop for VirtualDisplayOwner {
    fn drop(&mut self) {
        // The blocking acquire also holds this owner. If the session future
        // was dropped mid-create, the worker still cleans up on its way out.
        if self.attempted.load(Ordering::Acquire)
            && screen::virtual_display::registry()
                .release(self.id)
                .is_some()
        {
            log::info!(
                "operation=desktop_virtual_display_release stable_code=OK reason=owner_drop"
            );
        }
    }
}

fn virtual_display_access(
    authority: &RemoteAccessAuthority,
    principal: &RemotePrincipal,
) -> DesktopResult<()> {
    authority
        .require_scope(principal, "screen.view")
        .map_err(|error| error.code())?;
    authority
        .require_scope(principal, "screen.control")
        .map_err(|error| error.code())?;
    Ok(())
}

fn virtual_display_admission(
    authority: &RemoteAccessAuthority,
    principal: &RemotePrincipal,
    grant: &MediaConsent,
) -> DesktopResult<()> {
    virtual_display_access(authority, principal)?;
    if !grant.is_current() {
        return Err(screen::virtual_display::CODE_DISABLED);
    }
    if host_state::snapshot().state != host_state::State::Ready {
        return Err(screen::virtual_display::CODE_UNAVAILABLE);
    }
    Ok(())
}

async fn restore_physical_display(context: &mut VirtualDisplayContext<'_>) -> DesktopResult<()> {
    let Some(back) = context.restore.as_deref() else {
        return Ok(());
    };
    let Some(live) = context.stream.as_mut() else {
        return Ok(());
    };
    if live.display != back {
        match switch_live_display(
            live,
            back,
            context.input,
            context.tx,
            context.authority,
            context.principal,
            context.service,
            context.id,
            context.control_active,
            context.caps,
            context.frame_fence,
        )
        .await
        {
            SwitchOutcome::Switched => {}
            SwitchOutcome::Failed(code) => return Err(code),
            SwitchOutcome::Closed => return Err("DESKTOP_STOPPED"),
        }
    }
    *context.restore = None;
    Ok(())
}

async fn handle_set_virtual_display(
    request: SetVirtualDisplayRequest<'_>,
    context: &mut VirtualDisplayContext<'_>,
) -> DesktopResult<()> {
    use screen::virtual_display::{self as vd, CreateOutcome, CODE_UNAVAILABLE};
    let lease = vd::registry();
    let tx = context.tx;
    let send_state = |status: &str, code: Option<&str>, view| {
        log::info!(
            "operation=desktop_set_virtual_display status={status} stable_code={}",
            code.unwrap_or("OK")
        );
        send_json(
            tx,
            virtual_display_state(Some(request.request_id), status, code, view),
        );
    };
    if request.mode == "off" {
        if context.caps.virtual_display_modes.is_empty() && !lease.owned_by(context.id) {
            return Err("INVALID_REQUEST");
        }
        let id = context.id;
        if lease.owned_by(id) {
            context.frame_fence.update(true, false);
            if let Some(live) = context.stream.as_ref() {
                live.session.set_paused(true);
            }
        }
        match tokio::task::spawn_blocking(move || lease.off(id))
            .await
            .unwrap_or(Err(CODE_UNAVAILABLE))
        {
            Ok(back) => {
                *context.display_grant = None;
                if back.is_some() {
                    *context.restore = back;
                }
                let tx = context.tx;
                let code = if host_state::snapshot().state == host_state::State::Ready {
                    restore_physical_display(context).await.err()
                } else {
                    None
                };
                log::info!(
                    "operation=desktop_set_virtual_display status=off stable_code={}",
                    code.unwrap_or("OK")
                );
                send_json(
                    tx,
                    virtual_display_state(Some(request.request_id), "off", code, None),
                );
            }
            Err(code) => send_state("unavailable", Some(code), None),
        }
        return Ok(());
    }
    // Check the scope even if the mode was not offered. This also protects
    // against a once-negotiated controller losing its scope during acquisition.
    if let Err(code) = virtual_display_access(context.authority, context.principal) {
        send_state("unavailable", Some(code), None);
        return Ok(());
    }
    if !context.service.control_enabled() {
        send_state("unavailable", Some("CONTROL_DISABLED"), None);
        return Ok(());
    }
    let grant = context.service.virtual_display_consent();
    if let Err(code) = vd::set_virtual_display_gate(
        &context.caps.virtual_display_modes,
        request.mode,
        grant.is_some(),
        lease.classes_available(),
    ) {
        if code == vd::CODE_INVALID {
            return Err(code);
        }
        send_state("unavailable", Some(code), None);
        return Ok(());
    }
    let grant = grant.ok_or(vd::CODE_DISABLED)?;
    let (authority, principal) = (Arc::clone(context.authority), context.principal.clone());
    if let Err(code) = virtual_display_admission(&authority, &principal, &grant) {
        send_state("unavailable", Some(code), None);
        return Ok(());
    }
    let owner = Arc::clone(context.owner);
    owner.attempted.store(true, Ordering::Release);
    let (mode, vw, vh, move_windows) = (
        request.mode.to_owned(),
        request.viewport_width_pt,
        request.viewport_height_pt,
        request.move_windows,
    );
    let source = context
        .restore
        .clone()
        .or_else(|| context.stream.as_ref().map(|live| live.display.clone()));
    let (worker_grant, admission_cancel, ticket_cancel) = (
        grant.clone(),
        context.admission_cancel.clone(),
        context.ticket_cancel.clone(),
    );
    let (outcome, back) = tokio::task::spawn_blocking(move || {
        let admit = || {
            if admission_cancel.is_cancelled() || ticket_cancel.is_cancelled() {
                return Err("DESKTOP_STOPPED");
            }
            virtual_display_admission(&authority, &principal, &worker_grant)
        };
        if let Err(code) = admit() {
            return (CreateOutcome::Unavailable(code), None);
        }
        let displays = screen::list_displays().unwrap_or_default();
        let Some(source) = displays
            .iter()
            .find(|display| Some(&display.id) == source.as_ref())
            .or_else(|| displays.iter().find(|display| display.is_primary))
        else {
            return (CreateOutcome::Unavailable(CODE_UNAVAILABLE), None);
        };
        let hidpi = if source.scale >= 1.5 { 2 } else { 1 };
        lease.acquire_with_fallback(
            owner.id,
            &mode,
            vw,
            vh,
            move_windows,
            &source.id,
            hidpi,
            admit,
        )
    })
    .await
    .unwrap_or((CreateOutcome::Unavailable(CODE_UNAVAILABLE), None));
    let (display_id, width, height, code) = match outcome {
        CreateOutcome::Active {
            display_id,
            width,
            height,
        } => (display_id, width, height, None),
        CreateOutcome::ActiveWithoutMove {
            display_id,
            width,
            height,
            code,
        } => (display_id, width, height, Some(code)),
        CreateOutcome::Unavailable(code) => {
            if back.is_some() {
                *context.restore = back;
                *context.display_grant = None;
                if host_state::snapshot().state == host_state::State::Ready {
                    let _ = restore_physical_display(context).await;
                }
            }
            log::info!(
                "operation=desktop_set_virtual_display status=unavailable stable_code={code}"
            );
            send_json(
                context.tx,
                virtual_display_state(Some(request.request_id), "unavailable", Some(code), None),
            );
            return Ok(());
        }
    };
    let target = format!("macos:{display_id}");
    let mut failure = if !wait_for_display(&target, Duration::from_secs(3)).await {
        Some(CODE_UNAVAILABLE)
    } else {
        virtual_display_admission(context.authority, context.principal, &grant).err()
    };
    if context.ticket_cancel.is_cancelled() {
        failure = Some("DESKTOP_STOPPED");
    }
    if failure.is_none() {
        if let Some(live) = context.stream.as_mut() {
            failure = match switch_live_display(
                live,
                &target,
                context.input,
                context.tx,
                context.authority,
                context.principal,
                context.service,
                context.id,
                context.control_active,
                context.caps,
                context.frame_fence,
            )
            .await
            {
                SwitchOutcome::Switched => {
                    virtual_display_admission(context.authority, context.principal, &grant).err()
                }
                SwitchOutcome::Failed(code) => Some(code),
                SwitchOutcome::Closed => Some("DESKTOP_STOPPED"),
            };
        }
    }
    if let Some(failure) = failure {
        let id = context.id;
        *context.restore = tokio::task::spawn_blocking(move || lease.release(id))
            .await
            .ok()
            .flatten();
        *context.display_grant = None;
        if host_state::snapshot().state == host_state::State::Ready {
            let _ = restore_physical_display(context).await;
        }
        log::info!(
            "operation=desktop_set_virtual_display status=unavailable stable_code={failure}"
        );
        send_json(
            context.tx,
            virtual_display_state(Some(request.request_id), "unavailable", Some(failure), None),
        );
    } else {
        *context.display_grant = Some(grant);
        *context.restore = None;
        send_state("active", code, Some((display_id, width, height)));
    }
    Ok(())
}

fn offered_caps(
    service: &DesktopService,
    authority: &RemoteAccessAuthority,
    principal: &RemotePrincipal,
    carrier: Option<&DesktopCarrierContext>,
) -> Capabilities {
    let mac = cfg!(target_os = "macos");
    let control = mac
        && service.control_enabled()
        && authority.require_scope(principal, "screen.control").is_ok();
    let opt_ins = service.opt_ins();
    // Media capabilities are datagram-only (the intersection removes them
    // without a trusted carrier) and require the local opt-in plus a working
    // native path. An encoder or private class that does not initialise here
    // is never advertised; the client sees an honest `unavailable` instead.
    let opus_ready = mac && opt_ins.allow_audio && screen::audio::encoder_available();
    let virtual_display_ready = control
        && opt_ins.allow_virtual_display
        && screen::virtual_display::registry().classes_available();
    Capabilities {
        cursor_modes: if mac {
            vec!["positionReliableV1".into(), "separateV1".into()]
        } else {
            Vec::new()
        },
        system_keys: if control {
            SystemKey::ALL
                .into_iter()
                .map(|key| key.wire().into())
                .collect()
        } else {
            Vec::new()
        },
        audio_codecs: if opus_ready {
            vec![screen::audio::CODEC.into()]
        } else {
            Vec::new()
        },
        virtual_display_modes: if virtual_display_ready {
            vec![
                screen::virtual_display::MODE_FIT_PHONE.into(),
                screen::virtual_display::MODE_FIXED.into(),
            ]
        } else {
            Vec::new()
        },
        host_state: true,
        dictation: control,
        clipboard_image: control,
        disconnect_lock: control
            && !principal.is_legacy()
            && opt_ins.disconnect_lock_allowed
            && desktop_disconnect_policy::available(),
        wake_on_lan: mac
            && !principal.is_legacy()
            && opt_ins.allow_wake_on_lan
            && carrier.is_some_and(|carrier| !carrier.is_relayed())
            && discover_wake_target().is_some(),
        path_stats: true,
        visibility_pause: true,
        // `unlock` is never offered; the intersection forces it false anyway.
        unlock: false,
        input_v2: control,
        // GF(2^8) dual-redundancy FEC V2 and relay-path video datagrams are
        // offered to every client; the intersection only keeps them when the
        // client also declares them, so legacy clients are unaffected.
        fec_modes: vec![
            desktop_caps::FEC_MODE_XOR_V1.into(),
            desktop_caps::FEC_MODE_RS_V2.into(),
        ],
        relay_video_datagram: true,
    }
}

async fn send_action_result(
    tx: &mpsc::Sender<Outbound>,
    request_id: &str,
    action: &'static str,
    result: DesktopResult<Option<&'static str>>,
) {
    let code = match &result {
        Ok(Some(code)) | Err(code) => *code,
        Ok(None) => "OK",
    };
    log::info!("operation=desktop_action action={action} stable_code={code}");
    let message = desktop_caps::action_result(request_id, action, result);
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        tx.send(Outbound::Plain(Message::Text(message.to_string().into()))),
    )
    .await;
}

// Safety exception for v0.15.98 clients: the current host must be capturable
// on both wire versions. An unavailable console or Screen Recording grant
// gates video without adding any v1 messages to legacy sessions.
fn host_blocks_capture(host: host_state::Snapshot) -> bool {
    // Test PNG/JPEG fixtures use fake capture on a TCC-less test runner.
    host.blocks_frames() || (!cfg!(test) && host.state != host_state::State::Ready)
}

fn check_native_action(
    authority: &RemoteAccessAuthority,
    principal: &RemotePrincipal,
    service: &DesktopService,
) -> DesktopResult<()> {
    if host_state::snapshot().blocks_frames() {
        return Err("SYSTEM_ACTION_DENIED");
    }
    authorize(authority, principal, service, true).map_err(|e| e.code)?;
    Ok(())
}

async fn copy_image(
    png_base64: String,
    authority: &RemoteAccessAuthority,
    principal: &RemotePrincipal,
    service: &DesktopService,
) -> DesktopResult<Option<&'static str>> {
    check_native_action(authority, principal, service)?;
    static IMAGE_WORK: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let permit = IMAGE_WORK.try_acquire().map_err(|_| "CLIPBOARD_BUSY")?;
    let png = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        image_clipboard::decode_png(&png_base64)
    })
    .await
    .map_err(|_| "CLIPBOARD_WRITE_FAILED")??;
    check_native_action(authority, principal, service)?;
    image_clipboard::copy_png(&png)?;
    Ok(Some("clipboardOnly"))
}

/// Monotonic milliseconds for the cursor datagram gate (process-relative).
fn now_ms() -> u64 {
    static START: std::sync::OnceLock<tokio::time::Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(tokio::time::Instant::now);
    start.elapsed().as_millis() as u64
}

enum Outbound {
    Plain(Message),
    Video { message: Message, epoch: u64 },
}

#[derive(Default)]
struct FrameFence(Mutex<(u64, bool)>);

impl FrameFence {
    fn update(&self, paused: bool, replace: bool) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.1 != paused || replace {
            *state = (state.0.wrapping_add(1), paused);
        }
    }

    fn invalidate(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.0 = state.0.wrapping_add(1);
    }

    fn epoch(&self) -> u64 {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).0
    }

    // Recheck after the socket is ready, not before awaiting capacity. Once
    // start_send succeeds bytes belong to the transport and cannot be undone.
    async fn send<S: Sink<Message> + Unpin>(
        &self,
        sink: &mut S,
        message: Message,
        epoch: u64,
    ) -> Result<(), S::Error> {
        let mut message = Some(message);
        let admitted = std::future::poll_fn(|cx| {
            let mut sink = Pin::new(&mut *sink);
            match sink.as_mut().poll_ready(cx) {
                Poll::Ready(Ok(())) => {
                    let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
                    let admitted = *state == (epoch, false);
                    if admitted {
                        sink.start_send(message.take().unwrap())?;
                    }
                    Poll::Ready(Ok(admitted))
                }
                Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
                Poll::Pending => Poll::Pending,
            }
        })
        .await?;
        if admitted {
            sink.flush().await?;
        }
        Ok(())
    }
}

/// Whether the queue is below the share video may use.
fn has_video_room(tx: &mpsc::Sender<Outbound>) -> bool {
    tx.max_capacity() - tx.capacity() < VIDEO_QUEUE
}

fn send_json(tx: &mpsc::Sender<Outbound>, value: Value) -> bool {
    tx.try_send(Outbound::Plain(Message::Text(value.to_string().into())))
        .is_ok()
}
/// A full queue already proves traffic is pending; only a closed one ends the
/// session.
fn send_heartbeat(tx: &mpsc::Sender<Outbound>) -> bool {
    !matches!(
        tx.try_send(Outbound::Plain(Message::Ping(vec![].into()))),
        Err(mpsc::error::TrySendError::Closed(_))
    )
}

fn send_error(tx: &mpsc::Sender<Outbound>, code: &'static str) -> bool {
    send_json(tx, error_body(code, None, true))
}
fn send_access_error(tx: &mpsc::Sender<Outbound>, failure: AccessFailure) -> bool {
    send_json(tx, error_body(failure.code, Some(failure.capability), true))
}

struct DesktopClose {
    code: u16,
    reason: &'static str,
    error: Option<Value>,
}
impl DesktopClose {
    fn normal() -> Self {
        Self {
            code: 1000,
            reason: "closed",
            error: None,
        }
    }
    fn failure(failure: AccessFailure) -> Self {
        Self {
            code: if failure.code == "DEVICE_REVOKED" {
                1008
            } else {
                1000
            },
            reason: failure.code,
            error: Some(error_body(failure.code, Some(failure.capability), true)),
        }
    }
    fn stopped() -> Self {
        Self::failure(AccessFailure::new("DESKTOP_STOPPED", "screen.view"))
    }
}

fn cancellation_close(
    authority: &RemoteAccessAuthority,
    principal: Option<&RemotePrincipal>,
    active: bool,
) -> DesktopClose {
    if let Some(principal) = principal {
        if let Err(error) = authority.require_scope(principal, "screen.view") {
            return DesktopClose::failure(AccessFailure::new(error.code(), "screen.view"));
        }
        if active {
            if let Err(error) = authority.require_scope(principal, "screen.control") {
                return DesktopClose::failure(AccessFailure::new(error.code(), "screen.control"));
            }
        }
    }
    // Registry-wide shutdown/cancellation is not proof that the device was revoked.
    let mut close = DesktopClose::stopped();
    close.code = 1001;
    close
}
// A transport drop invalidates delta ancestry; recovery is mandatory and never awaits the writer.
// `recover(true)` is called when the dropped packet was itself the repair frame
// (keyframe or LTR refresh): the follow-up must then bypass the coalesce window.
fn report_media_drops(video: &mut u64, audio: &mut u64) {
    if *video != 0 || *audio != 0 {
        log::info!(
            "operation=desktop_media_drop stable_code=BACKPRESSURE video={} audio={}",
            std::mem::take(video),
            std::mem::take(audio)
        );
    }
}

fn send_frame(
    tx: &mpsc::Sender<Outbound>,
    bytes: Vec<u8>,
    epoch: u64,
    recover: impl FnOnce(bool),
) -> bool {
    if !tx.is_closed() && !has_video_room(tx) {
        recover(dropped_packet_is_repair(&bytes));
        return true;
    }
    match tx.try_send(Outbound::Video {
        message: Message::Binary(bytes.into()),
        epoch,
    }) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Full(dropped)) => {
            let was_repair = match dropped {
                Outbound::Video {
                    message: Message::Binary(bytes),
                    ..
                } => dropped_packet_is_repair(&bytes),
                _ => false,
            };
            recover(was_repair);
            true
        }
        Err(mpsc::error::TrySendError::Closed(_)) => false,
    }
}

/// Whether a desktop binary packet is a self-contained repair frame: a JPEG
/// keyframe, an H.264/HEVC IDR, or an LTR refresh (`recovery: true`).
fn dropped_packet_is_repair(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    let Ok(header_len) = <[u8; 4]>::try_from(&bytes[..4]) else {
        return false;
    };
    let header_len = u32::from_be_bytes(header_len) as usize;
    if header_len == 0 || header_len > screen::MAX_HEADER_BYTES {
        return false;
    }
    let Some(end) = 4usize
        .checked_add(header_len)
        .filter(|end| *end <= bytes.len())
    else {
        return false;
    };
    let Ok(header) = serde_json::from_slice::<serde_json::Value>(&bytes[4..end]) else {
        return false;
    };
    let is_video = matches!(header["type"].as_str(), Some("h264" | "hevc"));
    header["type"] == "key"
        || (is_video && header["key"] == true)
        || (is_video && header["recovery"] == true)
}

// Dropping a controller synchronously invalidates its native-emission token
// and flushes all queued requests, without disturbing the viewer.
fn drop_controller(
    input: &mut Option<InputController>,
    active: &mut bool,
    service: &DesktopService,
    id: u64,
) {
    if let Some(controller) = input.take() {
        controller.invalidate();
        drop(controller);
    }
    *active = false;
    service.controller_stopped(id);
    DisconnectPolicy::global().controller_removed(id);
}

fn recheck_controller(
    tx: &mpsc::Sender<Outbound>,
    authority: &RemoteAccessAuthority,
    principal: &RemotePrincipal,
    input: &mut Option<InputController>,
    active: &mut bool,
    service: &DesktopService,
    id: u64,
) -> bool {
    if input.is_some()
        && authority
            .require_scope(principal, "screen.control")
            .is_err()
    {
        drop_controller(input, active, service, id);
        return send_json(
            tx,
            json!({"type":"control_state","enabled":false,"active":false}),
        ) && send_access_error(tx, AccessFailure::new("FORBIDDEN", "screen.control"));
    }
    true
}

/// Rebinds the live input controller to a different display without revoking
/// control: queued input for the previous display is discarded and the cached
/// topology is refreshed, while the controller token/generation stay valid.
fn rebind_controller(input: &mut Option<InputController>) {
    let Some(controller) = input.as_ref() else {
        return;
    };
    controller.flush_pending();
    if let Err(error) = controller.refresh_displays() {
        log::debug!(
            "operation=desktop_display_rebind_failed stable_code={}",
            error.code()
        );
    }
}

fn send_clipboard_sync(tx: &mpsc::Sender<Outbound>, text: &str) -> bool {
    match serde_json::to_value(ServerMessage::ClipboardSync {
        text: text.to_owned(),
    }) {
        Ok(value) => send_json(tx, value),
        Err(_) => false,
    }
}

/// Bidirectional in-process channel replacing the 127.0.0.1 loopback WebSocket
/// between `quic_bridge` and `remote_desktop`.
pub(crate) struct DirectDesktopBridge {
    pub(crate) outbound_rx: mpsc::Receiver<Message>,
    pub(crate) inbound_tx: mpsc::Sender<Message>,
}

/// Sink adapter over a bounded `mpsc::Sender<Message>` with reserve-on-ready
/// backpressure so `FrameFence::send` honors the exact same fence semantics as
/// an Axum WebSocket without TCP/WS framing.
struct ChannelSink {
    tx: mpsc::Sender<Message>,
    pending: Option<
        Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<mpsc::OwnedPermit<Message>, mpsc::error::SendError<()>>,
                    > + Send,
            >,
        >,
    >,
    permit: Option<mpsc::OwnedPermit<Message>>,
}

impl ChannelSink {
    fn new(tx: mpsc::Sender<Message>) -> Self {
        Self {
            tx,
            pending: None,
            permit: None,
        }
    }
}

impl Sink<Message> for ChannelSink {
    type Error = ();

    fn poll_ready(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Result<(), Self::Error>> {
        if self.permit.is_some() {
            return Poll::Ready(Ok(()));
        }
        if self.pending.is_none() {
            let tx = self.tx.clone();
            self.pending = Some(Box::pin(async move { tx.reserve_owned().await }));
        }
        let fut = self.pending.as_mut().expect("pending initialized above");
        match fut.as_mut().poll(cx) {
            Poll::Ready(Ok(permit)) => {
                self.pending = None;
                self.permit = Some(permit);
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(_)) => {
                self.pending = None;
                Poll::Ready(Err(()))
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn start_send(mut self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
        if let Some(permit) = self.permit.take() {
            permit.send(item);
            Ok(())
        } else {
            self.tx.try_send(item).map_err(|_| ())
        }
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(
        mut self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> Poll<Result<(), Self::Error>> {
        self.pending = None;
        self.permit = None;
        Poll::Ready(Ok(()))
    }
}

struct ChannelSource {
    rx: mpsc::Receiver<Message>,
}

impl Stream for ChannelSource {
    type Item = Result<Message, ()>;

    fn poll_next(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx).map(|opt| opt.map(Ok))
    }
}

/// Spawns a full remote-desktop session over in-process channels, bypassing
/// `127.0.0.1` TCP connect, tungstenite upgrade, and WebSocket framing while
/// enforcing the identical authority, scope, device-revocation, and ticket
/// boundaries as the Axum WebSocket route.
pub(crate) fn spawn_in_process_session(
    authority: Arc<RemoteAccessAuthority>,
    principal: RemotePrincipal,
    peer: IpAddr,
    service: Arc<DesktopService>,
    carrier: DesktopCarrierContext,
) -> Result<DirectDesktopBridge, &'static str> {
    authority
        .require_scope(&principal, "screen.view")
        .map_err(|error| error.code())?;
    let registry = super::upgraded_connections::UpgradedConnectionRegistry::global();
    let ticket = registry
        .admit_device(UpgradedConnectionKind::Desktop, principal.device_id())
        .ok_or("TOO_MANY_CONNECTIONS")?;
    // Keep the in-process outbound channel tight (2 slots) so backpressure from
    // slow/relayed QUIC paths propagates immediately to VIDEO_QUEUE and ABR
    // instead of hoarding seconds of stale video frames in host memory.
    let (to_client_tx, to_client_rx) = mpsc::channel::<Message>(2);
    let (from_client_tx, from_client_rx) = mpsc::channel::<Message>(64);
    tokio::spawn(run_with_io(
        ChannelSink::new(to_client_tx),
        ChannelSource { rx: from_client_rx },
        authority,
        Some(principal),
        peer,
        ticket,
        service,
        None,
        Some(carrier),
    ));
    Ok(DirectDesktopBridge {
        outbound_rx: to_client_rx,
        inbound_tx: from_client_tx,
    })
}

async fn run_with_input(
    socket: WebSocket,
    authority: Arc<RemoteAccessAuthority>,
    principal: Option<RemotePrincipal>,
    peer: IpAddr,
    ticket: UpgradedConnectionTicket,
    service: Arc<DesktopService>,
    initial_input: Option<InputController>,
    carrier: Option<DesktopCarrierContext>,
) {
    let (sink, source) = socket.split();
    run_with_io(
        sink,
        source,
        authority,
        principal,
        peer,
        ticket,
        service,
        initial_input,
        carrier,
    )
    .await;
}

#[allow(
    clippy::too_many_arguments,
    reason = "mirrors run_with_input session dependencies across both WebSocket and in-process QUIC transports"
)]
async fn run_with_io<S, R, E>(
    mut sink: S,
    mut source: R,
    authority: Arc<RemoteAccessAuthority>,
    mut principal: Option<RemotePrincipal>,
    peer: IpAddr,
    ticket: UpgradedConnectionTicket,
    service: Arc<DesktopService>,
    initial_input: Option<InputController>,
    carrier: Option<DesktopCarrierContext>,
) where
    S: Sink<Message, Error = E> + Unpin + Send + 'static,
    R: Stream<Item = Result<Message, E>> + Unpin + Send + 'static,
    E: Send + 'static,
{
    let id = NEXT_VIEWER.fetch_add(1, Ordering::Relaxed);
    let cancel = ticket.cancel_token();
    let admission_cancel = cancel.child_token();
    let _cancel_acquisition = admission_cancel.clone().drop_guard();
    let owner = Arc::new(VirtualDisplayOwner {
        id,
        attempted: false.into(),
    });
    let mut display_grant: Option<MediaConsent> = None;
    let mut restore = None;
    if let Some(p) = &principal {
        ticket.bind_device(p.device_id());
    }
    let mut stops = service.subscribe_stop();
    let mut devices = authority.subscribe_devices();
    let mut sessions = service.subscribe_sessions();
    let (tx, mut rx) = mpsc::channel(VIDEO_QUEUE + CONTROL_RESERVE);
    let (close_tx, mut close_rx) = oneshot::channel::<DesktopClose>();
    let frame_fence = Arc::new(FrameFence::default());
    let writer_fence = Arc::clone(&frame_fence);
    let writer = tokio::spawn(async move {
        let close = loop {
            tokio::select! {
                biased;
                reason = &mut close_rx => break reason.unwrap_or_else(|_|DesktopClose::normal()),
                msg = rx.recv() => match msg {
                    Some(msg) => {
                        tokio::select! {
                            biased;
                            reason = &mut close_rx => break reason.unwrap_or_else(|_|DesktopClose::normal()),
                            sent = tokio::time::timeout(Duration::from_secs(10), async {
                                match msg {
                                    Outbound::Plain(message) => sink.send(message).await,
                                    Outbound::Video { message, epoch } => writer_fence.send(&mut sink, message, epoch).await,
                                }
                            }) => {
                                if !matches!(sent, Ok(Ok(()))) { let mut close=DesktopClose::normal(); close.code=1001; close.reason="slow consumer"; break close }
                            }
                        }
                    }
                    None => break DesktopClose::normal(),
                }
            }
        };
        // Deliver the terminal policy error directly, ahead of queued video and Close.
        if let Some(error) = close.error {
            let _ = tokio::time::timeout(
                Duration::from_secs(1),
                sink.send(Message::Text(error.to_string().into())),
            )
            .await;
        }
        let _ = tokio::time::timeout(
            Duration::from_secs(1),
            sink.send(Message::Close(Some(CloseFrame {
                code: close.code,
                reason: close.reason.into(),
            }))),
        )
        .await;
    });
    let mut stream: Option<LiveStream> = None;
    let mut input = initial_input;
    let mut control_active = false;
    let mut last_control = service.control_enabled();
    let mut pump = tokio::time::interval(Duration::from_millis(15));
    pump.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut heartbeat = tokio::time::interval(HEARTBEAT);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await;
    let mut unanswered_heartbeats = 0u32;
    let mut last_inbound = tokio::time::Instant::now();
    let mut hidden_since: Option<tokio::time::Instant> = None;
    let mut end_reason = "transport_ended";
    let clipboard = clipboard_backend();
    let mut clipboard_follow = ClipboardFollow::default();
    let mut clipboard_tick = tokio::time::interval(Duration::from_secs(1));
    clipboard_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    clipboard_tick.tick().await;
    let auth_deadline = tokio::time::sleep(Duration::from_secs(10));
    tokio::pin!(auth_deadline);
    let mut close = DesktopClose::normal();
    let mut caps = Capabilities::default();
    let mut negotiated = false;
    let mut visible = true;
    let mut host = host_state::snapshot();
    let mut host_revision_sent = None;
    let mut next_host = tokio::time::Instant::now();
    let mut next_cursor = next_host;
    let mut next_cursor_datagram = next_host;
    let mut next_path = next_host;
    let mut next_drop_log = next_host + Duration::from_secs(10);
    let mut last_input_wake_probe: Option<tokio::time::Instant> = None;
    let (mut video_drops, mut audio_drops) = (0u64, 0u64);
    // Audio requested before `start` is applied to the next stream so a
    // client that enables audio first still gets it once capture begins.
    let mut audio_requested: Option<MediaConsent> = None;
    let mut audio_notice: Option<(u32, AudioStatus)> = None;
    let mut audio_request_id: Option<String> = None;
    let disconnect = DisconnectPolicy::global();
    let mut unexpected_disconnect = false;
    let mut lock_proof = None;
    if principal
        .as_ref()
        .is_some_and(|p| authority.require_scope(p, "screen.control").is_ok())
    {
        disconnect.cancel_pending();
    }
    if let Some(p) = &principal {
        service.announce_session(id, p.device_id());
    }
    loop {
        let media_notify = stream.as_ref().map(|live| live.receiver.ready_notify());
        tokio::select! {
            biased;
            _ = cancel.cancelled() => { end_reason = "cancelled"; close = cancellation_close(&authority,principal.as_ref(),control_active); break; }
            _ = stops.recv() => { end_reason = "host_stopped"; close = DesktopClose::failure(AccessFailure::new(if service.view_enabled(){"DESKTOP_STOPPED"}else{"DESKTOP_DISABLED"},"screen.view")); break; }
            _ = &mut auth_deadline, if principal.is_none() => { close = DesktopClose::failure(AccessFailure::new("UNAUTHORIZED","screen.view")); break; }
            _ = async {
                if let Some(notify) = &media_notify {
                    notify.notified().await;
                }
            }, if media_notify.is_some() => {
                if writer.is_finished() { unexpected_disconnect = true; break; }
                if let Some(live) = &mut stream {
                    if !service.view_enabled() { close=DesktopClose::failure(AccessFailure::new("DESKTOP_DISABLED","screen.view")); break; }
                    if !visible || host_blocks_capture(host) || restore.is_some() { continue; }
                    if let Some(grant) = &audio_requested {
                        let (epoch, status) = live.session.audio_status();
                        if audio_notice == Some((epoch, AudioStatus::Active)) && status == AudioStatus::Active {
                            if let Some(carrier) = carrier.as_ref().filter(|carrier|
                                carrier.datagrams_available() && carrier.audio_epoch_announced(epoch))
                            {
                                for packet in live.receiver.take_audio().into_iter().filter(|packet| packet.epoch == epoch) {
                                    if let Some(datagram) = se_transport::encode_desktop_audio(
                                        packet.epoch, packet.seq, packet.sample_time, packet.discontinuity, &packet.opus) {
                                        if grant.while_current(|| carrier.send_media_datagram(datagram)) == Some(false) {
                                            audio_drops = audio_drops.saturating_add(1);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let mut stop_session = false;
                    loop {
                        match live.receiver.try_recv() {
                            Ok(StreamEvent::Frame(packet)) => {
                                let ltr = live.features.contains(&"ltr");
                                let session = &live.session;
                                if !send_frame(&tx,packet,frame_fence.epoch(),|was_repair| {
                                    session.note_host_queue_drop();
                                    record_desktop_loss_permille(session.loss_permille());
                                    video_drops = video_drops.saturating_add(1);
                                    match (was_repair, ltr) {
                                        (true, true) => session.request_recovery_now(),
                                        (true, false) => session.request_keyframe_now(),
                                        (false, true) => session.request_recovery(),
                                        (false, false) => session.request_keyframe(),
                                    }
                                }) {
                                    stop_session = true;
                                    break;
                                }
                            }
                            Ok(StreamEvent::Error(e)) => {
                                send_error(&tx,e.code());
                                stop_stream(&mut stream,&service,id,"CAPTURE_FAILED");
                                break;
                            }
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                stop_stream(&mut stream,&service,id,"OK");
                                break;
                            }
                            Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        }
                    }
                    if stop_session { break; }
                }
            }
            started = sessions.recv() => {
                let superseded = match started {
                    Ok((other, device)) => other != id
                        && principal.as_ref().is_some_and(|p| p.device_id() == device),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                // A live session answers and stays; one left behind by a
                // network switch or a suspended app ends within the window.
                if superseded {
                    if !send_heartbeat(&tx) { break; }
                    unanswered_heartbeats = MAX_UNANSWERED_HEARTBEATS;
                    heartbeat.reset_after(SUPERSEDED_PROBE);
                }
            }
            changed = devices.changed() => {
                if changed.is_err() { break; }
                if let Some(p) = &principal {
                    if let Err(error)=authority.require_scope(p,"screen.view") { close=DesktopClose::failure(AccessFailure::new(error.code(),"screen.view")); break; }
                    if !recheck_controller(&tx,&authority,p,&mut input,&mut control_active,&service,id) { break; }
                }
            }
            _ = pump.tick() => {
                if writer.is_finished() { unexpected_disconnect = true; break; }
                let now = tokio::time::Instant::now();
                let refresh_host = now >= next_host;
                if now >= next_drop_log {
                    next_drop_log = now + Duration::from_secs(10);
                    report_media_drops(&mut video_drops, &mut audio_drops);
                }
                if refresh_host {
                    next_host = now + Duration::from_millis(100);
                    let updated = host_state::snapshot();
                    if host_blocks_capture(updated) && !host_blocks_capture(host) {
                        let was_active = control_active;
                        drop_controller(&mut input,&mut control_active,&service,id);
                        if was_active && negotiated {
                            let _ = send_json(&tx, json!({"type":"control_state","enabled":service.control_enabled(),"active":false}));
                        }
                        clipboard_follow.stop();
                        disconnect.cancel_pending();
                    }
                    host = updated;
                    if host_blocks_capture(host) {
                        frame_fence.update(true, false);
                        if let Some(live) = &stream { live.session.set_paused(true); }
                    }
                }
                if let Some(p) = &principal {
                    if let Err(error)=authority.require_scope(p,"screen.view") { close=DesktopClose::failure(AccessFailure::new(error.code(),"screen.view")); break; }
                    if !recheck_controller(&tx,&authority,p,&mut input,&mut control_active,&service,id) { break; }
                    if let Some(grant) = &display_grant {
                        let release = host.state != host_state::State::Ready || !grant.is_current()
                            || virtual_display_access(&authority, p).is_err();
                        let registry = screen::virtual_display::registry();
                        if release || refresh_host {
                            if release {
                                frame_fence.update(true, false);
                                if let Some(live) = &stream { live.session.set_paused(true); }
                            }
                            let back = tokio::task::spawn_blocking(move || if release {
                                registry.release(id)
                            } else { registry.release_if_lost(id) }).await.ok().flatten();
                            if back.is_some() || release {
                                restore = back;
                                display_grant = None;
                                log::info!("operation=desktop_virtual_display_release stable_code=OK reason=host_or_consent_changed");
                                if !send_json(&tx, virtual_display_state(None, "off", None, None)) { break; }
                            }
                        }
                    }
                    if restore.is_some() && host.state == host_state::State::Ready && refresh_host {
                        let mut context = VirtualDisplayContext { stream: &mut stream, input: &mut input,
                            tx: &tx, authority: &authority, principal: p, service: &service, id,
                            control_active, caps: &caps, frame_fence: &frame_fence, owner: &owner,
                            admission_cancel: &admission_cancel, ticket_cancel: &cancel,
                            display_grant: &mut display_grant, restore: &mut restore };
                        if let Err(code) = restore_physical_display(&mut context).await {
                            log::warn!("operation=desktop_virtual_display_restore stable_code={code}");
                            if code == "DESKTOP_STOPPED" { break; }
                        }
                    }
                    let paused = !visible || host_blocks_capture(host) || (restore.is_some() && stream.is_some());
                    frame_fence.update(paused, false);
                    if let Some(live) = &stream { live.session.set_paused(paused); }
                    let enabled = service.control_enabled();
                    if last_control && !enabled { close=DesktopClose::failure(AccessFailure::new("CONTROL_DISABLED","screen.control")); break; }
                    if !enabled {
                        input = None;
                        control_active = false;
                        clipboard_follow.stop();
                    }
                    if enabled != last_control {
                        last_control = enabled;
                        if !send_json(&tx,json!({"type":"control_state","enabled":enabled,"active":input.is_some()})) {break}
                    }
                    if caps.host_state && host_revision_sent != Some(host.revision) && has_video_room(&tx) {
                        let mut event = serde_json::to_value(host).expect("host state serializes");
                        event["type"] = json!("host_state");
                        if send_json(&tx,event) { host_revision_sent = Some(host.revision); }
                    }
                    if caps.path_stats && now >= next_path && has_video_room(&tx) {
                        next_path = now + Duration::from_secs(1);
                        let mut stats = carrier.as_ref().and_then(DesktopCarrierContext::path_observation)
                            .map(|sample| serde_json::to_value(sample).expect("path observation serializes"))
                            .unwrap_or_else(|| json!({"kind":"unknown","observedAtMs":std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64}));
                        stats["type"] = json!("path_stats");
                        let _ = send_json(&tx,stats);
                    }
                }
                if audio_requested.as_ref().is_some_and(|grant| !grant.is_current()) {
                    audio_requested = None;
                    audio_notice = None;
                    if let Some(live) = &stream { live.session.set_audio_grant(None); }
                    if !send_json(&tx, audio_state(audio_request_id.take().as_deref(), false, 0, Some("AUDIO_DISABLED"))) { break; }
                    log::info!("operation=desktop_set_audio stable_code=AUDIO_DISABLED");
                }
                if let Some(live) = &mut stream {
                    if !service.view_enabled() { close=DesktopClose::failure(AccessFailure::new("DESKTOP_DISABLED","screen.view")); break; }
                    if !visible || host_blocks_capture(host) || restore.is_some() { continue; }
                    // Skip sampling under pressure; no cursor backlog can consume the video queue.
                    if caps.reliable_cursor() && now >= next_cursor && tx.capacity() == tx.max_capacity() {
                        next_cursor = now + Duration::from_millis(screen::cursor::RELIABLE_INTERVAL_MS as u64);
                        if let Some(sample) = screen::cursor::sample(&live.display) {
                            live.cursor_seq = live.cursor_seq.wrapping_add(1);
                            let _ = send_json(&tx, json!({"type":"cursor_state","epoch":live.cursor_epoch,
                                "seq":live.cursor_seq,"u":sample.u,"v":sample.v,"visible":sample.visible,"shape":sample.shape}));
                        }
                    }
                    // T15: independent cursor overlay. Only on a negotiated
                    // `separateV1` datagram carrier; ≤60 Hz on change, 250 ms
                    // visibility refresh. Dropped silently under backpressure.
                    if caps.separate_cursor() && now >= next_cursor_datagram {
                        next_cursor_datagram = now + Duration::from_millis(screen::cursor::DATAGRAM_MIN_INTERVAL_MS as u64);
                        if let Some(carrier) = carrier.as_ref().filter(|carrier|
                            carrier.datagrams_available() && carrier.cursor_epoch_announced(live.cursor_epoch)) {
                            let now_ms = now_ms();
                            if let Some(sample) = screen::cursor::sample(&live.display) {
                                if let Some(quantized) = live.cursor_gate.admit(sample, now_ms) {
                                    live.cursor_datagram_seq = live.cursor_datagram_seq.wrapping_add(1);
                                    if let Some(datagram) = se_transport::encode_desktop_cursor(se_transport::DesktopCursor {
                                        epoch: live.cursor_epoch, seq: live.cursor_datagram_seq, u: quantized.u, v: quantized.v,
                                        visible: quantized.visible, shape: quantized.shape }) {
                                        let _ = carrier.send_media_datagram(datagram);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(grant) = &audio_requested {
                        let (epoch, status) = live.session.audio_status();
                        if matches!(status, AudioStatus::Active | AudioStatus::Unavailable)
                            && audio_notice != Some((epoch, status))
                            && has_video_room(&tx)
                        {
                            let enabled = status == AudioStatus::Active;
                            let code = (!enabled).then_some("AUDIO_UNAVAILABLE");
                            let event = audio_state(audio_request_id.take().as_deref(), enabled, epoch, code);
                            if !send_json(&tx, event) { break; }
                            audio_notice = Some((epoch, status));
                            log::info!("operation=desktop_set_audio stable_code={}", code.unwrap_or("OK"));
                        }
                        if audio_notice == Some((epoch, AudioStatus::Active)) && status == AudioStatus::Active {
                            if let Some(carrier) = carrier.as_ref().filter(|carrier|
                                carrier.datagrams_available() && carrier.audio_epoch_announced(epoch))
                            {
                                for packet in live.receiver.take_audio().into_iter().filter(|packet| packet.epoch == epoch) {
                                    if let Some(datagram) = se_transport::encode_desktop_audio(
                                        packet.epoch, packet.seq, packet.sample_time, packet.discontinuity, &packet.opus) {
                                        if grant.while_current(|| carrier.send_media_datagram(datagram)) == Some(false) {
                                            audio_drops = audio_drops.saturating_add(1);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    match live.receiver.try_recv() {
                        Ok(StreamEvent::Frame(packet)) => {
                            let ltr = live.features.contains(&"ltr");
                            let session = &live.session;
                            if !send_frame(&tx,packet,frame_fence.epoch(),|was_repair| {
                                session.note_host_queue_drop();
                                record_desktop_loss_permille(session.loss_permille());
                                video_drops = video_drops.saturating_add(1);
                                match (was_repair, ltr) {
                                    // The repair frame itself was lost: do not wait for the window.
                                    (true, true) => session.request_recovery_now(),
                                    (true, false) => session.request_keyframe_now(),
                                    // Any other drop: ask for an LTR refresh when the client can
                                    // decode one, otherwise for a full keyframe.
                                    (false, true) => session.request_recovery(),
                                    (false, false) => session.request_keyframe(),
                                }
                            }) { break; }
                        }
                        Ok(StreamEvent::Error(e)) => { send_error(&tx,e.code()); stop_stream(&mut stream,&service,id,"CAPTURE_FAILED"); }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => { stop_stream(&mut stream,&service,id,"OK"); }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    }
                }
            }
            _ = clipboard_tick.tick() => {
                if !clipboard_follow.active || host_state::snapshot().blocks_frames() { continue; }
                if !service.control_enabled()
                    || !principal.as_ref().is_some_and(|p| authority.require_scope(p, "screen.control").is_ok())
                {
                    clipboard_follow.stop();
                    continue;
                }
                if let Some(text) = clipboard_follow.poll(&*clipboard) {
                    if !send_clipboard_sync(&tx, &text) { break; }
                }
            }
            message = source.next() => {
                if matches!(message, Some(Ok(_))) {
                    unanswered_heartbeats = 0;
                    last_inbound = tokio::time::Instant::now();
                }
                let text = match message {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Binary(bytes))) => match decode_binary_json_frame(&bytes) {
                        Ok(text) => text.into(),
                        Err(reason) => {
                            log::warn!("desktop_invalid_frame reason={reason} bytes={}", bytes.len());
                            if !send_error(&tx, "INVALID_REQUEST") { break }
                            continue;
                        }
                    },
                    Some(Ok(Message::Ping(bytes))) => { if tx.try_send(Outbound::Plain(Message::Pong(bytes))).is_err(){break} continue },
                    Some(Ok(Message::Pong(_))) => continue,
                    Some(Ok(Message::Close(_))) => { end_reason = "client_closed"; break; }
                    None | Some(Err(_)) => { end_reason = "read_failed"; unexpected_disconnect = true; break; }
                };
                if text.len() > screen::MAX_CLIPBOARD_BYTES + 16 * 1024 && !(negotiated && caps.clipboard_image) {
                    // Match the legacy transport ceiling: it terminated the
                    // session on oversized messages rather than processing them.
                    unexpected_disconnect = true;
                    break;
                }
                let msg = match serde_json::from_str::<ClientMessage>(&text) { Ok(msg) => msg, Err(_) => { if !send_error(&tx,"INVALID_REQUEST") {break} continue } };
                if text.len() > screen::MAX_CLIPBOARD_BYTES + 16 * 1024 && !matches!(msg, ClientMessage::CopyImageToClipboard { .. }) {
                    if !send_error(&tx,"INVALID_REQUEST") { break; }
                    continue;
                }
                drop(text);
                if let ClientMessage::Authenticate { id: request_id, payload } = msg {
                    if principal.is_none() {
                        match authority.verify_bearer_for_peer(&payload.token,peer).and_then(|p| {authority.require_scope(&p,"screen.view")?;Ok(p)}) {
                            Ok(p) => {
                                ticket.bind_device(p.device_id());
                                if authority.require_scope(&p, "screen.control").is_ok() { disconnect.cancel_pending(); }
                                service.announce_session(id, p.device_id());
                                principal=Some(p);
                            }
                            Err(e) => { close=DesktopClose::failure(AccessFailure::new(e.code(),"screen.view")); break; }
                        }
                    }
                    if !send_json(&tx,json!({"id":request_id,"type":"response","success":true,"payload":{}})) {break}
                    continue;
                }
                if !negotiated && msg.versioned_action() {
                    if !send_error(&tx, "INVALID_REQUEST") { break; }
                    continue;
                }
                if msg.requires_input_v2() && (!negotiated || !caps.input_v2) {
                    if !send_error(&tx, "INVALID_REQUEST") { break; }
                    continue;
                }
                let Some(p) = &principal else { close=DesktopClose::failure(AccessFailure::new("UNAUTHORIZED","screen.view")); break };
                if let Err(rejected) = if matches!(msg,ClientMessage::Stop) { Ok(()) } else {
                    // Keep an authorized session alive during lock/sleep so v1 clients can
                    // receive a host state even if they have not started capture yet.
                    let extension = matches!(msg, ClientMessage::DesktopCapabilities {..} | ClientMessage::DesktopUnlock {..}
                        | ClientMessage::SetVisibility {..} | ClientMessage::SetDisconnectPolicy {..} | ClientMessage::CopyImageToClipboard {..}
                        | ClientMessage::SystemKey {..} | ClientMessage::DictationText {..}
                        | ClientMessage::SetAudio {..} | ClientMessage::SetVirtualDisplay {..});
                    if extension || (host.blocks_frames() && negotiated) { authorize_for_state(&authority,p,&service,msg.input(),true) }
                    else { authorize(&authority,p,&service,msg.input()) }
                } {
                    if msg.input() { log::warn!("operation=desktop_input_rejected stable_code={}",rejected.code); }
                    if rejected.code == "FORBIDDEN" && rejected.capability == "screen.control" {
                        drop_controller(&mut input,&mut control_active,&service,id);
                        if !send_json(&tx,json!({"type":"control_state","enabled":false,"active":false})) || !send_access_error(&tx,rejected) { break; }
                        continue;
                    }
                    close=DesktopClose::failure(rejected); break;
                }
                let is_input=msg.input();
                if is_input && host_state::snapshot().blocks_frames() {
                    if !send_access_error(&tx,AccessFailure::new("INPUT_FAILED","screen.control")) { break; }
                    continue;
                }
                let result: DesktopResult<()> = match msg {
                    ClientMessage::DesktopCapabilities {request_id,version,capabilities} => {
                        if negotiated || version != desktop_caps::VERSION || uuid::Uuid::parse_str(&request_id).is_err() {
                            Err("INVALID_REQUEST")
                        } else {
                            let offered = offered_caps(&service,&authority,p,carrier.as_ref());
                            caps = capabilities.intersection(offered, carrier.as_ref().is_some_and(DesktopCarrierContext::datagrams_available));
                            // Publish the negotiated video datagram modes to the
                            // QUIC pump so the very next frame obeys them.
                            if let Some(carrier) = carrier.as_ref() {
                                carrier.negotiate_desktop_video(caps.fec_rs_v2(), caps.relay_video_datagram());
                            }
                            let response = json!({"type":"desktop_capabilities_ok","requestId":request_id,"version":desktop_caps::VERSION,"capabilities":&caps});
                            if !send_json(&tx,response) { break; }
                            negotiated = true;
                            log::info!("operation=desktop_capabilities version=1 stable_code=OK");
                            if let Some(live) = &stream {
                                if (caps.reliable_cursor() || caps.separate_cursor()) && !send_json(&tx,stream_meta(live,&caps)) { break; }
                            }
                            Ok(())
                        }
                    }
                    ClientMessage::SetVisibility {visible: requested} => {
                        if !caps.visibility_pause { Err("INVALID_REQUEST") }
                        else {
                            visible = requested;
                            hidden_since = (!visible)
                                .then(|| hidden_since.unwrap_or_else(tokio::time::Instant::now));
                            let woke = if visible && service.is_native() {
                                tokio::task::spawn_blocking(|| {
                                    host_state::wake_display_if_needed("visibility_resume")
                                })
                                .await
                                .unwrap_or(false)
                            } else {
                                false
                            };
                            let paused = !visible || host_blocks_capture(host) || restore.is_some();
                            frame_fence.update(paused, false);
                            if let Some(live) = &stream {
                                live.session.set_paused(paused);
                                if woke && !paused {
                                    live.session.request_keyframe();
                                }
                            }
                            log::info!("operation=desktop_set_visibility visible={visible} stable_code=OK");
                            Ok(())
                        }
                    }
                    ClientMessage::DesktopUnlock {request_id,..} => {
                        if uuid::Uuid::parse_str(&request_id).is_err() { Err("INVALID_REQUEST") }
                        else {
                            if service.is_native()
                                && host_state::snapshot().state == host_state::State::Locked
                            {
                                let _ = tokio::task::spawn_blocking(|| {
                                    host_state::wake_display_now("unlock_attempt")
                                })
                                .await;
                            }
                            send_action_result(&tx,&request_id,"desktop_unlock",Err("UNLOCK_OS_DENIED")).await;
                            Ok(())
                        }
                    }
                    ClientMessage::SetDisconnectPolicy {request_id,mode} => {
                        if uuid::Uuid::parse_str(&request_id).is_err() { Err("INVALID_REQUEST") }
                        else {
                            let result = if !caps.disconnect_lock { Err("INVALID_REQUEST") }
                            else if !service.control_enabled() || !service.opt_ins().disconnect_lock_allowed
                                || p.is_legacy() || authority.require_scope(p,"screen.control").is_err()
                            { Err("CONTROL_DISABLED") }
                            else {
                                match mode.as_str() {
                                    "lock" if desktop_disconnect_policy::available() => disconnect.set_mode(p.device_id(), DisconnectPolicyMode::Lock).map(|_| None),
                                    "lock" => Err("SYSTEM_ACTION_DENIED"),
                                    "none" => disconnect.set_mode(p.device_id(), DisconnectPolicyMode::None).map(|_| None),
                                    _ => Err("INVALID_REQUEST"),
                                }
                            };
                            send_action_result(&tx,&request_id,"set_disconnect_policy",result).await;
                            Ok(())
                        }
                    }
                    ClientMessage::CopyImageToClipboard {request_id,png_base64} => {
                        if uuid::Uuid::parse_str(&request_id).is_err() { Err("INVALID_REQUEST") }
                        else {
                            let result = if !caps.clipboard_image { Err("INVALID_REQUEST") }
                                else { copy_image(png_base64,&authority,p,&service).await };
                            send_action_result(&tx,&request_id,"copy_image_to_clipboard",result).await;
                            Ok(())
                        }
                    }
                    ClientMessage::SetAudio {request_id, enabled} => {
                        if !caps.audio_opus() || uuid::Uuid::parse_str(&request_id).is_err() {
                            Err("INVALID_REQUEST")
                        } else {
                            let grant = enabled.then(|| service.audio_consent()).flatten();
                            let code = if enabled && grant.is_none() { Some("AUDIO_DISABLED") }
                                else if enabled && !carrier.as_ref().is_some_and(DesktopCarrierContext::datagrams_available) {
                                    Some("AUDIO_UNAVAILABLE")
                                } else { None };
                            audio_requested = if code.is_none() { grant } else { None };
                            audio_notice = None;
                            audio_request_id = None;
                            if let Some(live) = &stream { live.session.set_audio_grant(audio_requested.clone()); }
                            if audio_requested.is_some() && stream.is_some() && visible && !host_blocks_capture(host) {
                                audio_request_id = Some(request_id);
                            } else {
                                // No native source is running yet (or this is a stop/denial).
                                if !send_json(&tx, audio_state(Some(&request_id), false, 0, code)) { break; }
                            }
                            Ok(())
                        }
                    }
                    // T15: one lease per host. `off` releases; a mode creates the
                    // display, waits for CoreGraphics to enumerate it and then
                    // moves the live stream onto it. Every failure keeps the
                    // physical display and reports `unavailable` with a code.
                    ClientMessage::SetVirtualDisplay {request_id, mode, viewport_width_pt, viewport_height_pt, move_windows} => {
                        if uuid::Uuid::parse_str(&request_id).is_err() { Err("INVALID_REQUEST") }
                        else {
                            handle_set_virtual_display(SetVirtualDisplayRequest {
                                request_id: &request_id, mode: &mode, viewport_width_pt, viewport_height_pt, move_windows,
                            }, &mut VirtualDisplayContext {
                                stream: &mut stream, input: &mut input, tx: &tx, authority: &authority, principal: p,
                                service: &service, id, control_active, caps: &caps, frame_fence: &frame_fence,
                                owner: &owner, admission_cancel: &admission_cancel, ticket_cancel: &cancel,
                                display_grant: &mut display_grant, restore: &mut restore,
                            }).await
                        }
                    }
                    ClientMessage::SystemKey {request_id,..} | ClientMessage::DictationText {request_id,..} if uuid::Uuid::parse_str(&request_id).is_err() => {
                        Err("INVALID_REQUEST")
                    }
                    ClientMessage::SystemKey {request_id,key} => {
                        let allowed = caps.system_keys.iter().any(|offered| offered == key.wire());
                        if queue_macos_action(&tx,request_id,"system_key",Some(key),String::new(),allowed,&stream,&mut input,&authority,p,&service).await
                            && !control_active {
                            control_active=true;
                            service.controller_active(id);
                            lock_proof = service.disconnect_lock_proof();
                            disconnect.controller_connected(id,p.device_id());
                            if !send_json(&tx,json!({"type":"control_state","enabled":true,"active":true})){break}
                        }
                        Ok(())
                    }
                    ClientMessage::DictationText {request_id,text} => {
                        let allowed = caps.dictation && macos_actions::valid_dictation(&text);
                        if queue_macos_action(&tx,request_id,"dictation_text",None,text,allowed,&stream,&mut input,&authority,p,&service).await
                            && !control_active {
                            control_active=true;
                            service.controller_active(id);
                            lock_proof = service.disconnect_lock_proof();
                            disconnect.controller_connected(id,p.device_id());
                            if !send_json(&tx,json!({"type":"control_state","enabled":true,"active":true})){break}
                        }
                        Ok(())
                    }
                    ClientMessage::Start { .. } if host_blocks_capture(host_state::snapshot()) => Err("SCREEN_UNSUPPORTED"),
                    ClientMessage::Start {display,fps,max_width,quality,codec,bitrate,features} => {
                        if service.is_native() {
                            let _ = tokio::task::spawn_blocking(|| {
                                host_state::wake_display_if_needed("stream_start")
                            })
                            .await;
                        }
                        let requested_codec = codec.unwrap_or(StreamCodec::Jpeg);
                        let requested_bitrate = bitrate.unwrap_or(0);
                        let is_relayed = carrier.as_ref().is_some_and(DesktopCarrierContext::is_relayed);
                        let clamped_target_bitrate = screen::clamp_bitrate_kbps(Some(requested_bitrate));
                        let initial_bitrate_kbps = desktop_probe_cap(
                            is_relayed, clamped_target_bitrate, None, max_width.unwrap_or(1920),
                        );
                        match screen::list_displays_async().await {
                            Err(e) => Err(e.code()),
                            Ok(displays) if !displays.iter().any(|d|d.id==display) => Err("DISPLAY_NOT_FOUND"),
                            Ok(displays) => {
                                drop_controller(&mut input,&mut control_active,&service,id);
                                clipboard_follow.stop();
                                stop_stream(&mut stream,&service,id,"OK");
                                frame_fence.update(!visible || host_blocks_capture(host), true);
                                record_desktop_loss_permille(0);
                                match start_session(StreamConfig {
                                    display:display.clone(),
                                    fps:fps.unwrap_or(0),
                                    max_width:max_width.unwrap_or(1920),
                                    quality:quality.unwrap_or(80),
                                    queue_capacity:2,
                                    codec:requested_codec,
                                    bitrate_kbps:requested_bitrate,
                                    initial_bitrate_kbps,
                                }) {
                                    Err(e) => Err(e.code()),
                                    Ok((session,receiver)) => {
                                        // The session reports the codec it actually negotiated.
                                        let codec = session.codec();
                                        let fps = screen::clamp_fps(codec, Some(fps.unwrap_or(0)));
                                        let bitrate_kbps = screen::clamp_bitrate_kbps(Some(requested_bitrate));
                                        service.viewer_started(id,display.clone());
                                        log::info!(
                                            "operation=desktop_stream_start stable_code=OK codec={} requested_codec={} fps={} bitrate_kbps={}",
                                            codec.as_str(),requested_codec.as_str(),fps,bitrate_kbps
                                        );
                                        if let Some(start_kbps) = initial_bitrate_kbps.filter(|_| codec.is_video()) {
                                            log::info!(
                                                "operation=desktop_relay_initial_bitrate stable_code=OK phase=start initial_bitrate_kbps={start_kbps} target_bitrate_kbps={bitrate_kbps}"
                                            );
                                        }
                                        if requested_codec != codec {
                                            log::warn!(
                                                "desktop_h264_fallback requested={} codec={}",
                                                requested_codec.as_str(),codec.as_str()
                                            );
                                        }
                                        // Feature negotiation (plan §0): the host lists a capability
                                        // only when the client declared it AND the host can do it now.
                                        // `ltr` needs a video codec whose encoder lists EnableLTR
                                        // (probed per codec before this meta, no encoder needed yet).
                                        // `delayAbr` needs nothing from the encoder.
                                        let client_features = features;
                                        let host_ltr = match codec {
                                            StreamCodec::H264 => screen::ltr_supported(screen::VideoCodec::H264),
                                            StreamCodec::Hevc => screen::ltr_supported(screen::VideoCodec::Hevc),
                                            StreamCodec::Jpeg => false,
                                        };
                                        let features: Vec<&str> = [
                                            ("ltr", host_ltr),
                                            ("delayAbr", true),
                                        ]
                                        .into_iter()
                                        .filter(|(name, capable)| {
                                            *capable && client_features.iter().any(|f| f == name)
                                        })
                                        .map(|(name, _)| name)
                                        .collect();
                                        let ltr = features.contains(&"ltr");
                                        let delay_abr = features.contains(&"delayAbr");
                                        session.set_client_features(ltr, delay_abr);
                                        log::info!(
                                            "operation=desktop_features stable_code=OK ltr={ltr} delay_abr={delay_abr}"
                                        );
                                        let cursor_hidden=session.cursor_hidden();
                                        if !visible || host_blocks_capture(host) { session.set_paused(true); }
                                        // Audio requested before `start` is honoured on the new
                                        // stream (only when its capability is still negotiated).
                                        if let Some(grant) = audio_requested.as_ref().filter(|grant| grant.is_current()) {
                                            session.set_audio_grant(Some(grant.clone()));
                                        }
                                        audio_notice = None;
                                        let meta = json!({"type":"meta","displays":displays,"display":display,"fps":fps,"codec":codec.as_str(),"bitrate":bitrate_kbps,"maxWidth":max_width.unwrap_or(1920),"cursorHidden":cursor_hidden,"features":features});
                                        let live = LiveStream {
                                            session, receiver, display: display.clone(), features: features.clone(), meta,
                                            cursor_epoch: next_cursor_epoch(), cursor_seq: 0, cursor_datagram_seq: 0,
                                            cursor_gate: screen::cursor::CursorGate::default(),
                                        };
                                        if !send_json(&tx, stream_meta(&live, &caps)) {break}
                                        if restore.as_deref() == Some(display.as_str()) { restore = None; }
                                        stream=Some(live);
                                        if !send_json(&tx,json!({"type":"control_state","enabled":service.control_enabled(),"active":false})) {break}
                                        Ok(())
                                    }
                                }
                            }
                        }
                    }
                    ClientMessage::SwitchDisplay{display} => {
                        match stream.as_mut() {
                            Some(live) => match switch_live_display(live, &display, &mut input, &tx,
                                &authority, p, &service, id, control_active, &caps, &frame_fence).await {
                                SwitchOutcome::Switched => {
                                    restore = None;
                                    Ok(())
                                },
                                SwitchOutcome::Failed(code) => Err(code),
                                SwitchOutcome::Closed => break,
                            },
                            None => Err("DISPLAY_NOT_FOUND"),
                        }
                    }
                    ClientMessage::Reconfigure{fps,max_width,bitrate,quality} => {
                        let is_relayed = carrier.as_ref().is_some_and(DesktopCarrierContext::is_relayed);
                        match &mut stream {
                            None => Err("INVALID_REQUEST"),
                            Some(live) => match live.session.reconfigure(fps,max_width,bitrate,quality) {
                                Err(e) => Err(e.code()),
                                Ok(settings) => match screen::list_displays_async().await {
                                    Err(e) => Err(e.code()),
                                    Ok(displays) => {
                                        // Only a first start or a *changed* target
                                        // bitrate applies the initial cap; an
                                        // fps/quality-only reconfigure must not
                                        // reset a rate the ABR already climbed to.
                                        let previous_target = live.meta["bitrate"].as_u64().map(|v| v as u32);
                                        if let Some(start_kbps) = desktop_probe_cap(is_relayed, settings.bitrate_kbps, previous_target, settings.max_width)
                                            .filter(|_| live.session.codec().is_video())
                                        {
                                            live.session.cap_effective_bitrate(start_kbps);
                                            log::info!(
                                                "operation=desktop_relay_initial_bitrate stable_code=OK phase=reconfigure initial_bitrate_kbps={start_kbps} target_bitrate_kbps={}",
                                                settings.bitrate_kbps
                                            );
                                        }
                                        log::info!(
                                            "operation=desktop_stream_reconfigure stable_code=OK fps={} max_width={} bitrate_kbps={} quality={}",
                                            settings.fps,settings.max_width,settings.bitrate_kbps,settings.quality
                                        );
                                        live.meta = json!({"type":"meta","displays":displays,"display":live.display,"fps":settings.fps,"codec":live.session.codec().as_str(),"bitrate":settings.bitrate_kbps,"maxWidth":settings.max_width,"cursorHidden":live.session.cursor_hidden(),"features":live.features});
                                        if !send_json(&tx,stream_meta(live,&caps)){break}
                                        Ok(())
                                    }
                                }
                            }
                        }
                    }
                    ClientMessage::ClipboardSet{text} => {
                        if !screen::clipboard_payload_within_limit(&text) {
                            log::warn!(
                                "operation=desktop_clipboard_set stable_code=TOO_LARGE"
                            );
                            Err("INVALID_REQUEST")
                        } else {
                            match clipboard.write_text(&text) {
                                Ok(()) => {
                                    clipboard_follow.known(&text, clipboard.change_count().ok().flatten());
                                    log::info!(
                                        "operation=desktop_clipboard_set stable_code=OK"
                                    );
                                    Ok(())
                                }
                                Err(error) => {
                                    log::warn!(
                                        "operation=desktop_clipboard_set stable_code={}",
                                        error.code()
                                    );
                                    Err(error.code())
                                }
                            }
                        }
                    }
                    ClientMessage::ClipboardGet => {
                        clipboard_follow.begin(&*clipboard);
                        // Counted before reading: a copy in between is sent again, not lost.
                        let change = clipboard.change_count().ok().flatten();
                        match clipboard.read_text() {
                            Ok(text) if screen::clipboard_payload_within_limit(&text) => {
                                clipboard_follow.known(&text, change);
                                log::info!(
                                    "operation=desktop_clipboard_get stable_code=OK"
                                );
                                if !send_clipboard_sync(&tx,&text) {break}
                                Ok(())
                            }
                            Ok(_) => {
                                log::warn!(
                                    "desktop_clipboard_get stable_code=TOO_LARGE",

                                );
                                Err("INVALID_REQUEST")
                            }
                            Err(error) => {
                                log::warn!(
                                    "desktop_clipboard_get stable_code={}",
                                    error.code()
                                );
                                Err(error.code())
                            }
                        }
                    }
                    ClientMessage::Keyframe => { if let Some(live)=&stream {live.session.request_keyframe();Ok(())} else {Err("INVALID_REQUEST")} }
                    ClientMessage::Recover { .. } => {
                        // View-only continuity repair; same permission as stats.
                        match &stream {
                            None => Err("INVALID_REQUEST"),
                            Some(live) => {
                                log::info!(
                                    "operation=desktop_recover stable_code=OK ltr={}",
                                    live.features.contains(&"ltr")
                                );
                                live.session.request_recovery();
                                Ok(())
                            }
                        }
                    }
                    ClientMessage::Stats{acked_seq,lost_frames,received_frames,jitter_ms,rtt_ms,ltr_acks,queue_ms,trend_ms} => {
                        // View-only telemetry: no `screen.control` required.
                        match &stream {
                            None => Ok(()),
                            Some(live) => {
                                // Acknowledged LTR tokens only count when `ltr` was negotiated.
                                if live.features.contains(&"ltr") {
                                    if let Some(tokens) = ltr_acks.as_deref() {
                                        live.session.acknowledge_ltr(tokens);
                                    }
                                }
                                let permille=live.session.report_stats(screen::ClientStats {
                                    acked_seq,lost_frames,received_frames,jitter_ms,rtt_ms,
                                    queue_ms,trend_ms,
                                });
                                record_desktop_loss_permille(permille);
                                log::debug!(
                                    "desktop_stats loss_permille={permille} rtt_ms={rtt_ms} jitter_ms={jitter_ms} queue_ms={queue_ms:?} trend_ms={trend_ms:?}",

                                );
                                Ok(())
                            }
                        }
                    }
                    ClientMessage::Stop => { end_reason = "client_stopped"; close=DesktopClose::stopped(); break; }
                    msg => {
                        if stream.is_some()
                            && service.is_native()
                            && !host_blocks_capture(host)
                            && should_probe_input_wake(
                                &mut last_input_wake_probe,
                                tokio::time::Instant::now(),
                            )
                        {
                            let woke = tokio::task::spawn_blocking(|| {
                                host_state::wake_display_if_needed("remote_input")
                            })
                            .await
                            .unwrap_or(false);
                            if woke {
                                if let Some(live) = &stream {
                                    live.session.request_keyframe();
                                }
                            }
                        }
                        let result=inject(msg,&stream,&mut input,&authority,p,caps.input_v2);
                        if result.is_ok() && !control_active {
                            control_active=true;
                            clipboard_follow.begin(&*clipboard);
                            service.controller_active(id);
                            lock_proof = service.disconnect_lock_proof();
                            disconnect.controller_connected(id,p.device_id());
                            if !send_json(&tx,json!({"type":"control_state","enabled":true,"active":true})){break}
                        }
                        if let Err(rejected)=&result {
                            log::warn!("operation=desktop_input_rejected stable_code={}",rejected);
                        }
                        result
                    }
                };
                if let Err(e)=result {if !send_access_error(&tx,AccessFailure::new(e,if is_input{"screen.control"}else{"screen.view"})){break}}
            }
            // Last on purpose: anything already received is handled first and
            // counts as an answer, even after the loop was busy for a while.
            _ = heartbeat.tick() => {
                if unanswered_heartbeats >= MAX_UNANSWERED_HEARTBEATS {
                    end_reason = "client_lost";
                    unexpected_disconnect = true;
                    close.code = 1001;
                    close.reason = "client lost";
                    break;
                }
                unanswered_heartbeats += 1;
                if !send_heartbeat(&tx) { break; }
            }
        }
    }
    log::info!(
        "operation=desktop_session_end reason={end_reason} close_code={} hidden_ms={} idle_ms={}",
        close.code,
        hidden_since.map_or(0, |since| since.elapsed().as_millis()),
        last_inbound.elapsed().as_millis()
    );
    // Lease lifecycle: this viewer's virtual display ends with its session.
    frame_fence.update(true, false);
    let _ = tokio::task::spawn_blocking(move || drop(owner)).await;
    stop_stream(
        &mut stream,
        &service,
        id,
        close
            .error
            .as_ref()
            .and_then(|error| error["code"].as_str())
            .unwrap_or("OK"),
    );
    drop(input);
    if unexpected_disconnect
        && negotiated
        && caps.disconnect_lock
        && control_active
        && close.error.is_none()
    {
        if let (Some(p), Some(proof)) = (principal.clone(), lock_proof) {
            disconnect.controller_disconnected(id, move || {
                proof.is_current()
                    && authority.require_scope(&p, "screen.control").is_ok()
                    && authority.require_scope(&p, "screen.view").is_ok()
            });
        } else {
            disconnect.controller_removed(id);
        }
    } else {
        disconnect.controller_removed(id);
    }
    report_media_drops(&mut video_drops, &mut audio_drops);
    let _ = close_tx.send(close);
    drop(tx);
    let _ = writer.await;
}

fn stop_stream(stream: &mut Option<LiveStream>, service: &DesktopService, id: u64, code: &str) {
    if let Some(live) = stream.take() {
        log::info!("operation=desktop_stream_stop stable_code={code}");
        drop(live);
    }
    record_desktop_loss_permille(0);
    service.viewer_stopped(id);
}
async fn queue_macos_action(
    tx: &mpsc::Sender<Outbound>,
    request_id: String,
    action: &'static str,
    key: Option<SystemKey>,
    text: String,
    allowed: bool,
    stream: &Option<LiveStream>,
    input: &mut Option<InputController>,
    authority: &Arc<RemoteAccessAuthority>,
    principal: &RemotePrincipal,
    service: &DesktopService,
) -> bool {
    let result: DesktopResult<oneshot::Receiver<Result<(), screen::ScreenError>>> = (|| {
        if !allowed {
            return Err("INVALID_REQUEST");
        }
        check_native_action(authority, principal, service)?;
        let display = &stream.as_ref().ok_or("INVALID_REQUEST")?.display;
        #[cfg(target_os = "macos")]
        {
            let controller = ensure_controller(input, authority, principal)?;
            let (reply, result) = oneshot::channel();
            controller.macos_action(display, key, text, reply)?;
            Ok(result)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (display, key, text, input);
            Err("SCREEN_UNSUPPORTED")
        }
    })();
    match result {
        Ok(result) => {
            log::info!("operation=desktop_action action={action} stable_code=QUEUED");
            let tx = tx.clone();
            tokio::spawn(async move {
                let result = match result.await {
                    Ok(Ok(())) => Ok(None),
                    Ok(Err(e)) if e.code() == "INPUT_PERMISSION_REQUIRED" => Err(e.code()),
                    _ => Err("SYSTEM_ACTION_DENIED"),
                };
                send_action_result(&tx, &request_id, action, result).await;
            });
            true
        }
        Err(code) => {
            send_action_result(tx, &request_id, action, Err(code)).await;
            false
        }
    }
}

fn ensure_controller<'a>(
    input: &'a mut Option<InputController>,
    authority: &Arc<RemoteAccessAuthority>,
    principal: &RemotePrincipal,
) -> DesktopResult<&'a InputController> {
    if input.is_none() {
        let authority = Arc::clone(authority);
        let principal = principal.clone();
        *input = Some(
            InputController::with_authorization(Some(Arc::new(move || {
                authority
                    .require_scope(&principal, "screen.control")
                    .is_ok()
            })))
            .map_err(|e| e.code())?,
        )
    }
    input.as_ref().ok_or("INPUT_PERMISSION_REQUIRED")
}

fn inject(
    msg: ClientMessage,
    stream: &Option<LiveStream>,
    input: &mut Option<InputController>,
    authority: &Arc<RemoteAccessAuthority>,
    principal: &RemotePrincipal,
    input_v2: bool,
) -> DesktopResult<()> {
    let display = &stream.as_ref().ok_or("INVALID_REQUEST")?.display;
    let controller = ensure_controller(input, authority, principal)?;
    if input_v2 {
        controller.enable_input_v2();
    }
    let result = match msg {
        ClientMessage::Pointer { display: d, u, v } if &d == display => {
            controller.pointer_move(display, u, v)
        }
        ClientMessage::Button {
            button,
            down,
            display: button_display,
            u,
            v,
            modifiers,
        } => {
            if button_display
                .as_deref()
                .is_some_and(|value| value != display)
            {
                return Err("INVALID_REQUEST");
            }
            let coordinate = u.zip(v);
            if u.is_some() != v.is_some() {
                return Err("INVALID_REQUEST");
            }
            if coordinate.is_some() && button_display.is_none() {
                return Err("INVALID_REQUEST");
            }
            if input_v2 {
                controller.button_v2(display, button, down, coordinate, modifiers)
            } else {
                controller.button(display, button, down)
            }
        }
        ClientMessage::Click {
            display: d,
            button,
            count,
            u,
            v,
            modifiers,
        } if &d == display => {
            if u.is_some() != v.is_some() {
                return Err("INVALID_REQUEST");
            }
            if input_v2 {
                controller.click_v2(display, button, count, u.zip(v), modifiers)
            } else {
                controller.click(display, &button, count)
            }
        }
        ClientMessage::Scroll {
            display: d,
            dx,
            dy,
            unit,
            modifiers,
        } if &d == display => {
            controller.scroll_v2(display, dx, dy, unit == Some(ScrollUnit::Pixel), modifiers)
        }
        ClientMessage::Key {
            code,
            down,
            modifiers,
            physical,
        } => controller.key(display, &code, down, modifiers, physical),
        ClientMessage::Modifiers { modifiers } => controller.set_modifiers(display, modifiers),
        ClientMessage::Text { text } => controller.text(display, &text),
        _ => return Err("INVALID_REQUEST"),
    };
    result.map_err(|e| e.code())
}

/// Minimum interval between screensaver/display-sleep wake probes on the hot
/// remote-input path so 60-120 Hz pointer streams do not repeatedly schedule
/// blocking native probes while the desktop is already awake.
const INPUT_WAKE_PROBE_INTERVAL: Duration = Duration::from_millis(250);

fn should_probe_input_wake(
    last_probe: &mut Option<tokio::time::Instant>,
    now: tokio::time::Instant,
) -> bool {
    if last_probe
        .is_some_and(|prev| now.saturating_duration_since(prev) < INPUT_WAKE_PROBE_INTERVAL)
    {
        return false;
    }
    *last_probe = Some(now);
    true
}

/// Conservative starting bitrate (kbps) for relayed desktop streams so a new
/// or reconfigured stream does not immediately saturate a 5G/relay link with
/// 4 Mbps before ABR measures the path. The user's configured target ceiling
/// stays intact so ABR ramps up once the link proves clean.
///
/// Raised from 1.5 Mbps: with the reliable relay stream + VideoBacklog the
/// 1.5 Mbps start landed in a low-bitrate trap the ABR rarely climbed out of
/// at 60–120 fps. 2.4 Mbps still leaves headroom on a relay while starting
/// sharp enough for interactive text.
const RELAY_INITIAL_BITRATE_KBPS: u32 = 2_400;

/// Returns the initial bitrate cap (kbps) to apply for a desktop stream on this
/// transport path. Direct connections start at the full target; relayed paths
/// start capped at [`RELAY_INITIAL_BITRATE_KBPS`].
fn initial_bitrate_cap_for_path(is_relayed: bool, target_bitrate_kbps: u32) -> Option<u32> {
    is_relayed.then(|| target_bitrate_kbps.min(RELAY_INITIAL_BITRATE_KBPS))
}

/// Cap for the `reconfigure` path.
///
/// Only the first start (`previous_target == None`) or a *changed* target
/// bitrate (a higher one is re-capped conservatively, a lower one is
/// respected as-is) applies the relayed initial cap. An unchanged target must
/// return `None` so an ABR rate that already climbed back up is never reset to
/// the initial value by an fps/quality-only reconfigure.
fn reconfigure_bitrate_cap(
    target_bitrate_kbps: u32,
    previous_target_kbps: Option<u32>,
    is_relayed: bool,
) -> Option<u32> {
    if previous_target_kbps == Some(target_bitrate_kbps) {
        return None;
    }
    initial_bitrate_cap_for_path(is_relayed, target_bitrate_kbps)
}

/// Start a larger canvas with enough bits for text, without sending a full
/// native-resolution burst before the relay has supplied any feedback. This
/// only sets an upper bound: a reconfigure never raises a congested stream.
fn desktop_probe_cap(
    is_relayed: bool,
    target_kbps: u32,
    previous_kbps: Option<u32>,
    max_width: u32,
) -> Option<u32> {
    let baseline = reconfigure_bitrate_cap(target_kbps, previous_kbps, is_relayed)?;
    let ceiling = match max_width {
        0..=1920 => return Some(baseline),
        1921..=2560 => 4_000,
        _ => 6_000,
    };
    // Probe at most 40% of the requested rate above the legacy starting cap.
    Some(baseline.max((target_kbps / 5 * 2).min(ceiling)))
}

#[test]
fn desktop_probe_preserves_direct_legacy_and_already_measured_rates() {
    assert_eq!(desktop_probe_cap(false, 28_000, None, 3840), None);
    assert_eq!(desktop_probe_cap(true, 5_000, None, 1920), Some(2_400));
    assert_eq!(desktop_probe_cap(true, 1_000, None, 3840), Some(1_000));
    assert_eq!(desktop_probe_cap(true, 10_000, None, 2560), Some(4_000));
    assert_eq!(desktop_probe_cap(true, 18_000, None, 3456), Some(6_000));
    assert_eq!(
        desktop_probe_cap(true, 28_000, Some(18_000), 3840),
        Some(6_000)
    );
    assert_eq!(desktop_probe_cap(true, 28_000, Some(28_000), 3840), None);
}

fn decode_binary_json_frame(bytes: &[u8]) -> Result<String, &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| "binary_non_utf8")?;
    if !text.trim_start().starts_with('{') {
        return Err("binary_non_json");
    }
    Ok(text.to_owned())
}

#[cfg(test)]
#[path = "remote_desktop_shutdown_tests.rs"]
mod shutdown_tests;

#[cfg(test)]
#[path = "remote_desktop_liveness_tests.rs"]
mod liveness_tests;

#[cfg(test)]
#[path = "remote_desktop_tests.rs"]
mod transport_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gate_defaults_and_unsupported() {
        assert_eq!(gate(true, false, false, false), Err("DESKTOP_DISABLED"));
        assert_eq!(gate(true, true, false, true), Err("CONTROL_DISABLED"));
        assert_eq!(gate(false, true, false, false), Err("SCREEN_UNSUPPORTED"));
        assert!(gate(true, true, false, false).is_ok());
    }
    #[test]
    fn ws_messages_parse_and_reject_ambiguous_payloads() {
        for text in [
            r#"{"type":"start","display":"1","maxWidth":1024,"fps":3}"#,
            r#"{"type":"switch_display","display":"2"}"#,
            r#"{"type":"keyframe"}"#,
            r#"{"type":"stop"}"#,
            r#"{"type":"pointer","display":"1","u":0.3,"v":0.4}"#,
            r#"{"type":"button","button":"left","down":true}"#,
            r#"{"type":"click","display":"1","button":"left","count":2}"#,
            r#"{"type":"scroll","display":"1","dx":0,"dy":20}"#,
            r#"{"type":"key","code":"KeyA","down":true,"modifiers":{"shift":true}}"#,
            r#"{"type":"text","text":"hello"}"#,
            r#"{"type":"clipboard_set","text":"hello"}"#,
            r#"{"type":"clipboard_get"}"#,
            r#"{"type":"reconfigure","fps":30,"maxWidth":1920,"bitrate":4000,"quality":80}"#,
            r#"{"type":"reconfigure"}"#,
            r#"{"id":"1","type":"authenticate","payload":{"token":"secret"}}"#,
        ] {
            assert!(
                serde_json::from_str::<ClientMessage>(text).is_ok(),
                "{text}"
            );
        }
        // `maxWidth` is camelCase on the wire; snake_case is rejected.
        assert!(serde_json::from_str::<ClientMessage>(
            r#"{"type":"reconfigure","max_width":1920}"#
        )
        .is_err());
        // Reconfigure fields are optional but typed.
        assert!(
            serde_json::from_str::<ClientMessage>(r#"{"type":"reconfigure","fps":-1}"#).is_err()
        );
        assert!(
            serde_json::from_str::<ClientMessage>(r#"{"type":"clipboard_set","text":42}"#).is_err()
        );
        assert!(serde_json::from_str::<ClientMessage>(
            r#"{"type":"start","display":"1","token":"bad"}"#
        )
        .is_err());
        assert!(serde_json::from_str::<ClientMessage>(
            r#"{"type":"pointer","display":"1","u":null,"v":0}"#
        )
        .is_err());
    }
    #[tokio::test]
    async fn congested_writer_rechecks_epoch_after_capacity_returns() {
        struct BusySink {
            ready: bool,
            sent: Vec<Message>,
        }
        impl Sink<Message> for BusySink {
            type Error = ();
            fn poll_ready(
                self: Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> Poll<Result<(), ()>> {
                if self.ready {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            }
            fn start_send(mut self: Pin<&mut Self>, value: Message) -> Result<(), ()> {
                self.sent.push(value);
                Ok(())
            }
            fn poll_flush(
                self: Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> Poll<Result<(), ()>> {
                Poll::Ready(Ok(()))
            }
            fn poll_close(
                self: Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
            ) -> Poll<Result<(), ()>> {
                self.poll_flush(cx)
            }
        }
        let fence = FrameFence::default();
        let stale = fence.epoch();
        let mut sink = BusySink {
            ready: false,
            sent: Vec::new(),
        };
        {
            let send = fence.send(&mut sink, Message::Binary(vec![1].into()), stale);
            tokio::pin!(send);
            assert!(futures_util::poll!(&mut send).is_pending());
        }
        fence.update(true, false);
        fence.update(false, false);
        sink.ready = true;
        fence
            .send(&mut sink, Message::Binary(vec![1].into()), stale)
            .await
            .unwrap();
        fence
            .send(&mut sink, Message::Binary(vec![2].into()), fence.epoch())
            .await
            .unwrap();
        assert!(matches!(sink.sent.as_slice(), [Message::Binary(bytes)] if bytes.as_ref() == [2]));
    }

    #[tokio::test]
    async fn full_video_queue_drops_without_waiting_and_requests_keyframe() {
        let (tx, mut rx) = mpsc::channel(1);
        tx.try_send(Outbound::Plain(Message::Binary(vec![1].into())))
            .unwrap();
        let recovered = std::sync::atomic::AtomicBool::new(false);
        let was_repair = std::sync::atomic::AtomicBool::new(true);
        // A non-desktop packet is never classified as a repair frame.
        assert!(send_frame(&tx, vec![2], 0, |repair| {
            was_repair.store(repair, Ordering::SeqCst);
            recovered.store(true, Ordering::SeqCst)
        }));
        assert!(recovered.load(Ordering::SeqCst));
        assert!(!was_repair.load(Ordering::SeqCst));
        assert!(
            matches!(rx.try_recv(),Ok(Outbound::Plain(Message::Binary(bytes))) if bytes.as_ref()==[1])
        );
        assert!(rx.try_recv().is_err());
        drop(rx);
        assert!(!send_frame(&tx, vec![3], 0, |_| panic!(
            "closed transport is not pressure"
        )));
    }

    /// RV-008: the dropped packet is classified so the caller can bypass the
    /// coalesce window when the lost frame was itself the repair.
    #[tokio::test]
    async fn dropped_repair_frames_are_recognized_and_bypass_the_window() {
        fn packet(header: &str) -> Vec<u8> {
            let mut out = (header.len() as u32).to_be_bytes().to_vec();
            out.extend_from_slice(header.as_bytes());
            out.extend_from_slice(b"media");
            out
        }
        let refresh = packet(
            r#"{"type":"h264","display":"1","seq":4,"w":2,"h":2,"key":false,"ps":[],"len":5,"recovery":true}"#,
        );
        let idr = packet(
            r#"{"type":"h264","display":"1","seq":5,"w":2,"h":2,"key":true,"ps":[4,4],"len":9}"#,
        );
        let delta = packet(
            r#"{"type":"h264","display":"1","seq":6,"w":2,"h":2,"key":false,"ps":[],"len":5}"#,
        );
        let jpeg_key = packet(r#"{"type":"key","display":"1","seq":7,"w":2,"h":2,"tiles":[]}"#);
        let jpeg_tiles = packet(r#"{"type":"tiles","display":"1","seq":8,"w":2,"h":2,"tiles":[]}"#);
        assert!(
            dropped_packet_is_repair(&refresh),
            "LTR refresh is a repair frame"
        );
        assert!(dropped_packet_is_repair(&idr), "IDR is a repair frame");
        assert!(!dropped_packet_is_repair(&delta), "a delta is not");
        assert!(dropped_packet_is_repair(&jpeg_key));
        assert!(!dropped_packet_is_repair(&jpeg_tiles));
        assert!(!dropped_packet_is_repair(b"xx"));
        // The classification is what reaches the caller: a dropped refresh
        // reports `true`, a dropped delta reports `false`.
        for (bytes, expected) in [(refresh, true), (delta, false)] {
            let (tx, rx) = mpsc::channel(1);
            tx.try_send(Outbound::Plain(Message::Binary(vec![1].into())))
                .unwrap();
            let seen = std::sync::atomic::AtomicBool::new(!expected);
            assert!(send_frame(&tx, bytes, 0, |repair| seen.store(repair, Ordering::SeqCst)));
            assert_eq!(seen.load(Ordering::SeqCst), expected);
            drop(rx);
        }
    }
    #[test]
    fn binary_json_pointer_frame_decodes_cleanly_and_rejects_non_json() {
        let pointer = br#"{"type":"pointer","display":"macos:1","u":0.25,"v":0.75}"#;
        let text = decode_binary_json_frame(pointer).expect("valid UTF-8 JSON binary frame");
        assert!(serde_json::from_str::<ClientMessage>(&text).is_ok());

        assert_eq!(
            decode_binary_json_frame(&[0xff, 0xfe]),
            Err("binary_non_utf8")
        );
        assert_eq!(
            decode_binary_json_frame(b"not-json"),
            Err("binary_non_json")
        );
    }

    #[test]
    fn relay_initial_bitrate_cap_applies_only_to_relayed_paths_and_respects_lower_targets() {
        assert_eq!(initial_bitrate_cap_for_path(false, 4_000), None);
        assert_eq!(initial_bitrate_cap_for_path(false, 1_200), None);
        assert_eq!(
            initial_bitrate_cap_for_path(true, 4_000),
            Some(RELAY_INITIAL_BITRATE_KBPS)
        );
        assert_eq!(initial_bitrate_cap_for_path(true, 1_000), Some(1_000));
        assert!(
            (2_400..=2_400).contains(&RELAY_INITIAL_BITRATE_KBPS),
            "relayed initial cap must be 2400 kbps"
        );
    }

    /// The `reconfigure` path must only apply the relayed initial cap when the
    /// target bitrate actually changes or on first start; an unchanged target
    /// must never reset an ABR rate that already climbed back up.
    #[test]
    fn reconfigure_cap_applies_only_when_target_bitrate_changes() {
        assert_eq!(
            reconfigure_bitrate_cap(4_000, Some(4_000), true),
            None,
            "unchanged target keeps the climbed effective bitrate"
        );
        assert_eq!(
            reconfigure_bitrate_cap(2_400, None, true),
            Some(RELAY_INITIAL_BITRATE_KBPS),
            "first start on a relayed path is capped"
        );
        assert_eq!(
            reconfigure_bitrate_cap(8_000, Some(4_000), true),
            Some(RELAY_INITIAL_BITRATE_KBPS),
            "a higher target on a relay is re-capped conservatively"
        );
        assert_eq!(
            reconfigure_bitrate_cap(1_000, Some(4_000), true),
            Some(1_000),
            "a lower target is respected as-is"
        );
        assert_eq!(
            reconfigure_bitrate_cap(8_000, None, false),
            None,
            "direct paths are never capped"
        );
    }

    #[test]
    fn input_wake_probe_throttles_rapid_pointer_bursts() {
        let mut last = None;
        let t0 = tokio::time::Instant::now();
        assert!(should_probe_input_wake(&mut last, t0));
        assert!(!should_probe_input_wake(
            &mut last,
            t0 + Duration::from_millis(16)
        ));
        assert!(!should_probe_input_wake(
            &mut last,
            t0 + Duration::from_millis(249)
        ));
        assert!(should_probe_input_wake(
            &mut last,
            t0 + Duration::from_millis(250)
        ));
    }

    fn detail_query(
        x: Option<&str>,
        y: Option<&str>,
        w: Option<&str>,
        h: Option<&str>,
    ) -> ScreenshotQuery {
        ScreenshotQuery {
            display: "macos:1".into(),
            format: Some("detail".into()),
            quality: None,
            x: x.map(str::to_owned),
            y: y.map(str::to_owned),
            w: w.map(str::to_owned),
            h: h.map(str::to_owned),
        }
    }

    #[test]
    fn detail_query_accepts_in_bounds_and_rejects_invalid_regions() {
        let full =
            parse_screenshot_request(&detail_query(Some("0"), Some("0"), Some("1"), Some("1")));
        assert!(matches!(
            full,
            Ok(ScreenshotRequest::Detail(region))
                if region.x == 0.0 && region.y == 0.0 && region.w == 1.0 && region.h == 1.0
        ));
        assert!(parse_screenshot_request(&detail_query(
            Some("0.25"),
            Some("0.75"),
            Some("0.75"),
            Some("0.25"),
        ))
        .is_ok());
        for (x, y, w, h) in [
            (None, Some("0"), Some("1"), Some("1")),
            (Some("0"), None, Some("1"), Some("1")),
            (Some("0"), Some("0"), None, Some("1")),
            (Some("0"), Some("0"), Some("1"), None),
        ] {
            assert_eq!(
                parse_screenshot_request(&detail_query(x, y, w, h)).err(),
                Some("INVALID_REQUEST")
            );
        }
        for (x, y, w, h) in [
            ("NaN", "0", "1", "1"),
            ("0", "0", "NaN", "1"),
            ("inf", "0", "1", "1"),
            ("0", "0", "1", "1e309"),
            ("abc", "0", "1", "1"),
            ("0", "0", "0", "1"),
            ("0", "0", "1", "0"),
            ("-0.1", "0", "0.5", "0.5"),
            ("0", "-0.1", "0.5", "0.5"),
            ("0.6", "0", "0.5", "0.5"),
            ("0", "0.6", "0.5", "0.5"),
            ("1", "0", "0.1", "0.1"),
        ] {
            assert_eq!(
                parse_screenshot_request(&detail_query(Some(x), Some(y), Some(w), Some(h))).err(),
                Some("INVALID_REQUEST"),
                "{x},{y},{w},{h}"
            );
        }
        let jpeg = ScreenshotQuery {
            display: "macos:1".into(),
            format: None,
            quality: Some(55),
            x: None,
            y: None,
            w: None,
            h: None,
        };
        assert!(matches!(
            parse_screenshot_request(&jpeg),
            Ok(ScreenshotRequest::Default(ImageFormat::Jpeg {
                quality: 55
            }))
        ));
        let png = ScreenshotQuery {
            display: "macos:1".into(),
            format: Some("png".into()),
            quality: Some(55),
            x: None,
            y: None,
            w: None,
            h: None,
        };
        assert!(matches!(
            parse_screenshot_request(&png),
            Ok(ScreenshotRequest::Default(ImageFormat::Png))
        ));
        let unknown = ScreenshotQuery {
            display: "macos:1".into(),
            format: Some("webp".into()),
            quality: None,
            x: None,
            y: None,
            w: None,
            h: None,
        };
        assert_eq!(
            parse_screenshot_request(&unknown).err(),
            Some("INVALID_REQUEST")
        );
    }

    #[tokio::test]
    async fn info_advertises_clarity_v1_and_detail_requires_view_scope() {
        use axum::{body::to_bytes, routing::get, Router};
        use tower::ServiceExt;

        let authority = Arc::new(RemoteAccessAuthority::for_tests("detail-test-legacy"));
        authority
            .set_public_origin(url::Url::parse("https://desktop.test").unwrap())
            .unwrap();
        let paired = authority
            .pair_device(crate::web::devices::PairRequest {
                code: authority.issue_pairing_code().unwrap().code,
                name: "Detail test phone".into(),
                platform: "test".into(),
            })
            .unwrap();
        authority
            .set_device_scopes(&paired.device_id, vec!["screen.view".into()])
            .unwrap();
        let principal = authority.verify_bearer(&paired.device_token).unwrap();
        let service = DesktopService::for_tests(true, false);
        let app = Router::new()
            .route("/remote/desktop/info", get(info))
            .route("/remote/desktop/screenshot", get(screenshot))
            .layer(Extension(authority.clone()))
            .layer(Extension(principal))
            .layer(Extension(service));

        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/remote/desktop/info")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        let features = body["streamFeatures"].as_array().unwrap();
        assert!(features.iter().any(|feature| feature == "clarityV1"));
        assert!(features.iter().any(|feature| feature == "delayAbr"));

        authority
            .set_device_scopes(&paired.device_id, vec!["view".into()])
            .unwrap();
        let detail = "/remote/desktop/screenshot?display=macos:1&format=detail&x=0&y=0&w=0.5&h=0.5";
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(detail)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(body["code"], "FORBIDDEN");
        assert_eq!(body["capability"], "screen.view");

        authority
            .set_device_scopes(&paired.device_id, vec!["screen.view".into()])
            .unwrap();
        if screen::supported() && !host_state::snapshot().blocks_frames() {
            let invalid =
                "/remote/desktop/screenshot?display=macos:1&format=detail&x=0.9&y=0&w=0.5&h=0.5";
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri(invalid)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let body: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
                    .unwrap();
            assert_eq!(body["error"], "INVALID_REQUEST");
        }
    }
}
