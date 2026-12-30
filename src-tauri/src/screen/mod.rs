//! Blocking remote desktop engine. Transport/auth policy belongs to the host lane.
//!
//! `origin_*` are global desktop points; dimensions are physical pixels. macOS
//! uses Quartz points, while Windows injection translates to native physical
//! coordinates at its boundary. No pixels or input text are written to logs.
#![allow(dead_code, unused_imports)] // Consumed by the separately delivered host adapters.

pub(crate) mod audio;
pub(crate) mod clipboard_follow;
mod codec;
pub(crate) mod cursor;
mod h264;
pub(crate) mod host_state;
pub(crate) mod image_clipboard;
mod input;
pub(crate) mod macos_actions;
pub mod sck;
mod stream;
mod topology;
pub(crate) mod virtual_display;

pub use codec::*;
pub use h264::*;
pub use input::*;
pub use stream::*;
pub use topology::*;

use image::{DynamicImage, RgbaImage};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    /// Native monitor identity, never an enumeration index.
    pub id: String,
    pub name: String,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub scale: f64,
    pub origin_x: i32,
    pub origin_y: i32,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenError {
    Unsupported,
    ScreenPermissionRequired,
    DisplayNotFound,
    CaptureFailed(String),
    InputPermissionRequired,
    InputFailed(String),
}

impl ScreenError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unsupported => "SCREEN_UNSUPPORTED",
            Self::ScreenPermissionRequired => "SCREEN_PERMISSION_REQUIRED",
            Self::DisplayNotFound => "DISPLAY_NOT_FOUND",
            Self::CaptureFailed(_) => "CAPTURE_FAILED",
            Self::InputPermissionRequired => "INPUT_PERMISSION_REQUIRED",
            Self::InputFailed(_) => "INPUT_FAILED",
        }
    }
}

impl std::fmt::Display for ScreenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())?;
        if let Self::CaptureFailed(detail) | Self::InputFailed(detail) = self {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ScreenError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg { quality: u8 },
    Png,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureOptions {
    pub max_width: u32,
    pub format: ImageFormat,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            max_width: 1920,
            format: ImageFormat::Jpeg { quality: 80 },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedImage {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub mime: &'static str,
}

/// Long edge cap for on-demand regional screenshots.
pub const DETAIL_MAX_LONG_EDGE: u32 = 2048;
/// JPEG quality for on-demand regional screenshots.
pub const DETAIL_JPEG_QUALITY: u8 = 94;
/// Hard byte cap for one on-demand regional screenshot (4 MiB).
pub const DETAIL_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Normalized top-left region (0..=1) of a display requested for zoom detail.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetailRegion {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl DetailRegion {
    /// Validates a normalized region; rejects non-finite, non-positive and
    /// out-of-bounds values.
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Option<Self> {
        if ![x, y, w, h].iter().all(|value| value.is_finite()) {
            return None;
        }
        if x < 0.0 || y < 0.0 || w <= 0.0 || h <= 0.0 {
            return None;
        }
        // Clients round endpoints to 6 decimals; allow float representation
        // noise at the 1.0 boundary and clamp during pixel conversion.
        if x + w > 1.0 + 1e-9 || y + h > 1.0 + 1e-9 {
            return None;
        }
        Some(Self { x, y, w, h })
    }
}

/// No native capture dependencies are linked on Linux, including se-server.
/// A missing GUI session (headless/locked macOS) is not supported.
pub fn supported() -> bool {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        #[cfg(target_os = "macos")]
        if !crate::macos_permissions::desktop_session_active() {
            return false;
        }
        xcap::Monitor::all().is_ok_and(|monitors| !monitors.is_empty())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

pub fn list_displays() -> Result<Vec<DisplayInfo>, ScreenError> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        #[cfg(target_os = "macos")]
        if !crate::macos_permissions::desktop_session_active() {
            return Err(ScreenError::Unsupported);
        }
        let monitors = xcap::Monitor::all().map_err(capture_error)?;
        if monitors.is_empty() {
            return Err(ScreenError::Unsupported);
        }
        monitors.iter().map(display_info).collect()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err(ScreenError::Unsupported)
    }
}

/// Physical pixel dimensions of an enumerated display. ScreenCaptureKit works
/// in pixels, so the streaming path resolves geometry from the same
/// `DisplayInfo` values the client sees.
pub(crate) fn display_pixel_size(display_id: &str) -> Result<(u32, u32), ScreenError> {
    list_displays()?
        .into_iter()
        .find(|display| display.id == display_id)
        .map(|display| (display.pixel_width, display.pixel_height))
        .ok_or(ScreenError::DisplayNotFound)
}

/// Maximum UTF-8 payload for one clipboard sync (256 KiB). Enforced on both
/// directions at the transport boundary.
pub const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;

/// True when `text` fits the bounded clipboard wire payload. Length is UTF-8
/// bytes, not characters, so multi-byte text cannot bypass the cap.
pub fn clipboard_payload_within_limit(text: &str) -> bool {
    text.len() <= MAX_CLIPBOARD_BYTES
}

/// Stable non-cryptographic fingerprint used only to suppress clipboard echo
/// loops. The clipboard text itself is never logged or persisted.
pub fn clipboard_fingerprint(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Host clipboard abstraction, injectable so transports can be exercised
/// without touching the real pasteboard.
pub trait Clipboard: Send + Sync {
    fn read_text(&self) -> Result<String, ScreenError>;
    fn write_text(&self, text: &str) -> Result<(), ScreenError>;

    /// Returns the native pasteboard generation when the backend exposes one.
    /// Test/in-process backends may return `None`, in which case the transport
    /// falls back to its bounded text fingerprint.
    fn change_count(&self) -> Result<Option<i64>, ScreenError> {
        Ok(None)
    }

    /// Automatic host-to-device sync has stricter privacy rules than an
    /// explicit clipboard_get request. The system backend rejects concealed or
    /// transient pasteboard items here, while `read_text` remains unrestricted.
    fn read_text_for_sync(&self) -> Result<String, ScreenError> {
        self.read_text()
    }
}

/// Real host clipboard. macOS uses the application pasteboard directly so text
/// remains UTF-8 regardless of the GUI process locale. No other platform is
/// supported today.
pub struct SystemClipboard;

impl Clipboard for SystemClipboard {
    fn read_text(&self) -> Result<String, ScreenError> {
        #[cfg(target_os = "macos")]
        {
            read_text_from_pasteboard(&objc2_app_kit::NSPasteboard::generalPasteboard())
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(ScreenError::Unsupported)
        }
    }

    fn write_text(&self, text: &str) -> Result<(), ScreenError> {
        #[cfg(target_os = "macos")]
        {
            if !clipboard_payload_within_limit(text) {
                return Err(ScreenError::InputFailed("clipboard text too large".into()));
            }
            use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            let value = objc2_foundation::NSString::from_str(text);
            // SAFETY: NSPasteboardTypeString is an immutable framework constant.
            if pasteboard.setString_forType(&value, unsafe { NSPasteboardTypeString }) {
                Ok(())
            } else {
                Err(ScreenError::InputFailed("clipboard write failed".into()))
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = text;
            Err(ScreenError::Unsupported)
        }
    }

    fn change_count(&self) -> Result<Option<i64>, ScreenError> {
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::NSPasteboard;
            Ok(Some(NSPasteboard::generalPasteboard().changeCount() as i64))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(ScreenError::Unsupported)
        }
    }

    fn read_text_for_sync(&self) -> Result<String, ScreenError> {
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::NSPasteboard;
            let pasteboard = NSPasteboard::generalPasteboard();
            if pasteboard_contains_private_type(&pasteboard) {
                return Err(ScreenError::InputFailed(
                    "clipboard content is private".into(),
                ));
            }
            read_text_from_pasteboard(&pasteboard)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(ScreenError::Unsupported)
        }
    }
}

#[cfg(target_os = "macos")]
fn pasteboard_contains_private_type(pasteboard: &objc2_app_kit::NSPasteboard) -> bool {
    use objc2_foundation::NSString;
    let Some(types) = pasteboard.types() else {
        return false;
    };
    let concealed = NSString::from_str("org.nspasteboard.ConcealedType");
    let transient = NSString::from_str("org.nspasteboard.TransientType");
    (0..types.count()).any(|index| {
        let value = types.objectAtIndex(index);
        value.isEqualToString(&concealed) || value.isEqualToString(&transient)
    })
}

#[cfg(target_os = "macos")]
fn read_text_from_pasteboard(
    pasteboard: &objc2_app_kit::NSPasteboard,
) -> Result<String, ScreenError> {
    use objc2_app_kit::NSPasteboardTypeString;
    // SAFETY: NSPasteboardTypeString is an immutable framework constant.
    let Some(text) = pasteboard.stringForType(unsafe { NSPasteboardTypeString }) else {
        return Err(ScreenError::InputFailed(
            "clipboard text unavailable".into(),
        ));
    };
    let text = text.to_string();
    if !clipboard_payload_within_limit(&text) {
        return Err(ScreenError::InputFailed("clipboard text too large".into()));
    }
    Ok(text)
}

/// macOS reports `CGDisplayBounds` in points, already rotated to the current
/// orientation. `CGDisplayModeGetPixelWidth`/`Height` describe the mode's pixel
/// dimensions, which may still be in the panel's native (unrotated) order, and
/// the NSScreen-derived scale divides those by rotated point bounds. That
/// combination makes a portrait (rotated) Retina monitor report ~3.5x instead
/// of 2x and skews `pixel_width`/`pixel_height`. Orient the mode pixels to the
/// bounds aspect ratio, then derive the scale from the oriented width.
fn oriented_pixel_geometry(
    bounds_width: f64,
    bounds_height: f64,
    mode_pixel_width: u32,
    mode_pixel_height: u32,
) -> Option<(u32, u32, f64)> {
    if !bounds_width.is_finite()
        || !bounds_height.is_finite()
        || bounds_width <= 0.0
        || bounds_height <= 0.0
        || mode_pixel_width == 0
        || mode_pixel_height == 0
    {
        return None;
    }
    let mut pixel_width = mode_pixel_width;
    let mut pixel_height = mode_pixel_height;
    let bounds_portrait = bounds_height > bounds_width;
    let pixels_portrait = pixel_height > pixel_width;
    if bounds_portrait != pixels_portrait && pixel_width != pixel_height {
        std::mem::swap(&mut pixel_width, &mut pixel_height);
    }
    let scale = f64::from(pixel_width) / bounds_width;
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    Some((pixel_width, pixel_height, scale))
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGDisplayCopyDisplayMode(display: u32) -> *mut std::ffi::c_void;
    fn CGDisplayModeGetPixelWidth(mode: *mut std::ffi::c_void) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: *mut std::ffi::c_void) -> usize;
    fn CGDisplayModeRelease(mode: *mut std::ffi::c_void);
}

#[cfg(target_os = "macos")]
fn macos_mode_pixels(display_id: u32) -> Option<(u32, u32)> {
    // `CGDisplayCopyDisplayMode` returns a +1 mode only while the display is
    // active; a null mode means "fall back to xcap's point geometry".
    let mode = unsafe { CGDisplayCopyDisplayMode(display_id) };
    if mode.is_null() {
        return None;
    }
    let width = unsafe { CGDisplayModeGetPixelWidth(mode) };
    let height = unsafe { CGDisplayModeGetPixelHeight(mode) };
    unsafe { CGDisplayModeRelease(mode) };
    u32::try_from(width).ok().zip(u32::try_from(height).ok())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn capture_error(error: impl std::fmt::Display) -> ScreenError {
    ScreenError::CaptureFailed(error.to_string())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn display_info(monitor: &xcap::Monitor) -> Result<DisplayInfo, ScreenError> {
    let name = monitor.name().map_err(capture_error)?;
    let xcap_scale = f64::from(monitor.scale_factor().map_err(capture_error)?);
    let bounds_width = monitor.width().map_err(capture_error)?;
    let bounds_height = monitor.height().map_err(capture_error)?;
    // xcap's macOS CGDisplayBounds uses points; GDI dimensions are pixels.
    #[cfg(target_os = "macos")]
    let display_id = monitor.id().map_err(capture_error)?;
    #[cfg(target_os = "macos")]
    let id = format!("macos:{display_id}");
    // Windows Monitor::id is derived from a pointer; the device name is stable
    // across enumerations and does not truncate a 64-bit HMONITOR.
    #[cfg(target_os = "windows")]
    let id = format!("windows:{name}");
    #[cfg(target_os = "macos")]
    let (width, height, scale) = {
        let fallback = || {
            (
                (f64::from(bounds_width) * xcap_scale).round() as u32,
                (f64::from(bounds_height) * xcap_scale).round() as u32,
                xcap_scale,
            )
        };
        macos_mode_pixels(display_id)
            .and_then(|(pixel_width, pixel_height)| {
                oriented_pixel_geometry(
                    f64::from(bounds_width),
                    f64::from(bounds_height),
                    pixel_width,
                    pixel_height,
                )
            })
            .unwrap_or_else(fallback)
    };
    #[cfg(target_os = "windows")]
    let (width, height, scale) = (bounds_width, bounds_height, xcap_scale);
    if !scale.is_finite() || scale <= 0.0 {
        return Err(ScreenError::CaptureFailed("invalid monitor scale".into()));
    }
    Ok(DisplayInfo {
        id,
        name,
        pixel_width: width,
        pixel_height: height,
        scale,
        origin_x: monitor.x().map_err(capture_error)?,
        origin_y: monitor.y().map_err(capture_error)?,
        is_primary: monitor.is_primary().map_err(capture_error)?,
    })
}

/// Capture, resize and encode synchronously. Use `capture_async` in async hosts.
pub fn capture(display_id: &str, opts: CaptureOptions) -> Result<EncodedImage, ScreenError> {
    let started = Instant::now();
    let result = (|| {
        if !cfg!(any(target_os = "macos", target_os = "windows")) {
            return Err(ScreenError::Unsupported);
        }
        validate_options(opts)?;
        let frame = capture_raw(display_id, opts.max_width)?;
        encode_image(&frame, opts.format)
    })();
    log::info!(
        "operation=desktop_capture stable_code={} duration_ms={}",
        result
            .as_ref()
            .map_or_else(|error: &ScreenError| error.code(), |_| "OK"),
        started.elapsed().as_millis()
    );
    result
}

fn validate_options(opts: CaptureOptions) -> Result<(), ScreenError> {
    if opts.max_width == 0 || opts.max_width > 8192 {
        return Err(ScreenError::CaptureFailed(
            "max_width must be in 1..=8192".into(),
        ));
    }
    if matches!(
        opts.format,
        ImageFormat::Jpeg {
            quality: 0 | 101..=255
        }
    ) {
        return Err(ScreenError::CaptureFailed(
            "JPEG quality must be in 1..=100".into(),
        ));
    }
    Ok(())
}

/// Captures the requested monitor at its native pixel resolution.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn capture_native(display_id: &str) -> Result<RgbaImage, ScreenError> {
    #[cfg(target_os = "macos")]
    {
        if !crate::macos_permissions::desktop_session_active() {
            return Err(ScreenError::Unsupported);
        }
        if !crate::macos_permissions::ensure_desktop_capture_access() {
            return Err(ScreenError::ScreenPermissionRequired);
        }
    }
    let monitors = xcap::Monitor::all().map_err(capture_error)?;
    if monitors.is_empty() {
        return Err(ScreenError::Unsupported);
    }
    for monitor in monitors {
        if display_info(&monitor)?.id == display_id {
            return monitor.capture_image().map_err(capture_error);
        }
    }
    Err(ScreenError::DisplayNotFound)
}

/// Internal raw-frame path shared with the streaming worker; no async runtime
/// thread is blocked. Every call re-enumerates the requested native monitor.
pub(super) fn capture_raw(display_id: &str, max_width: u32) -> Result<RgbaImage, ScreenError> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        if !(1..=8192).contains(&max_width) {
            return Err(ScreenError::CaptureFailed("invalid max_width".into()));
        }
        let frame = capture_native(display_id)?;
        downscale(frame, max_width)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (display_id, max_width);
        Err(ScreenError::Unsupported)
    }
}

fn downscale(frame: RgbaImage, max_width: u32) -> Result<RgbaImage, ScreenError> {
    if frame.width() == 0 || frame.height() == 0 || max_width == 0 {
        return Err(ScreenError::CaptureFailed(
            "empty image or invalid width".into(),
        ));
    }
    if frame.width() <= max_width {
        return Ok(frame);
    }
    let height = ((u64::from(frame.height()) * u64::from(max_width)) / u64::from(frame.width()))
        .max(1) as u32;
    Ok(image::imageops::resize(
        &frame,
        max_width,
        height,
        image::imageops::FilterType::Triangle,
    ))
}

fn crop_region(frame: &RgbaImage, region: DetailRegion) -> Result<RgbaImage, ScreenError> {
    if DetailRegion::new(region.x, region.y, region.w, region.h).is_none() {
        return Err(ScreenError::CaptureFailed("invalid detail region".into()));
    }
    let (width, height) = frame.dimensions();
    if width == 0 || height == 0 {
        return Err(ScreenError::CaptureFailed("empty image".into()));
    }
    let frame_width = f64::from(width);
    let frame_height = f64::from(height);
    let left = (region.x * frame_width)
        .floor()
        .clamp(0.0, frame_width - 1.0) as u32;
    let top = (region.y * frame_height)
        .floor()
        .clamp(0.0, frame_height - 1.0) as u32;
    let right = ((region.x + region.w) * frame_width)
        .ceil()
        .clamp(0.0, frame_width) as u32;
    let bottom = ((region.y + region.h) * frame_height)
        .ceil()
        .clamp(0.0, frame_height) as u32;
    let right = right.max(left + 1).min(width);
    let bottom = bottom.max(top + 1).min(height);
    Ok(image::imageops::crop_imm(frame, left, top, right - left, bottom - top).to_image())
}

fn downscale_long_edge(frame: RgbaImage, max_edge: u32) -> Result<RgbaImage, ScreenError> {
    let (width, height) = frame.dimensions();
    if width == 0 || height == 0 || max_edge == 0 {
        return Err(ScreenError::CaptureFailed(
            "empty image or invalid edge".into(),
        ));
    }
    let long_edge = width.max(height);
    if long_edge <= max_edge {
        return Ok(frame);
    }
    let (target_width, target_height) = if width >= height {
        (
            max_edge,
            ((u64::from(height) * u64::from(max_edge)) / u64::from(width)).max(1) as u32,
        )
    } else {
        (
            ((u64::from(width) * u64::from(max_edge)) / u64::from(height)).max(1) as u32,
            max_edge,
        )
    };
    Ok(image::imageops::resize(
        &frame,
        target_width,
        target_height,
        image::imageops::FilterType::Triangle,
    ))
}

fn encode_detail_within(
    mut frame: RgbaImage,
    max_bytes: usize,
) -> Result<EncodedImage, ScreenError> {
    for _ in 0..32 {
        let encoded = encode_image(
            &frame,
            ImageFormat::Jpeg {
                quality: DETAIL_JPEG_QUALITY,
            },
        )?;
        if encoded.bytes.len() <= max_bytes {
            return Ok(encoded);
        }
        let (width, height) = frame.dimensions();
        let next_width = if width > 1 {
            (width * 4 / 5).max(1)
        } else {
            width
        };
        let next_height = if height > 1 {
            (height * 4 / 5).max(1)
        } else {
            height
        };
        if next_width == width && next_height == height {
            break;
        }
        frame = image::imageops::resize(
            &frame,
            next_width,
            next_height,
            image::imageops::FilterType::Triangle,
        );
    }
    Err(ScreenError::CaptureFailed(
        "detail image exceeds byte budget".into(),
    ))
}

fn detail_from_native(
    frame: &RgbaImage,
    region: DetailRegion,
) -> Result<EncodedImage, ScreenError> {
    let cropped = crop_region(frame, region)?;
    let bounded = downscale_long_edge(cropped, DETAIL_MAX_LONG_EDGE)?;
    encode_detail_within(bounded, DETAIL_MAX_BYTES)
}

fn capture_detail_inner(
    display_id: &str,
    region: DetailRegion,
) -> Result<EncodedImage, ScreenError> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        if DetailRegion::new(region.x, region.y, region.w, region.h).is_none() {
            return Err(ScreenError::CaptureFailed("invalid detail region".into()));
        }
        let frame = capture_native(display_id)?;
        detail_from_native(&frame, region)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (display_id, region);
        Err(ScreenError::Unsupported)
    }
}

/// On-demand native-resolution region screenshot for client zoom: crops the
/// requested normalized region from the original frame, bounds the long edge
/// to 2048 pixels and returns JPEG Q94 within 4 MiB. Blocking; call through
/// `spawn_blocking` from async hosts.
pub fn capture_detail(display_id: &str, region: DetailRegion) -> Result<EncodedImage, ScreenError> {
    let started = Instant::now();
    let result = capture_detail_inner(display_id, region);
    log::info!(
        "operation=desktop_detail stable_code={} duration_ms={}",
        result
            .as_ref()
            .map_or_else(|error: &ScreenError| error.code(), |_| "OK"),
        started.elapsed().as_millis()
    );
    result
}

pub async fn capture_detail_async(
    display_id: String,
    region: DetailRegion,
) -> Result<EncodedImage, ScreenError> {
    tokio::task::spawn_blocking(move || capture_detail(&display_id, region))
        .await
        .map_err(|e| ScreenError::CaptureFailed(format!("detail worker: {e}")))?
}

fn encode_image(frame: &RgbaImage, format: ImageFormat) -> Result<EncodedImage, ScreenError> {
    let mut bytes = Vec::new();
    let mime = match format {
        ImageFormat::Jpeg { quality } => {
            let rgb = DynamicImage::ImageRgba8(frame.clone()).into_rgb8();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality)
                .encode_image(&rgb)
                .map_err(|e| ScreenError::CaptureFailed(e.to_string()))?;
            "image/jpeg"
        }
        ImageFormat::Png => {
            DynamicImage::ImageRgba8(frame.clone())
                .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
                .map_err(|e| ScreenError::CaptureFailed(e.to_string()))?;
            "image/png"
        }
    };
    Ok(EncodedImage {
        bytes,
        width: frame.width(),
        height: frame.height(),
        mime,
    })
}

pub async fn capture_async(
    display_id: String,
    opts: CaptureOptions,
) -> Result<EncodedImage, ScreenError> {
    tokio::task::spawn_blocking(move || capture(&display_id, opts))
        .await
        .map_err(|e| ScreenError::CaptureFailed(format!("capture worker: {e}")))?
}

pub async fn list_displays_async() -> Result<Vec<DisplayInfo>, ScreenError> {
    tokio::task::spawn_blocking(list_displays)
        .await
        .map_err(|e| ScreenError::CaptureFailed(format!("display worker: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_stable_codes() {
        assert_eq!(CaptureOptions::default().max_width, 1920);
        for (error, code) in [
            (ScreenError::Unsupported, "SCREEN_UNSUPPORTED"),
            (
                ScreenError::ScreenPermissionRequired,
                "SCREEN_PERMISSION_REQUIRED",
            ),
            (ScreenError::DisplayNotFound, "DISPLAY_NOT_FOUND"),
            (ScreenError::CaptureFailed("test".into()), "CAPTURE_FAILED"),
            (
                ScreenError::InputPermissionRequired,
                "INPUT_PERMISSION_REQUIRED",
            ),
            (ScreenError::InputFailed("test".into()), "INPUT_FAILED"),
        ] {
            assert_eq!(error.code(), code);
        }
    }

    #[test]
    fn portrait_and_landscape_scale_math_is_orientation_aware() {
        // Landscape Retina: mode pixels already match bounds orientation.
        assert_eq!(
            oriented_pixel_geometry(1920.0, 1080.0, 3840, 2160),
            Some((3840, 2160, 2.0))
        );
        // Portrait Retina with an unrotated (landscape) mode: swap to match
        // the rotated point bounds, otherwise scale becomes 3.55x and the
        // reported pixel height is skewed.
        assert_eq!(
            oriented_pixel_geometry(1080.0, 1920.0, 3840, 2160),
            Some((2160, 3840, 2.0))
        );
        // Portrait mode that is already oriented must not be swapped.
        assert_eq!(
            oriented_pixel_geometry(1080.0, 1920.0, 2160, 3840),
            Some((2160, 3840, 2.0))
        );
        // Non-Retina landscape.
        assert_eq!(
            oriented_pixel_geometry(1920.0, 1080.0, 1920, 1080),
            Some((1920, 1080, 1.0))
        );
        // Square panels are never swapped and still derive a scale.
        assert_eq!(
            oriented_pixel_geometry(100.0, 100.0, 200, 200),
            Some((200, 200, 2.0))
        );
        // Degenerate geometry never fabricates a scale.
        assert_eq!(oriented_pixel_geometry(0.0, 1080.0, 1920, 1080), None);
        assert_eq!(oriented_pixel_geometry(1920.0, 1080.0, 0, 1080), None);
        assert_eq!(oriented_pixel_geometry(f64::NAN, 1080.0, 1920, 1080), None);
    }

    #[test]
    fn clipboard_limit_counts_utf8_bytes_not_characters() {
        assert!(clipboard_payload_within_limit(
            &"a".repeat(MAX_CLIPBOARD_BYTES)
        ));
        assert!(!clipboard_payload_within_limit(
            &"a".repeat(MAX_CLIPBOARD_BYTES + 1)
        ));
        // "é" is two UTF-8 bytes, so this exceeds the byte cap while staying
        // below it in character count.
        let multibyte = "é".repeat(MAX_CLIPBOARD_BYTES / 2 + 1);
        assert!(!clipboard_payload_within_limit(&multibyte));
        assert_eq!(clipboard_fingerprint("same"), clipboard_fingerprint("same"));
        assert_ne!(
            clipboard_fingerprint("same"),
            clipboard_fingerprint("different")
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn system_clipboard_is_explicitly_unsupported_off_macos() {
        assert!(SystemClipboard.read_text().is_err());
        assert!(SystemClipboard.write_text("text").is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unique_pasteboard_change_count_and_private_types_are_isolated() {
        use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
        use objc2_foundation::NSString;

        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        pasteboard.clearContents();
        let value = NSString::from_str("private test");
        let before = pasteboard.changeCount();
        assert!(pasteboard.setString_forType(&value, unsafe { NSPasteboardTypeString }));
        assert!(!pasteboard_contains_private_type(&pasteboard));
        assert!(pasteboard.changeCount() >= before);
        assert_eq!(
            read_text_from_pasteboard(&pasteboard).unwrap(),
            "private test"
        );

        for private_name in [
            "org.nspasteboard.ConcealedType",
            "org.nspasteboard.TransientType",
        ] {
            let private_type = NSString::from_str(private_name);
            assert!(pasteboard.setString_forType(&value, &private_type));
            assert!(pasteboard_contains_private_type(&pasteboard));
            // The explicit read helper intentionally remains unrestricted; the
            // automatic-sync path applies the privacy predicate before calling it.
            assert_eq!(
                read_text_from_pasteboard(&pasteboard).unwrap(),
                "private test"
            );
        }
    }

    #[test]
    fn resize_preserves_aspect_and_never_upscales() {
        let frame = RgbaImage::new(400, 200);
        let small = downscale(frame, 100).unwrap();
        assert_eq!(small.dimensions(), (100, 50));
        assert_eq!(downscale(small, 1920).unwrap().dimensions(), (100, 50));
        assert!(downscale(RgbaImage::new(0, 0), 100).is_err());
    }

    #[test]
    fn image_encoders_produce_decodable_dimensions() {
        for format in [ImageFormat::Jpeg { quality: 80 }, ImageFormat::Png] {
            let encoded = encode_image(&RgbaImage::new(32, 16), format).unwrap();
            assert_eq!(image::load_from_memory(&encoded.bytes).unwrap().width(), 32);
            assert_eq!(encoded.height, 16);
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    #[tokio::test]
    async fn unsupported_platform_is_explicit() {
        assert!(!supported());
        assert_eq!(list_displays().unwrap_err().code(), "SCREEN_UNSUPPORTED");
        assert_eq!(
            capture("unknown", CaptureOptions::default())
                .unwrap_err()
                .code(),
            "SCREEN_UNSUPPORTED"
        );
        assert_eq!(
            capture_async("unknown".into(), CaptureOptions::default())
                .await
                .unwrap_err()
                .code(),
            "SCREEN_UNSUPPORTED"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "real Screen Recording TCC check; requires an unlocked macOS desktop"]
    fn real_capture_main_display() {
        let displays = list_displays().expect("real macOS GUI display enumeration");
        let main = displays
            .iter()
            .find(|d| d.is_primary)
            .expect("primary display");
        let image = capture(&main.id, CaptureOptions::default());
        match image {
            Ok(image) => {
                assert!(!image.bytes.is_empty());
                assert!(image.width > 0 && image.width <= 1920);
                println!(
                    "real capture OK: {}x{}, {} bytes, {}",
                    image.width,
                    image.height,
                    image.bytes.len(),
                    image.mime
                );
            }
            Err(error) => panic!(
                "real capture failed: {} (grant Screen Recording to the test host and retry)",
                error.code()
            ),
        }
    }

    #[test]
    fn detail_region_rejects_non_finite_zero_and_out_of_bounds() {
        assert!(DetailRegion::new(0.0, 0.0, 1.0, 1.0).is_some());
        assert!(DetailRegion::new(0.5, 0.5, 0.5, 0.5).is_some());
        assert!(DetailRegion::new(0.333333, 0.666667, 0.666667, 0.333333).is_some());
        for (x, y, w, h) in [
            (f64::NAN, 0.0, 1.0, 1.0),
            (0.0, f64::INFINITY, 1.0, 1.0),
            (-0.001, 0.0, 0.5, 0.5),
            (0.0, -0.001, 0.5, 0.5),
            (0.0, 0.0, 0.0, 0.5),
            (0.0, 0.0, 0.5, 0.0),
            (0.6, 0.0, 0.5, 0.5),
            (0.0, 0.6, 0.5, 0.5),
            (1.0, 0.0, 0.1, 0.1),
        ] {
            assert!(
                DetailRegion::new(x, y, w, h).is_none(),
                "invalid region {x},{y},{w},{h}"
            );
        }
    }

    #[test]
    fn detail_crop_uses_native_frame_pixels() {
        let mut frame = RgbaImage::from_pixel(2400, 800, image::Rgba([250, 10, 10, 255]));
        for y in 0..800 {
            for x in 1200..2400 {
                frame.put_pixel(x, y, image::Rgba([10, 10, 250, 255]));
            }
        }
        // 0.25..0.75 of 2400 native px = 1200 px, not a 1920-downscaled crop.
        let cropped = crop_region(&frame, DetailRegion::new(0.25, 0.0, 0.5, 1.0).unwrap()).unwrap();
        assert_eq!(cropped.dimensions(), (1200, 800));
        assert_eq!(cropped.get_pixel(0, 0), &image::Rgba([250, 10, 10, 255]));
        assert_eq!(
            cropped.get_pixel(1199, 799),
            &image::Rgba([10, 10, 250, 255])
        );
        let right = crop_region(&frame, DetailRegion::new(0.5, 0.5, 0.5, 0.5).unwrap()).unwrap();
        assert_eq!(right.dimensions(), (1200, 400));
        assert!(right
            .pixels()
            .all(|pixel| *pixel == image::Rgba([10, 10, 250, 255])));
        let full = crop_region(&frame, DetailRegion::new(0.0, 0.0, 1.0, 1.0).unwrap()).unwrap();
        assert_eq!(full.dimensions(), (2400, 800));
        let invalid = DetailRegion {
            x: f64::NAN,
            y: 0.0,
            w: 0.5,
            h: 0.5,
        };
        assert!(crop_region(&frame, invalid).is_err());
    }

    #[test]
    fn detail_downscales_only_when_long_edge_exceeds_2048() {
        let wide = RgbaImage::from_pixel(4096, 512, image::Rgba([1, 2, 3, 255]));
        assert_eq!(
            downscale_long_edge(wide, DETAIL_MAX_LONG_EDGE)
                .unwrap()
                .dimensions(),
            (2048, 256)
        );
        let tall = RgbaImage::from_pixel(512, 4096, image::Rgba([1, 2, 3, 255]));
        assert_eq!(
            downscale_long_edge(tall, DETAIL_MAX_LONG_EDGE)
                .unwrap()
                .dimensions(),
            (256, 2048)
        );
        let small = RgbaImage::from_pixel(640, 480, image::Rgba([1, 2, 3, 255]));
        assert_eq!(
            downscale_long_edge(small, DETAIL_MAX_LONG_EDGE)
                .unwrap()
                .dimensions(),
            (640, 480)
        );
        assert!(downscale_long_edge(RgbaImage::new(0, 0), DETAIL_MAX_LONG_EDGE).is_err());
    }

    #[test]
    fn detail_from_native_crops_then_encodes_jpeg_q94() {
        let mut frame = RgbaImage::from_pixel(2400, 800, image::Rgba([250, 10, 10, 255]));
        for y in 0..800 {
            for x in 1200..2400 {
                frame.put_pixel(x, y, image::Rgba([10, 10, 250, 255]));
            }
        }
        let encoded =
            detail_from_native(&frame, DetailRegion::new(0.25, 0.0, 0.5, 1.0).unwrap()).unwrap();
        assert_eq!(encoded.mime, "image/jpeg");
        assert_eq!((encoded.width, encoded.height), (1200, 800));
        assert!(encoded.bytes.len() <= DETAIL_MAX_BYTES);
        let decoded = image::load_from_memory(&encoded.bytes).unwrap().to_rgb8();
        assert_eq!(decoded.dimensions(), (1200, 800));
        let left = decoded.get_pixel(0, 0);
        let right = decoded.get_pixel(1199, 799);
        assert!(left[0] > 180 && left[2] < 80, "left stays red");
        assert!(right[2] > 180 && right[0] < 80, "right stays blue");
    }

    #[test]
    fn detail_encoding_shrinks_to_stay_within_byte_budget() {
        let mut frame = RgbaImage::new(128, 96);
        let mut state = 0x1234_5678u32;
        for pixel in frame.pixels_mut() {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *pixel = image::Rgba([state as u8, (state >> 8) as u8, (state >> 16) as u8, 255]);
        }
        let encoded = encode_detail_within(frame, 4 * 1024).unwrap();
        assert!(encoded.bytes.len() <= 4 * 1024);
        assert_eq!(encoded.mime, "image/jpeg");
        assert!(encoded.width < 128 || encoded.height < 96);
        let small = RgbaImage::from_pixel(64, 48, image::Rgba([10, 20, 30, 255]));
        let encoded = encode_detail_within(small, DETAIL_MAX_BYTES).unwrap();
        assert_eq!((encoded.width, encoded.height), (64, 48));
        assert_eq!(encoded.mime, "image/jpeg");
    }
}
