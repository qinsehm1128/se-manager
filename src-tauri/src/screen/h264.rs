//! H.264 (AVC) and H.265 (HEVC) encoding through macOS VideoToolbox.
//!
//! This module only turns an `RgbaImage` (or a hardware-retained
//! `CVPixelBuffer`) into an AVCC access unit plus parameter sets. Wire framing,
//! keyframe policy and packet validation live in [`super::codec`].
//! Hardware encoding is preferred but never required: when no
//! `VTCompressionSession` can be created the host advertises `codecs: ["jpeg"]`
//! and the JPEG path is unchanged. Frame bytes are never logged.
//!
//! Windows/Linux compile without VideoToolbox: every entry point is a stub that
//! reports the codec as unavailable.

use std::fmt;

/// Hardware video codec selected for a streaming session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
}

impl VideoCodec {
    pub fn stream_codec(self) -> super::codec::StreamCodec {
        match self {
            Self::H264 => super::codec::StreamCodec::H264,
            Self::Hevc => super::codec::StreamCodec::Hevc,
        }
    }

    pub fn from_stream(codec: super::codec::StreamCodec) -> Option<Self> {
        match codec {
            super::codec::StreamCodec::H264 => Some(Self::H264),
            super::codec::StreamCodec::Hevc => Some(Self::Hevc),
            super::codec::StreamCodec::Jpeg => None,
        }
    }
}

/// One encoded H.264/HEVC access unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedH264 {
    /// Codec that produced this access unit.
    pub codec: VideoCodec,
    /// True for an IDR sample; parameter sets are present only on keyframes.
    pub keyframe: bool,
    pub width: u32,
    pub height: u32,
    /// Raw VPS NAL without start code (HEVC keyframes only; empty for H.264).
    pub vps: Vec<u8>,
    /// Raw SPS NAL without start code (keyframes only).
    pub sps: Vec<u8>,
    /// Raw PPS NAL without start code (keyframes only).
    pub pps: Vec<u8>,
    /// AVCC sample: 4-byte big-endian NAL lengths, no start codes.
    pub sample: Vec<u8>,
    /// Long-term-reference acknowledgement token (`RequireLTRAcknowledgementToken`)
    /// when the encoder marked this frame as an LTR; `None` otherwise.
    pub ltr_token: Option<u64>,
    /// True for an LTR refresh frame: encoded against an acknowledged LTR, so
    /// it repairs the picture at P-frame size. Never set on an IDR.
    pub recovery: bool,
}

impl EncodedH264 {
    /// Packet payload for [`super::codec::H264Frame`]: SPS + PPS + sample.
    pub fn payload(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(
            self.vps.len() + self.sps.len() + self.pps.len() + self.sample.len(),
        );
        payload.extend_from_slice(&self.vps);
        payload.extend_from_slice(&self.sps);
        payload.extend_from_slice(&self.pps);
        payload.extend_from_slice(&self.sample);
        payload
    }
}

/// One asynchronously encoded frame returned by the VideoToolbox pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmittedFrame {
    pub encoded: EncodedH264,
    /// Encoder session that produced the frame; frames from a superseded
    /// session are discarded by the stream.
    pub session_id: u64,
    /// Capture display time (nanoseconds) carried from the input frame.
    pub display_time_ns: u64,
    /// Caller-supplied tag echoed back so per-submission bookkeeping survives
    /// encoder-side frame drops (the channel is order-preserving but not 1:1).
    pub submission_id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum H264Error {
    /// No usable VideoToolbox encoder on this platform or machine.
    Unavailable,
    /// The session rejected this frame; the stream reports the boundary.
    Rejected(String),
}

impl H264Error {
    /// Log-safe reason: never contains frame bytes or tokens.
    pub fn reason(&self) -> String {
        match self {
            Self::Unavailable => "videotoolbox_unavailable".to_owned(),
            Self::Rejected(detail) => format!("rejected:{detail}"),
        }
    }
}

impl fmt::Display for H264Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason())
    }
}

impl std::error::Error for H264Error {}

/// Hardware/software encoder availability, probed lazily and cached.
///
/// The probe creates and tears down a real session, which is the only reliable
/// signal: framework presence alone does not guarantee a usable encoder.
pub fn available() -> bool {
    #[cfg(test)]
    if let Some(forced) = TEST_AVAILABILITY.with(std::cell::Cell::get) {
        return forced;
    }
    #[cfg(target_os = "macos")]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(|| match macos::probe(VideoCodec::H264) {
            Ok(()) => true,
            Err(reason) => {
                log::warn!("desktop_h264_unavailable reason={reason}");
                false
            }
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// HEVC (H.265) hardware/software encoder availability, probed once and cached.
pub fn available_hevc() -> bool {
    #[cfg(test)]
    if let Some(forced) = TEST_HEVC_AVAILABILITY.with(std::cell::Cell::get) {
        return forced;
    }
    #[cfg(target_os = "macos")]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(|| match macos::probe(VideoCodec::Hevc) {
            Ok(()) => true,
            Err(reason) => {
                log::warn!("desktop_hevc_unavailable reason={reason}");
                false
            }
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

#[cfg(test)]
thread_local! {
    static TEST_AVAILABILITY: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static TEST_HEVC_AVAILABILITY: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// Test-only override for the cached probe. Session starts run on the caller's
/// thread, so a thread-local value is enough and no parallel test is affected.
#[cfg(test)]
pub fn force_availability_for_tests(value: Option<bool>) -> Option<bool> {
    TEST_AVAILABILITY.with(|slot| slot.replace(value))
}

#[cfg(test)]
pub fn force_hevc_availability_for_tests(value: Option<bool>) -> Option<bool> {
    TEST_HEVC_AVAILABILITY.with(|slot| slot.replace(value))
}

/// Value advertised by `GET /remote/desktop/info`.
pub fn available_codecs() -> Vec<&'static str> {
    match (available_hevc(), available()) {
        (true, true) => vec!["hevc", "h264", "jpeg"],
        (true, false) => vec!["hevc", "jpeg"],
        (false, true) => vec!["h264", "jpeg"],
        (false, false) => vec!["jpeg"],
    }
}

/// Serializes VideoToolbox sessions across the lib test binary: parallel
/// encoders share the hardware and would make the throughput assertion flaky.
#[cfg(test)]
static TEST_ENCODER_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
pub(crate) fn lock_test_encoder() -> tokio::sync::MutexGuard<'static, ()> {
    TEST_ENCODER_LOCK.blocking_lock()
}

#[cfg(test)]
pub(crate) async fn lock_test_encoder_async() -> tokio::sync::MutexGuard<'static, ()> {
    TEST_ENCODER_LOCK.lock().await
}

/// H.264 requires even dimensions; odd capture sizes lose the last column/row.
pub fn even_dimension(value: u32) -> u32 {
    value & !1
}

/// True when a capture of `width`x`height` can be encoded at all.
pub fn can_encode(width: u32, height: u32) -> bool {
    even_dimension(width) > 0 && even_dimension(height) > 0
}

/// `DataRateLimits` steady-state byte budget: kbps -> bytes/second (÷8) with
/// 25% headroom. The second array element is a one-second window.
fn data_rate_limit_bytes(bitrate_kbps: u32) -> f64 {
    let bytes_per_second = f64::from(bitrate_kbps.max(1)) * 125.0;
    bytes_per_second * 1.25
}

/// Presentation clock of encoder submissions, in ticks per second. 90 000 is
/// exactly divisible by every rate on the adaptive ladder (6, 10, 15, 30, 45,
/// 60, 90, 120), so even a 120 fps frame is a whole number of ticks.
const PTS_TICKS_PER_SECOND: i64 = 90_000;

/// Largest frame rate an encoder session carries. The adaptive ladder tops out
/// at 120 fps; the bound only keeps one frame several hundred ticks long.
const MAX_ENCODER_FPS: u32 = 240;

/// Normalizes a frame rate for an encoder session: never below 1 (`new` has
/// always accepted 0 as 1 fps), never above [`MAX_ENCODER_FPS`].
fn normalize_fps(fps: u32) -> u32 {
    fps.clamp(1, MAX_ENCODER_FPS)
}

/// Validates a live frame-rate change. 0 is never a valid request (it would
/// stop the timeline); a rate above [`MAX_ENCODER_FPS`] is clamped to it.
fn validate_fps(fps: u32) -> Result<u32, H264Error> {
    if fps == 0 {
        return Err(H264Error::Rejected("invalid_fps".into()));
    }
    Ok(normalize_fps(fps))
}

/// Duration of one frame at `fps`, in ticks, rounded to the nearest tick and
/// never below one.
fn frame_duration_ticks(fps: u32) -> i64 {
    let fps = i64::from(normalize_fps(fps));
    // Rounded, not truncated: 90 000 / 7 = 12 857.14 -> 12 857 (11 µs off)
    // instead of losing a tick on every frame.
    ((PTS_TICKS_PER_SECOND + fps / 2) / fps).max(1)
}

/// Submission clock of one encoder session: a strictly increasing
/// presentation timeline in [`PTS_TICKS_PER_SECOND`] units that survives live
/// frame-rate changes.
///
/// A frame's *duration* follows the current rate while the *timeline* never
/// restarts: after a 30 -> 120 fps change the next frame starts exactly where
/// the previous one ended and is 750 ticks long instead of 3 000. The former
/// `frame_index / fps` clock kept its index across the change, so frame 100
/// jumped from 3.33 s back to 0.83 s: a non-monotonic PTS that breaks the
/// rate controller's budget and the keyframe spacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EncoderClock {
    fps: u32,
    /// PTS of the next submitted frame, in ticks.
    next_pts: i64,
}

impl EncoderClock {
    fn new(fps: u32) -> Self {
        Self {
            fps: normalize_fps(fps),
            next_pts: 0,
        }
    }

    fn fps(&self) -> u32 {
        self.fps
    }

    /// Switches the duration of the frames that follow; the next PTS is
    /// untouched, so the timeline stays continuous.
    fn set_fps(&mut self, fps: u32) {
        self.fps = normalize_fps(fps);
    }

    /// `(pts, duration)` of the next frame in ticks. Advances the timeline by
    /// exactly that duration so consecutive frames neither overlap nor leave a
    /// gap. `Rejected` only when the tick counter would overflow, which at
    /// 90 000 ticks per second takes millions of years; nothing advances then.
    fn tick(&mut self) -> Result<(i64, i64), H264Error> {
        let duration = frame_duration_ticks(self.fps);
        let pts = self.next_pts;
        self.next_pts = pts
            .checked_add(duration)
            .ok_or_else(|| H264Error::Rejected("pts_overflow".into()))?;
        Ok((pts, duration))
    }
}

pub struct H264Encoder {
    #[cfg(target_os = "macos")]
    inner: macos::Encoder,
    width: u32,
    height: u32,
    codec: VideoCodec,
}

impl H264Encoder {
    /// Creates an H.264 session at the given capture size (cropped to even dimensions).
    pub fn new(width: u32, height: u32, bitrate_kbps: u32, fps: u32) -> Result<Self, H264Error> {
        Self::new_with_codec(VideoCodec::H264, width, height, bitrate_kbps, fps)
    }

    /// Creates a session for `codec` at the given capture size (cropped to
    /// even dimensions; VideoToolbox requires both codecs to be even).
    pub fn new_with_codec(
        codec: VideoCodec,
        width: u32,
        height: u32,
        bitrate_kbps: u32,
        fps: u32,
    ) -> Result<Self, H264Error> {
        let width = even_dimension(width);
        let height = even_dimension(height);
        if width == 0 || height == 0 {
            return Err(H264Error::Rejected("empty_dimensions".into()));
        }
        #[cfg(target_os = "macos")]
        {
            let inner =
                macos::Encoder::new(codec, width, height, bitrate_kbps, normalize_fps(fps))?;
            Ok(Self {
                inner,
                width,
                height,
                codec,
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (codec, bitrate_kbps, fps);
            Err(H264Error::Unavailable)
        }
    }

    /// Even dimensions this session encodes; callers recreate on changes.
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Codec this session encodes.
    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    /// Updates the live session bitrate in kbps without recreating the socket
    /// or the encoder. Returns `Unavailable` when no VideoToolbox session exists.
    pub fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), H264Error> {
        #[cfg(target_os = "macos")]
        {
            self.inner.set_bitrate(bitrate_kbps)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = bitrate_kbps;
            Err(H264Error::Unavailable)
        }
    }

    /// Frame rate the session was created with or last switched to through
    /// [`Self::set_fps`]. `0` where no VideoToolbox session can exist.
    pub fn fps(&self) -> u32 {
        #[cfg(target_os = "macos")]
        {
            self.inner.fps()
        }
        #[cfg(not(target_os = "macos"))]
        {
            0
        }
    }

    /// Switches the live session to `fps` without recreating the encoder.
    ///
    /// Idempotent and cheap: the current rate is a no-op (no VideoToolbox
    /// call), a real change is two `VTSessionSetProperty` calls: the dynamic
    /// `ExpectedFrameRate` the rate controller budgets with, and the
    /// time-based keyframe interval re-asserted so the encoder recomputes its
    /// frame count for the new rate. Submissions keep one continuous, strictly
    /// increasing PTS timeline; only the per-frame duration changes to
    /// `1 / fps` (which is what VideoToolbox derives the real frame rate from).
    /// The adaptive range 6..=120 fps is covered exactly; rates above 240 fps
    /// are clamped to 240.
    ///
    /// `Rejected("invalid_fps")` for 0 and `Unavailable` without VideoToolbox.
    /// An encoder that refuses the live change returns `Rejected` and keeps its
    /// previous rate, exactly like [`Self::set_bitrate`]; the caller keeps its
    /// previous pacing in that case.
    pub fn set_fps(&mut self, fps: u32) -> Result<(), H264Error> {
        #[cfg(target_os = "macos")]
        {
            self.inner.set_fps(fps)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = fps;
            Err(H264Error::Unavailable)
        }
    }

    /// True when this session can emit long-term-reference frames and refreshes.
    pub fn ltr_enabled(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.inner.ltr_enabled()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Encodes one frame. `force_keyframe` requests an IDR. `force_ltr_refresh`
    /// requests a P-sized repair frame against an acknowledged long-term
    /// reference; it is ignored (the frame encodes normally) when the session
    /// has no LTR support, and an IDR always wins over a refresh. `acked` is
    /// the cumulative set of tokens the client has confirmed and is attached to
    /// every frame. Returns `None` when VideoToolbox dropped the frame.
    pub fn encode(
        &mut self,
        image: &image::RgbaImage,
        force_keyframe: bool,
        force_ltr_refresh: bool,
        acked: &[u64],
    ) -> Result<Option<EncodedH264>, H264Error> {
        let (width, height) = image.dimensions();
        if width < self.width || height < self.height {
            return Err(H264Error::Rejected("capture_smaller_than_session".into()));
        }
        #[cfg(target_os = "macos")]
        {
            self.inner.encode(
                image,
                self.width,
                self.height,
                force_keyframe,
                force_ltr_refresh,
                acked,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (image, force_keyframe, force_ltr_refresh, acked);
            Err(H264Error::Unavailable)
        }
    }

    /// Encodes a hardware-retained `CVPixelBuffer` (NV12 from ScreenCaptureKit,
    /// or BGRA from the CPU fallback) without any CPU copy or resize. `buffer`
    /// must stay valid for the call; VideoToolbox retains it internally. Only
    /// available on macOS.
    #[cfg(target_os = "macos")]
    pub fn encode_pixel_buffer(
        &mut self,
        buffer: *mut objc2_core_video::CVPixelBuffer,
        force_keyframe: bool,
        force_ltr_refresh: bool,
        acked: &[u64],
    ) -> Result<Option<EncodedH264>, H264Error> {
        if buffer.is_null() {
            return Err(H264Error::Rejected("null_pixel_buffer".into()));
        }
        self.inner
            .encode_pixel_buffer(buffer, force_keyframe, force_ltr_refresh, acked)
    }

    /// Non-macOS stub so cross-platform call sites compile unchanged.
    #[cfg(not(target_os = "macos"))]
    pub fn encode_pixel_buffer(
        &mut self,
        _buffer: *mut std::ffi::c_void,
        _force_keyframe: bool,
        _force_ltr_refresh: bool,
        _acked: &[u64],
    ) -> Result<Option<EncodedH264>, H264Error> {
        Err(H264Error::Unavailable)
    }

    /// Submits one RGBA frame to the asynchronous encoder pipeline without
    /// waiting for output. Completed frames are collected with
    /// [`Self::try_recv_encoded`] / [`Self::drain_encoded`].
    pub fn submit_rgba(
        &mut self,
        image: &image::RgbaImage,
        force_keyframe: bool,
        force_ltr_refresh: bool,
        acked: &[u64],
        display_time_ns: u64,
        submission_id: u64,
    ) -> Result<(), H264Error> {
        let (width, height) = image.dimensions();
        if width < self.width || height < self.height {
            return Err(H264Error::Rejected("capture_smaller_than_session".into()));
        }
        #[cfg(target_os = "macos")]
        {
            self.inner.submit_rgba(
                image,
                self.width,
                self.height,
                force_keyframe,
                force_ltr_refresh,
                acked,
                display_time_ns,
                submission_id,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (
                image,
                force_keyframe,
                force_ltr_refresh,
                acked,
                display_time_ns,
                submission_id,
            );
            Err(H264Error::Unavailable)
        }
    }

    /// Submits one hardware-retained pixel buffer to the asynchronous encoder
    /// pipeline. VideoToolbox retains the buffer until the frame is encoded.
    #[cfg(target_os = "macos")]
    pub fn submit_pixel_buffer(
        &mut self,
        buffer: *mut objc2_core_video::CVPixelBuffer,
        force_keyframe: bool,
        force_ltr_refresh: bool,
        acked: &[u64],
        display_time_ns: u64,
        submission_id: u64,
    ) -> Result<(), H264Error> {
        if buffer.is_null() {
            return Err(H264Error::Rejected("null_pixel_buffer".into()));
        }
        self.inner.submit_pixel_buffer(
            buffer,
            force_keyframe,
            force_ltr_refresh,
            acked,
            display_time_ns,
            submission_id,
        )
    }

    /// Non-macOS stub for [`Self::submit_pixel_buffer`].
    #[cfg(not(target_os = "macos"))]
    pub fn submit_pixel_buffer(
        &mut self,
        _buffer: *mut std::ffi::c_void,
        _force_keyframe: bool,
        _force_ltr_refresh: bool,
        _acked: &[u64],
        _display_time_ns: u64,
        _submission_id: u64,
    ) -> Result<(), H264Error> {
        Err(H264Error::Unavailable)
    }

    /// Registers a non-blocking wake callback invoked whenever the asynchronous
    /// encoder callback delivers a completed frame or error, so the capture loop
    /// publishes immediately instead of waiting for the next capture tick.
    pub fn set_waker(&mut self, waker: std::sync::Arc<dyn Fn() + Send + Sync>) {
        #[cfg(target_os = "macos")]
        {
            self.inner.set_waker(waker);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = waker;
        }
    }

    /// True when at least one completed frame, error, or overflow is waiting to
    /// be drained via [`Self::drain_encoded`].
    pub fn has_encoded_ready(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.inner.has_encoded_ready()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Non-blocking poll for one encoded frame or encoder error.
    pub fn try_recv_encoded(&mut self) -> Option<Result<SubmittedFrame, H264Error>> {
        #[cfg(target_os = "macos")]
        {
            self.inner.take_event()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    /// Drains every encoded frame/error currently available.
    pub fn drain_encoded(&mut self) -> Vec<Result<SubmittedFrame, H264Error>> {
        let mut events = Vec::new();
        while let Some(event) = self.try_recv_encoded() {
            events.push(event);
        }
        events
    }

    /// Blocks until every submitted frame has passed through the output
    /// callback. Used on reconfigure/teardown, never in the steady-state loop.
    pub fn flush(&mut self) -> Result<(), H264Error> {
        #[cfg(target_os = "macos")]
        {
            self.inner.flush()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(H264Error::Unavailable)
        }
    }

    /// True (once) when the callback could not hand off a frame because the
    /// output channel was full; the caller must force a keyframe and clear LTR.
    pub fn take_overflow(&mut self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.inner.take_overflow()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Identity of this encoder session; changes on every recreate.
    pub fn session_id(&self) -> u64 {
        #[cfg(target_os = "macos")]
        {
            self.inner.session_id
        }
        #[cfg(not(target_os = "macos"))]
        {
            0
        }
    }
}

/// Whether the encoder for `codec` supports long-term reference frames.
///
/// Probed once per codec through `VTCopySupportedPropertyDictionaryForEncoder`
/// with the same low-latency specification the session will use, so the answer
/// is known before any encoder exists (`meta.features` is computed from it).
/// Always `false` when `SE_DESKTOP_LTR=0`, when the OS lacks the LTR symbols,
/// or on non-macOS targets.
pub fn ltr_supported(codec: VideoCodec) -> bool {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = codec;
        false
    }
    #[cfg(target_os = "macos")]
    {
        if ltr_disabled_by_env() {
            return false;
        }
        // Probed once per codec: the answer is fixed for the process, and
        // `info`/`start` ask on every request.
        static CACHE: std::sync::OnceLock<std::sync::Mutex<[Option<bool>; 2]>> =
            std::sync::OnceLock::new();
        let cache = CACHE.get_or_init(|| std::sync::Mutex::new([None; 2]));
        let index = match codec {
            VideoCodec::H264 => 0usize,
            VideoCodec::Hevc => 1usize,
        };
        if let Ok(guard) = cache.lock() {
            if let Some(supported) = guard[index] {
                return supported;
            }
        }
        let supported = macos::probe_ltr(codec);
        if let Ok(mut guard) = cache.lock() {
            guard[index] = Some(supported);
        }
        supported
    }
}

/// `SE_DESKTOP_LTR=0` disables long-term references (the rollback switch).
/// Read once; the process does not re-read it on a live stream.
fn ltr_disabled_by_env() -> bool {
    static DISABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DISABLED.get_or_init(|| std::env::var("SE_DESKTOP_LTR").is_ok_and(|value| value.trim() == "0"))
}

/// RGB A row copy used by [`macos`]; pure so it is testable with a synthetic
/// stride. `source_stride` and `destination_stride` are bytes per row and
/// must both be at least `width * 4`; destination padding is left untouched
/// so a padded row never overwrites the previous row's tail.
fn copy_rgba_to_bgra(
    source: &[u8],
    source_stride: usize,
    destination: &mut [u8],
    destination_stride: usize,
    width: usize,
    height: usize,
) -> Result<(), H264Error> {
    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| H264Error::Rejected("invalid_pixel_buffer_layout".into()))?;
    if width == 0 || height == 0 || row_bytes == 0 {
        return Err(H264Error::Rejected("invalid_pixel_buffer_layout".into()));
    }
    if source_stride < row_bytes || destination_stride < row_bytes {
        return Err(H264Error::Rejected("invalid_pixel_buffer_layout".into()));
    }
    let source_bytes = (height - 1)
        .checked_mul(source_stride)
        .and_then(|n| n.checked_add(row_bytes))
        .ok_or_else(|| H264Error::Rejected("invalid_pixel_buffer_layout".into()))?;
    let destination_bytes = (height - 1)
        .checked_mul(destination_stride)
        .and_then(|n| n.checked_add(row_bytes))
        .ok_or_else(|| H264Error::Rejected("invalid_pixel_buffer_layout".into()))?;
    if source.len() < source_bytes || destination.len() < destination_bytes {
        return Err(H264Error::Rejected("invalid_pixel_buffer_layout".into()));
    }
    for row in 0..height {
        let source_start = row * source_stride;
        let destination_start = row * destination_stride;
        let src = &source[source_start..source_start + row_bytes];
        let dst = &mut destination[destination_start..destination_start + row_bytes];
        for (pixel, out) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            // RGBA -> BGRA.
            out[0] = pixel[2];
            out[1] = pixel[1];
            out[2] = pixel[0];
            out[3] = pixel[3];
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{EncodedH264, EncoderClock, H264Error, SubmittedFrame, PTS_TICKS_PER_SECOND};
    use image::RgbaImage;
    use objc2_core_foundation::{
        CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
    };
    use objc2_core_media::{
        kCMSampleAttachmentKey_NotSync, CMBlockBuffer, CMFormatDescription, CMSampleBuffer,
    };
    use objc2_core_video::{
        kCVPixelFormatType_32BGRA, CVPixelBuffer, CVPixelBufferGetPixelFormatType,
        CVPixelBufferLockFlags,
    };
    use std::{
        ffi::c_void,
        ptr::{self, NonNull},
        sync::{
            atomic::{AtomicU64, Ordering},
            mpsc::{sync_channel, Receiver, SyncSender, TryRecvError},
            Mutex,
        },
    };

    type OSStatus = i32;
    type CFTypeRef = *const c_void;
    type VTCompressionSessionRef = *mut c_void;
    type CMSampleBufferRef = *mut c_void;
    type CMImageBufferRef = *const c_void;

    const K_CM_VIDEO_CODEC_TYPE_H264: u32 = 0x6176_6331; // 'avc1'
    const K_CM_VIDEO_CODEC_TYPE_HEVC: u32 = 0x6876_6331; // 'hvc1'
    /// Hard cap for one access unit; a 4K keyframe is well below this.
    const MAX_SAMPLE_BYTES: usize = 16 * 1024 * 1024;
    const AVCC_HEADER_BYTES: i32 = 4;

    /// C `CMTime` layout (value/timescale = seconds).
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CMTime {
        value: i64,
        timescale: i32,
        flags: u32,
        epoch: i64,
    }

    impl CMTime {
        fn seconds(value: i64, timescale: i32) -> Self {
            Self {
                value,
                timescale,
                flags: 1, // kCMTimeFlags_Valid
                epoch: 0,
            }
        }

        fn invalid() -> Self {
            Self::default()
        }
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
        fn CFRelease(cf: CFTypeRef);
        fn CFArrayGetCount(array: CFTypeRef) -> isize;
        fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> *const c_void;
        fn CFDictionaryContainsKey(dict: CFTypeRef, key: CFTypeRef) -> u8;
        fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
        fn CFNumberGetValue(number: CFTypeRef, the_type: i32, value_ptr: *mut c_void) -> u8;
    }

    /// `kCFNumberSInt64Type` for `CFNumberGetValue`.
    const K_CF_NUMBER_SINT64: i32 = 4;

    #[link(name = "VideoToolbox", kind = "framework")]
    extern "C" {
        static kVTCompressionPropertyKey_RealTime: *const CFString;
        static kVTCompressionPropertyKey_AllowFrameReordering: *const CFString;
        static kVTCompressionPropertyKey_ProfileLevel: *const CFString;
        static kVTCompressionPropertyKey_AverageBitRate: *const CFString;
        /// CFArray of [bytes per second, seconds]; a hard rate ceiling for the
        /// low-latency encoder. Present since macOS 10.8.
        static kVTCompressionPropertyKey_DataRateLimits: *const CFString;
        static kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration: *const CFString;
        static kVTCompressionPropertyKey_ExpectedFrameRate: *const CFString;
        /// Encoder-specification key (not a session property): hardware first.
        static kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: *const CFString;
        static kVTProfileLevel_H264_High_AutoLevel: *const CFString;
        static kVTProfileLevel_H264_Main_AutoLevel: *const CFString;
        /// HEVC Main profile, automatic level. Present on every HEVC-capable
        /// macOS (10.13+), so a null value simply means "do not set a profile".
        static kVTProfileLevel_HEVC_Main_AutoLevel: *const CFString;
        static kVTEncodeFrameOptionKey_ForceKeyFrame: *const CFString;

        fn VTCompressionSessionCreate(
            allocator: CFTypeRef,
            width: i32,
            height: i32,
            codec_type: u32,
            encoder_specification: CFTypeRef,
            source_image_buffer_attributes: CFTypeRef,
            compressed_data_allocator: CFTypeRef,
            output_callback: Option<OutputCallback>,
            output_callback_ref_con: *mut c_void,
            compression_session_out: *mut VTCompressionSessionRef,
        ) -> OSStatus;
        fn VTCompressionSessionPrepareToEncodeFrames(session: VTCompressionSessionRef) -> OSStatus;
        fn VTSessionSetProperty(
            session: VTCompressionSessionRef,
            key: CFTypeRef,
            value: CFTypeRef,
        ) -> OSStatus;
        fn VTCompressionSessionEncodeFrame(
            session: VTCompressionSessionRef,
            image_buffer: *mut CVPixelBuffer,
            presentation_time_stamp: CMTime,
            duration: CMTime,
            frame_properties: CFTypeRef,
            source_frame_ref_con: *mut c_void,
            info_flags_out: *mut u32,
        ) -> OSStatus;
        fn VTCompressionSessionCompleteFrames(
            session: VTCompressionSessionRef,
            complete_until_presentation_time_stamp: CMTime,
        ) -> OSStatus;
        fn VTCompressionSessionInvalidate(session: VTCompressionSessionRef);
        /// macOS 10.13+. Builds the supported-property dictionary for the
        /// encoder that would be chosen for `codec_type`/`encoder_specification`.
        fn VTCopySupportedPropertyDictionaryForEncoder(
            width: i32,
            height: i32,
            codec_type: u32,
            encoder_specification: CFTypeRef,
            encoder_id_out: *mut CFTypeRef,
            supported_properties_out: *mut CFTypeRef,
        ) -> OSStatus;
    }

    /// VideoToolbox symbol names that are newer than this binary's deployment
    /// target. They are resolved with `dlsym(RTLD_DEFAULT, ..)` at runtime so
    /// an older macOS simply reports "unsupported" instead of aborting in dyld
    /// at launch (a Rust `extern static` is a strong reference).
    mod symbols {
        /// Encoder-specification hint: drop the normal VBV/rate-control delay
        /// (macOS 11.3). Some encoders on older macOS reject the key.
        pub const ENABLE_LOW_LATENCY_RATE_CONTROL: &str =
            "kVTVideoEncoderSpecification_EnableLowLatencyRateControl";
        /// Enable Long Term Reference frames during encoding (macOS 12.0).
        pub const ENABLE_LTR: &str = "kVTCompressionPropertyKey_EnableLTR";
        /// Per-frame CFArray of acknowledged LTR tokens (macOS 12.0).
        pub const ACKNOWLEDGED_LTR_TOKENS: &str = "kVTEncodeFrameOptionKey_AcknowledgedLTRTokens";
        /// Per-frame request for an LTR refresh frame (macOS 12.0).
        pub const FORCE_LTR_REFRESH: &str = "kVTEncodeFrameOptionKey_ForceLTRRefresh";
        /// Sample attachment carrying the LTR token (macOS 12.0).
        pub const REQUIRE_LTR_ACKNOWLEDGEMENT_TOKEN: &str =
            "kVTSampleAttachmentKey_RequireLTRAcknowledgementToken";
    }

    /// A framework `CFStringRef` constant. The symbol lives for the whole
    /// process, so sharing the raw pointer across threads is sound.
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Symbol(*const CFString);

    // SAFETY: the pointer targets an immutable framework constant that never
    // moves or is released for the lifetime of the process.
    unsafe impl Send for Symbol {}
    unsafe impl Sync for Symbol {}

    /// Resolves a VideoToolbox `CFStringRef` symbol by name. `None` when the
    /// running OS does not export it. The returned pointer is a framework
    /// constant with process lifetime; it is never released.
    fn load_symbol(name: &str) -> Option<Symbol> {
        let cstring = std::ffi::CString::new(name).ok()?;
        // SAFETY: `dlsym` with `RTLD_DEFAULT` only looks the symbol up; the
        // pointer it returns is a permanent framework constant.
        let pointer = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                cstring.as_ptr().cast::<std::ffi::c_char>(),
            )
        };
        if pointer.is_null() {
            return None;
        }
        // `dlsym` returns the address of the exported `CFStringRef` variable,
        // not the string itself: read the variable to get the constant.
        // SAFETY: the symbol is a `const CFStringRef` exported by VideoToolbox.
        let value = unsafe { *pointer.cast::<*const CFString>() };
        if value.is_null() {
            return None;
        }
        Some(Symbol(value))
    }

    /// Each optional symbol is resolved once per process.
    macro_rules! cached_symbol {
        ($fn_name:ident, $constant:ident) => {
            fn $fn_name() -> Option<Symbol> {
                static CELL: std::sync::OnceLock<Option<Symbol>> = std::sync::OnceLock::new();
                *CELL.get_or_init(|| load_symbol(symbols::$constant))
            }
        };
    }

    cached_symbol!(
        low_latency_rate_control_key,
        ENABLE_LOW_LATENCY_RATE_CONTROL
    );
    cached_symbol!(enable_ltr_key, ENABLE_LTR);
    cached_symbol!(acknowledged_ltr_tokens_key, ACKNOWLEDGED_LTR_TOKENS);
    cached_symbol!(force_ltr_refresh_key, FORCE_LTR_REFRESH);
    cached_symbol!(
        require_ltr_acknowledgement_token_key,
        REQUIRE_LTR_ACKNOWLEDGEMENT_TOKEN
    );

    type OutputCallback = unsafe extern "C" fn(
        output_callback_ref_con: *mut c_void,
        source_frame_ref_con: *mut c_void,
        status: OSStatus,
        info_flags: u32,
        sample_buffer: CMSampleBufferRef,
    );

    /// Bounded handoff between the VideoToolbox callback thread and the
    /// encode-consumer side. Capacity 4 absorbs normal scheduling jitter; a
    /// full channel drops the frame into `overflow` so the stream forces a
    /// fresh keyframe instead of publishing a broken reference chain.
    const ENCODED_CHANNEL_CAPACITY: usize = 4;
    /// `kVTEncodeInfo_FrameDropped` (VideoToolbox VTErrors.h).
    const K_VT_ENCODE_INFO_FRAME_DROPPED: u32 = 1 << 1;

    /// Per-frame metadata passed through `source_frame_ref_con` and recovered
    /// (and freed) in `output_callback`.
    struct FrameMeta {
        requested_refresh: bool,
        width: u32,
        height: u32,
        session_id: u64,
        display_time_ns: u64,
        submission_id: u64,
    }

    enum EncoderEvent {
        Frame(SubmittedFrame),
        Error(H264Error),
    }

    /// State shared with the VideoToolbox output callback. The callback runs on
    /// a framework-owned thread until `CompleteFrames` in `drop_session`
    /// returns; every field is internally synchronized or write-once.
    struct CallbackCtx {
        sender: Mutex<SyncSender<EncoderEvent>>,
        waker: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
        codec: super::VideoCodec,
        pending: std::sync::atomic::AtomicUsize,
        overflow: AtomicU64,
        dropped: AtomicU64,
    }

    // The channel sender is mutex-guarded and the atomics are lock-free.
    unsafe impl Send for CallbackCtx {}
    unsafe impl Sync for CallbackCtx {}

    fn send_event(ctx: &CallbackCtx, event: EncoderEvent) {
        // Non-blocking by contract: the callback runs on VT's thread and must
        // never wait on the consumer. A full channel is an overflow.
        let sender = ctx
            .sender
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if sender.try_send(event).is_ok() {
            ctx.pending.fetch_add(1, Ordering::Release);
        } else {
            ctx.overflow.fetch_add(1, Ordering::Relaxed);
        }
        drop(sender);
        let waker = ctx
            .waker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(wake) = waker {
            wake();
        }
    }

    unsafe extern "C" fn output_callback(
        ref_con: *mut c_void,
        source: *mut c_void,
        status: OSStatus,
        info_flags: u32,
        sample_buffer: CMSampleBufferRef,
    ) {
        if ref_con.is_null() {
            return;
        }
        // SAFETY: ref_con is the `Box<CallbackCtx>` owned by the live session;
        // `CompleteFrames` guarantees no callback runs after `ctx` is freed.
        let ctx = unsafe { &*(ref_con as *const CallbackCtx) };
        // SAFETY: `source` is the `Box<FrameMeta>` created by `submit_buffer`;
        // VideoToolbox returns it exactly once per submitted frame (including
        // dropped frames), so this reclaims the allocation without leaking.
        let meta = if source.is_null() {
            None
        } else {
            Some(unsafe { Box::from_raw(source as *mut FrameMeta) })
        };
        if status != 0 {
            ctx.dropped.fetch_add(1, Ordering::Relaxed);
            send_event(
                ctx,
                EncoderEvent::Error(H264Error::Rejected(format!(
                    "encode_callback(status={status})"
                ))),
            );
            return;
        }
        if sample_buffer.is_null() || (info_flags & K_VT_ENCODE_INFO_FRAME_DROPPED) != 0 {
            ctx.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let Some(meta) = meta else {
            ctx.dropped.fetch_add(1, Ordering::Relaxed);
            send_event(
                ctx,
                EncoderEvent::Error(H264Error::Rejected("missing_frame_meta".into())),
            );
            return;
        };
        // Copy the access unit into plain Rust memory on the callback thread;
        // no CoreMedia object crosses the channel.
        match unsafe { extract(sample_buffer, ctx.codec) } {
            Ok(Some(mut frame)) => {
                frame.width = meta.width;
                frame.height = meta.height;
                // `recovery` is only ever a P-sized refresh; an IDR is
                // self-contained and already `key: true` on the wire.
                frame.recovery = meta.requested_refresh && !frame.keyframe;
                send_event(
                    ctx,
                    EncoderEvent::Frame(SubmittedFrame {
                        encoded: frame,
                        session_id: meta.session_id,
                        display_time_ns: meta.display_time_ns,
                        submission_id: meta.submission_id,
                    }),
                );
            }
            Ok(None) => {}
            Err(error) => {
                ctx.dropped.fetch_add(1, Ordering::Relaxed);
                send_event(ctx, EncoderEvent::Error(error));
            }
        }
    }

    /// `[bytes_per_second * 1.25, 1.0]` as a CFArray of CFNumber, matching
    /// Apple's documented `kVTCompressionPropertyKey_DataRateLimits` shape.
    fn data_rate_limits(bitrate_kbps: u32) -> CFRetained<CFArray<CFNumber>> {
        let limit = CFNumber::new_f64(super::data_rate_limit_bytes(bitrate_kbps));
        let window = CFNumber::new_f64(1.0);
        let limit_ref: &CFNumber = &limit;
        let window_ref: &CFNumber = &window;
        CFArray::from_objects(&[limit_ref, window_ref])
    }

    static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

    pub(super) struct Encoder {
        session: VTCompressionSessionRef,
        ctx: Box<CallbackCtx>,
        receiver: Receiver<EncoderEvent>,
        clock: EncoderClock,
        codec: super::VideoCodec,
        pub(super) session_id: u64,
        /// Pixel format of the first buffer seen by this session; VideoToolbox
        /// infers its input format once, so a later mismatch is rejected.
        pixel_format: Option<u32>,
        /// True only when the session was created with the low-latency rate
        /// control specification (macOS 11.3+ encoder that accepted the key).
        /// Such sessions must not carry `DataRateLimits`: the combination makes
        /// the encoder drop frames on large scene changes (Sunshine).
        low_latency: bool,
        /// True when `EnableLTR` was accepted by this session.
        ltr_enabled: bool,
    }

    impl Encoder {
        pub(super) fn new(
            codec: super::VideoCodec,
            width: u32,
            height: u32,
            bitrate_kbps: u32,
            fps: u32,
        ) -> Result<Self, H264Error> {
            let codec_type = match codec {
                super::VideoCodec::H264 => K_CM_VIDEO_CODEC_TYPE_H264,
                super::VideoCodec::Hevc => K_CM_VIDEO_CODEC_TYPE_HEVC,
            };
            let (sender, receiver) = sync_channel(ENCODED_CHANNEL_CAPACITY);
            let mut ctx = Box::new(CallbackCtx {
                sender: Mutex::new(sender),
                waker: Mutex::new(None),
                codec,
                pending: std::sync::atomic::AtomicUsize::new(0),
                overflow: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
            });
            // Prefer hardware, but never require it: a NULL/empty specification
            // would also let VT pick the software encoder.
            let hardware_key: &CFString =
                unsafe { &*kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder };
            let low_latency_key = low_latency_rate_control_key();
            let mut keys: Vec<&CFString> = vec![hardware_key];
            let mut values: Vec<&CFBoolean> = vec![CFBoolean::new(true)];
            if let Some(Symbol(low_latency_key)) = low_latency_key {
                // Best-effort hint: older macOS/encoders may not know the key.
                keys.push(unsafe { &*low_latency_key });
                values.push(CFBoolean::new(true));
            }
            let specification = CFDictionary::from_slices(keys.as_slice(), values.as_slice());
            let mut session: VTCompressionSessionRef = ptr::null_mut();
            let status = unsafe {
                VTCompressionSessionCreate(
                    ptr::null(),
                    width as i32,
                    height as i32,
                    codec_type,
                    CFRetained::as_ptr(&specification).as_ptr() as CFTypeRef,
                    ptr::null(),
                    ptr::null(),
                    Some(output_callback),
                    (&mut *ctx) as *mut CallbackCtx as *mut c_void,
                    &mut session,
                )
            };
            let mut low_latency = status == 0 && keys.len() > 1;
            let status = if status != 0 && keys.len() > 1 {
                // Some encoders on older macOS reject the low-latency hint.
                // Retry with hardware acceleration only so streaming still works.
                log::warn!("desktop_h264_low_latency_spec_unsupported status={status}");
                let fallback = CFDictionary::from_slices(&keys[..1], &values[..1]);
                unsafe {
                    VTCompressionSessionCreate(
                        ptr::null(),
                        width as i32,
                        height as i32,
                        codec_type,
                        CFRetained::as_ptr(&fallback).as_ptr() as CFTypeRef,
                        ptr::null(),
                        ptr::null(),
                        Some(output_callback),
                        (&mut *ctx) as *mut CallbackCtx as *mut c_void,
                        &mut session,
                    )
                };
                if status == 0 {
                    // The hardware-only fallback is not a low-latency session.
                    low_latency = false;
                }
                status
            } else {
                status
            };
            if status != 0 || session.is_null() {
                return Err(H264Error::Rejected(format!(
                    "VTCompressionSessionCreate(status={status})"
                )));
            }
            let mut encoder = Self {
                session,
                ctx,
                receiver,
                clock: EncoderClock::new(fps),
                codec,
                session_id: NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed),
                pixel_format: None,
                low_latency,
                ltr_enabled: false,
            };
            if let Err(error) = encoder.configure(bitrate_kbps) {
                // Explicit teardown nulls the session so Drop does not release it twice.
                encoder.drop_session();
                return Err(error);
            }
            Ok(encoder)
        }

        /// True when the session accepted `EnableLTR`; LTR frame options are
        /// only meaningful on such a session.
        pub(super) fn ltr_enabled(&self) -> bool {
            self.ltr_enabled
        }

        fn configure(&mut self, bitrate_kbps: u32) -> Result<(), H264Error> {
            let mut failures = Vec::new();
            let mut set = |key: *const CFString, value: CFTypeRef, name: &str| {
                if key.is_null() {
                    return;
                }
                let status = unsafe { VTSessionSetProperty(self.session, key as CFTypeRef, value) };
                if status != 0 {
                    failures.push(format!("{name}:{status}"));
                }
            };
            let boolean = |value: bool| -> CFTypeRef {
                CFBoolean::new(value) as *const CFBoolean as CFTypeRef
            };
            set(
                unsafe { kVTCompressionPropertyKey_RealTime },
                boolean(true),
                "RealTime",
            );
            set(
                unsafe { kVTCompressionPropertyKey_AllowFrameReordering },
                boolean(false),
                "AllowFrameReordering",
            );
            let bitrate = CFNumber::new_i32((bitrate_kbps.max(1) * 1000) as i32);
            set(
                unsafe { kVTCompressionPropertyKey_AverageBitRate },
                CFRetained::as_ptr(&bitrate).as_ptr() as CFTypeRef,
                "AverageBitRate",
            );
            // Hard rate ceiling used by the low-latency rate controller. Best
            // effort: older encoders may report an error but AverageBitRate
            // still bounds the stream. A low-latency session must NOT set it
            // (see `low_latency`); the hardware-only fallback keeps it.
            if !self.low_latency {
                let limits = data_rate_limits(bitrate_kbps);
                set(
                    unsafe { kVTCompressionPropertyKey_DataRateLimits },
                    CFRetained::as_ptr(&limits).as_ptr() as CFTypeRef,
                    "DataRateLimits",
                );
            }
            let fps = CFNumber::new_i32(self.clock.fps() as i32);
            set(
                unsafe { kVTCompressionPropertyKey_ExpectedFrameRate },
                CFRetained::as_ptr(&fps).as_ptr() as CFTypeRef,
                "ExpectedFrameRate",
            );
            let interval =
                CFNumber::new_i32(super::super::codec::H264_KEYFRAME_INTERVAL_SECONDS as i32);
            set(
                unsafe { kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration },
                CFRetained::as_ptr(&interval).as_ptr() as CFTypeRef,
                "MaxKeyFrameIntervalDuration",
            );
            // Long-term references: only a low-latency session whose encoder
            // advertises `EnableLTR` (probed per codec by `ltr_supported`, which
            // also honors the SE_DESKTOP_LTR=0 rollback switch) gets it, so a
            // session never carries an option its encoder rejects.
            self.ltr_enabled = false;
            if self.low_latency && super::ltr_supported(self.codec) {
                if let Some(Symbol(enable_ltr)) = enable_ltr_key() {
                    let status = unsafe {
                        VTSessionSetProperty(self.session, enable_ltr as CFTypeRef, boolean(true))
                    };
                    if status == 0 {
                        self.ltr_enabled = true;
                    } else {
                        failures.push(format!("EnableLTR:{status}"));
                    }
                }
            }
            match self.codec {
                super::VideoCodec::H264 => {
                    // High profile first; Main is the documented fallback on
                    // older GPUs.
                    let high = unsafe { kVTProfileLevel_H264_High_AutoLevel };
                    if !high.is_null() {
                        let status = unsafe {
                            VTSessionSetProperty(
                                self.session,
                                kVTCompressionPropertyKey_ProfileLevel as CFTypeRef,
                                high as CFTypeRef,
                            )
                        };
                        if status != 0 {
                            let main = unsafe { kVTProfileLevel_H264_Main_AutoLevel };
                            if !main.is_null() {
                                let status = unsafe {
                                    VTSessionSetProperty(
                                        self.session,
                                        kVTCompressionPropertyKey_ProfileLevel as CFTypeRef,
                                        main as CFTypeRef,
                                    )
                                };
                                if status != 0 {
                                    failures.push(format!("ProfileLevel:{status}"));
                                }
                            }
                        }
                    }
                }
                super::VideoCodec::Hevc => {
                    let main = unsafe { kVTProfileLevel_HEVC_Main_AutoLevel };
                    if !main.is_null() {
                        let status = unsafe {
                            VTSessionSetProperty(
                                self.session,
                                kVTCompressionPropertyKey_ProfileLevel as CFTypeRef,
                                main as CFTypeRef,
                            )
                        };
                        if status != 0 {
                            failures.push(format!("ProfileLevel:{status}"));
                        }
                    }
                }
            }
            // Rate control and profile hints are best-effort. RealTime and
            // frame reordering are mandatory for a low-latency stream.
            if let Some(fatal) = failures.iter().find(|entry| {
                entry.starts_with("RealTime") || entry.starts_with("AllowFrameReordering")
            }) {
                return Err(H264Error::Rejected(fatal.clone()));
            }
            if !failures.is_empty() {
                log::warn!(
                    "desktop_h264_property_fallback properties={}",
                    failures.join(",")
                );
            }
            let status = unsafe { VTCompressionSessionPrepareToEncodeFrames(self.session) };
            if status != 0 {
                return Err(H264Error::Rejected(format!(
                    "VTCompressionSessionPrepareToEncodeFrames(status={status})"
                )));
            }
            log::info!(
                "desktop_encoder_ltr enabled={} codec={} low_latency={}",
                self.ltr_enabled,
                self.codec.stream_codec().as_str(),
                self.low_latency
            );
            Ok(())
        }

        /// Applies a new target bitrate to an already-created session. Older
        /// encoders that reject live changes return `Rejected` so the stream
        /// logs the boundary and keeps the previous rate.
        pub(super) fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), H264Error> {
            if self.session.is_null() {
                return Err(H264Error::Rejected("session_closed".into()));
            }
            let bitrate = CFNumber::new_i32((bitrate_kbps.max(1) * 1000) as i32);
            let status = unsafe {
                VTSessionSetProperty(
                    self.session,
                    kVTCompressionPropertyKey_AverageBitRate as CFTypeRef,
                    CFRetained::as_ptr(&bitrate).as_ptr() as CFTypeRef,
                )
            };
            if status != 0 {
                return Err(H264Error::Rejected(format!("set_bitrate(status={status})")));
            }
            // Refresh the hard ceiling alongside AverageBitRate. The bitrate
            // already applied if this fails, so it is a best-effort refinement.
            // A low-latency session never carries DataRateLimits (see `new`).
            if self.low_latency {
                return Ok(());
            }
            let limits = data_rate_limits(bitrate_kbps);
            let status = unsafe {
                VTSessionSetProperty(
                    self.session,
                    kVTCompressionPropertyKey_DataRateLimits as CFTypeRef,
                    CFRetained::as_ptr(&limits).as_ptr() as CFTypeRef,
                )
            };
            if status != 0 {
                log::warn!("desktop_h264_data_rate_limits_failed status={status}");
            }
            Ok(())
        }

        /// Frame rate the session currently runs at (see `H264Encoder::fps`).
        pub(super) fn fps(&self) -> u32 {
            self.clock.fps()
        }

        /// Live frame-rate switch (see `H264Encoder::set_fps`). The clock only
        /// moves once VideoToolbox accepted the new rate, so the PTS cadence
        /// and the encoder's own rate control never disagree. The current rate
        /// returns before any framework call.
        pub(super) fn set_fps(&mut self, fps: u32) -> Result<(), H264Error> {
            if self.session.is_null() {
                return Err(H264Error::Rejected("session_closed".into()));
            }
            let fps = super::validate_fps(fps)?;
            if fps == self.clock.fps() {
                return Ok(());
            }
            let previous = self.clock.fps();
            let rate = CFNumber::new_i32(fps as i32);
            // SAFETY: the live session is exclusively borrowed; the framework
            // key and the retained CFNumber are valid for the property call.
            let status = unsafe {
                VTSessionSetProperty(
                    self.session,
                    kVTCompressionPropertyKey_ExpectedFrameRate as CFTypeRef,
                    CFRetained::as_ptr(&rate).as_ptr() as CFTypeRef,
                )
            };
            if status != 0 {
                return Err(H264Error::Rejected(format!("set_fps(status={status})")));
            }
            // The periodic IDR bound is time-based. Re-asserting it after the
            // rate change makes the encoder recompute its frame count from the
            // new ExpectedFrameRate, so 6 and 120 fps wait equally long for an
            // IDR. Best effort, as at creation.
            let interval =
                CFNumber::new_i32(super::super::codec::H264_KEYFRAME_INTERVAL_SECONDS as i32);
            // SAFETY: same live session; interval outlives this synchronous call.
            let status = unsafe {
                VTSessionSetProperty(
                    self.session,
                    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration as CFTypeRef,
                    CFRetained::as_ptr(&interval).as_ptr() as CFTypeRef,
                )
            };
            if status != 0 {
                log::warn!(
                    "desktop_h264_property_fallback properties=MaxKeyFrameIntervalDuration:{status}"
                );
            }
            self.clock.set_fps(fps);
            log::info!("desktop_encoder_fps_changed from={previous} to={fps}");
            Ok(())
        }

        pub(super) fn encode(
            &mut self,
            image: &RgbaImage,
            width: u32,
            height: u32,
            force_keyframe: bool,
            force_ltr_refresh: bool,
            acked: &[u64],
        ) -> Result<Option<EncodedH264>, H264Error> {
            let pixel_buffer = copy_to_pixel_buffer(image, width, height)?;
            self.submit_buffer(
                pixel_buffer.as_ptr(),
                width,
                height,
                force_keyframe,
                force_ltr_refresh,
                acked,
                0,
                0,
            )?;
            self.finish_blocking()
        }

        /// Asynchronous RGBA submission (used by the stream's caller-supplied
        /// capture path). VideoToolbox retains the converted buffer internally.
        #[allow(
            clippy::too_many_arguments,
            reason = "submission carries frame metadata inline to avoid a per-frame allocation"
        )]
        pub(super) fn submit_rgba(
            &mut self,
            image: &RgbaImage,
            width: u32,
            height: u32,
            force_keyframe: bool,
            force_ltr_refresh: bool,
            acked: &[u64],
            display_time_ns: u64,
            submission_id: u64,
        ) -> Result<(), H264Error> {
            let pixel_buffer = copy_to_pixel_buffer(image, width, height)?;
            self.submit_buffer(
                pixel_buffer.as_ptr(),
                width,
                height,
                force_keyframe,
                force_ltr_refresh,
                acked,
                display_time_ns,
                submission_id,
            )
        }

        /// Zero-copy synchronous wrapper: submit, complete, return the last
        /// frame. Kept for existing callers/tests; the live stream uses
        /// `submit_pixel_buffer` + `take_event` without `CompleteFrames`.
        pub(super) fn encode_pixel_buffer(
            &mut self,
            pixel_buffer: *mut CVPixelBuffer,
            force_keyframe: bool,
            force_ltr_refresh: bool,
            acked: &[u64],
        ) -> Result<Option<EncodedH264>, H264Error> {
            self.submit_pixel_buffer(pixel_buffer, force_keyframe, force_ltr_refresh, acked, 0, 0)?;
            self.finish_blocking()
        }

        /// Zero-copy asynchronous submission: ScreenCaptureKit hands us a
        /// retained NV12 `CVPixelBuffer`; VideoToolbox retains it until its
        /// output callback fires, so the caller keeps ownership.
        pub(super) fn submit_pixel_buffer(
            &mut self,
            pixel_buffer: *mut CVPixelBuffer,
            force_keyframe: bool,
            force_ltr_refresh: bool,
            acked: &[u64],
            display_time_ns: u64,
            submission_id: u64,
        ) -> Result<(), H264Error> {
            // SAFETY: `pixel_buffer` is non-null (checked by the public
            // wrappers) and points to a live CVPixelBuffer retained by the
            // stream for this call.
            let width = objc2_core_video::CVPixelBufferGetWidth(unsafe { &*pixel_buffer }) as u32;
            let height = objc2_core_video::CVPixelBufferGetHeight(unsafe { &*pixel_buffer }) as u32;
            if width == 0 || height == 0 || width % 2 != 0 || height % 2 != 0 {
                return Err(H264Error::Rejected(
                    "invalid_pixel_buffer_dimensions".into(),
                ));
            }
            self.submit_buffer(
                pixel_buffer,
                width,
                height,
                force_keyframe,
                force_ltr_refresh,
                acked,
                display_time_ns,
                submission_id,
            )
        }

        #[allow(
            clippy::too_many_arguments,
            reason = "submission carries frame metadata inline to avoid a per-frame allocation"
        )]
        fn submit_buffer(
            &mut self,
            pixel_buffer: *mut CVPixelBuffer,
            width: u32,
            height: u32,
            force_keyframe: bool,
            force_ltr_refresh: bool,
            acked: &[u64],
            display_time_ns: u64,
            submission_id: u64,
        ) -> Result<(), H264Error> {
            if self.session.is_null() {
                return Err(H264Error::Rejected("session_closed".into()));
            }
            // VideoToolbox latches the source pixel format from the first
            // buffer; mixing NV12 and BGRA in one session is undefined.
            // SAFETY: `pixel_buffer` is non-null and live for the duration of
            // this submission (checked by the public wrappers).
            let format = CVPixelBufferGetPixelFormatType(unsafe { &*pixel_buffer });
            match self.pixel_format {
                Some(expected) if expected != format => {
                    return Err(H264Error::Rejected("pixel_format_mismatch".into()));
                }
                Some(_) => {}
                None => self.pixel_format = Some(format),
            }
            // One continuous timeline: the duration follows the current rate,
            // the PTS picks up where the previous frame ended.
            let (pts, duration) = self.clock.tick()?;
            let pts = CMTime::seconds(pts, PTS_TICKS_PER_SECOND as i32);
            let duration = CMTime::seconds(duration, PTS_TICKS_PER_SECOND as i32);

            // An IDR supersedes a pending refresh: both flags on the same frame
            // are ambiguous, and an IDR invalidates every acknowledged LTR.
            let requested_refresh = force_ltr_refresh && !force_keyframe && self.ltr_enabled;
            let frame_properties = frame_properties(force_keyframe, requested_refresh, acked);
            let frame_properties_ref = frame_properties.as_ref().map_or(ptr::null(), |dict| {
                CFRetained::as_ptr(dict).as_ptr() as CFTypeRef
            });
            // Per-frame metadata: recovered and freed in `output_callback`.
            let meta = Box::new(FrameMeta {
                requested_refresh,
                width,
                height,
                session_id: self.session_id,
                display_time_ns,
                submission_id,
            });
            let meta_ptr = Box::into_raw(meta);
            let mut info_flags = 0u32;
            // SAFETY: `self.session` is a live session owned by this encoder;
            // VideoToolbox retains `pixel_buffer` until its callback fires. On
            // success `meta_ptr` ownership passes to the callback (which frees
            // it exactly once); on failure it is reclaimed below.
            let status = unsafe {
                VTCompressionSessionEncodeFrame(
                    self.session,
                    pixel_buffer,
                    pts,
                    duration,
                    frame_properties_ref,
                    meta_ptr.cast::<c_void>(),
                    &mut info_flags,
                )
            };
            if status != 0 {
                // The callback is only invoked for accepted frames: reclaim the
                // metadata allocation here so a rejected submit never leaks.
                // SAFETY: `meta_ptr` came from `Box::into_raw` above and VT
                // never received ownership because EncodeFrame failed.
                drop(unsafe { Box::from_raw(meta_ptr) });
                return Err(H264Error::Rejected(format!(
                    "VTCompressionSessionEncodeFrame(status={status})"
                )));
            }
            Ok(())
        }

        /// Completes every in-flight frame and returns the last access unit
        /// produced. Used by the synchronous wrappers only.
        fn finish_blocking(&mut self) -> Result<Option<EncodedH264>, H264Error> {
            self.flush()?;
            let mut encoded = None;
            while let Some(event) = self.take_event() {
                let frame = event?;
                encoded = Some(frame.encoded);
            }
            Ok(encoded)
        }

        /// Blocks until all pending callbacks have run. Reconigure/teardown
        /// only: the steady-state stream never calls CompleteFrames.
        pub(super) fn flush(&mut self) -> Result<(), H264Error> {
            if self.session.is_null() {
                return Ok(());
            }
            let status =
                unsafe { VTCompressionSessionCompleteFrames(self.session, CMTime::invalid()) };
            if status != 0 {
                return Err(H264Error::Rejected(format!(
                    "VTCompressionSessionCompleteFrames(status={status})"
                )));
            }
            Ok(())
        }

        pub(super) fn set_waker(&mut self, waker: std::sync::Arc<dyn Fn() + Send + Sync>) {
            *self
                .ctx
                .waker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(waker);
        }

        pub(super) fn has_encoded_ready(&self) -> bool {
            self.ctx.pending.load(Ordering::Acquire) > 0
                || self.ctx.overflow.load(Ordering::Relaxed) > 0
        }

        pub(super) fn take_event(&mut self) -> Option<Result<SubmittedFrame, H264Error>> {
            match self.receiver.try_recv() {
                Ok(EncoderEvent::Frame(frame)) => {
                    self.ctx.pending.fetch_sub(1, Ordering::AcqRel);
                    Some(Ok(frame))
                }
                Ok(EncoderEvent::Error(error)) => {
                    self.ctx.pending.fetch_sub(1, Ordering::AcqRel);
                    Some(Err(error))
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => None,
            }
        }

        pub(super) fn take_overflow(&mut self) -> bool {
            self.ctx.overflow.swap(0, Ordering::Relaxed) != 0
        }

        /// Drop order contract: flush every queued frame through the output
        /// callback while the session AND the `CallbackCtx` refcon are still
        /// valid, then invalidate, then release the session. `CompleteFrames`
        /// blocks until all pending callbacks have run, so no callback can
        /// outlive `ctx`. Remaining channel events are pure Rust and are freed
        /// with the receiver.
        fn drop_session(&mut self) {
            if !self.session.is_null() {
                let session = self.session;
                self.session = ptr::null_mut();
                // SAFETY: `session` is a live VTCompressionSessionRef owned by
                // this encoder; the order below is the documented teardown.
                unsafe {
                    let status = VTCompressionSessionCompleteFrames(session, CMTime::invalid());
                    if status != 0 {
                        log::warn!("desktop_h264_flush_failed status={status}");
                    }
                    VTCompressionSessionInvalidate(session);
                    CFRelease(session as CFTypeRef);
                }
            }
        }
    }

    impl Drop for Encoder {
        fn drop(&mut self) {
            // Documented order: CompleteFrames -> Invalidate -> CFRelease.
            self.drop_session();
        }
    }

    /// Frame options for one encode. The acknowledged-token set is attached to
    /// *every* frame (not just the refresh): the SDK documents it as a per-frame
    /// option and does not promise that VT retains it across frames. Re-sending
    /// an already-acknowledged token is harmless; forgetting it would turn a
    /// `ForceLTRRefresh` into a full IDR. An IDR never carries LTR options.
    fn frame_properties(
        force_keyframe: bool,
        force_ltr_refresh: bool,
        acked: &[u64],
    ) -> Option<CFRetained<CFDictionary<CFString, CFType>>> {
        let force_key: &CFString = unsafe { &*kVTEncodeFrameOptionKey_ForceKeyFrame };
        let force_value = CFBoolean::new(true);
        if force_keyframe {
            // CF types deref to CFType.
            return Some(CFDictionary::from_slices(&[force_key], &[&*force_value]));
        }
        let mut keys: Vec<&CFString> = Vec::new();
        let mut values: Vec<&CFType> = Vec::new();
        if force_ltr_refresh {
            if let Some(Symbol(refresh)) = force_ltr_refresh_key() {
                keys.push(unsafe { &*refresh });
                values.push(force_value);
            }
        }
        let numbers: Vec<CFRetained<CFNumber>> = acked
            .iter()
            .map(|token| CFNumber::new_i64(*token as i64))
            .collect();
        let refs: Vec<&CFNumber> = numbers.iter().map(|number| &**number).collect();
        // The CFArray must outlive the dictionary build below.
        let acked_entry = match acknowledged_ltr_tokens_key() {
            Some(Symbol(acked_key)) if !refs.is_empty() => {
                Some((acked_key, CFArray::from_objects(refs.as_slice())))
            }
            _ => None,
        };
        if let Some((acked_key, array)) = &acked_entry {
            keys.push(unsafe { &**acked_key });
            let value: &CFType = array;
            values.push(value);
        }
        if keys.is_empty() {
            return None;
        }
        Some(CFDictionary::from_slices(
            keys.as_slice(),
            values.as_slice(),
        ))
    }

    fn copy_to_pixel_buffer(
        image: &RgbaImage,
        width: u32,
        height: u32,
    ) -> Result<PixelBuffer, H264Error> {
        let mut raw: *mut CVPixelBuffer = ptr::null_mut();
        let status = unsafe {
            objc2_core_video::CVPixelBufferCreate(
                None,
                width as usize,
                height as usize,
                kCVPixelFormatType_32BGRA,
                None,
                NonNull::new_unchecked(&mut raw),
            )
        };
        if status != 0 || raw.is_null() {
            return Err(H264Error::Rejected(format!(
                "CVPixelBufferCreate(status={status})"
            )));
        }
        let buffer = PixelBuffer(raw);
        let pixel_buffer: &CVPixelBuffer = unsafe { &*raw };
        let lock = unsafe {
            objc2_core_video::CVPixelBufferLockBaseAddress(pixel_buffer, CVPixelBufferLockFlags(0))
        };
        if lock != 0 {
            return Err(H264Error::Rejected(format!(
                "CVPixelBufferLockBaseAddress(status={lock})"
            )));
        }
        let base = objc2_core_video::CVPixelBufferGetBaseAddress(pixel_buffer);
        let stride = objc2_core_video::CVPixelBufferGetBytesPerRow(pixel_buffer);
        let copy_result = if base.is_null() || stride < width as usize * 4 {
            Err(H264Error::Rejected("invalid_pixel_buffer_layout".into()))
        } else {
            let length = stride
                .checked_mul(height as usize)
                .ok_or_else(|| H264Error::Rejected("invalid_pixel_buffer_layout".into()))?;
            let destination = unsafe { std::slice::from_raw_parts_mut(base as *mut u8, length) };
            super::copy_rgba_to_bgra(
                image.as_raw(),
                image.width() as usize * 4,
                destination,
                stride,
                width as usize,
                height as usize,
            )
        };
        let unlock = unsafe {
            objc2_core_video::CVPixelBufferUnlockBaseAddress(
                pixel_buffer,
                CVPixelBufferLockFlags(0),
            )
        };
        if unlock != 0 && copy_result.is_ok() {
            return Err(H264Error::Rejected(format!(
                "CVPixelBufferUnlockBaseAddress(status={unlock})"
            )));
        }
        copy_result?;
        Ok(buffer)
    }

    struct PixelBuffer(*mut CVPixelBuffer);

    impl PixelBuffer {
        fn as_ptr(&self) -> *mut CVPixelBuffer {
            self.0
        }
    }

    impl Drop for PixelBuffer {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0 as CFTypeRef) };
            }
        }
    }

    unsafe fn extract(
        sample: *mut c_void,
        codec: super::VideoCodec,
    ) -> Result<Option<EncodedH264>, H264Error> {
        let sample: &CMSampleBuffer = unsafe { &*(sample as *const CMSampleBuffer) };
        // A sample without a format description or data buffer is not "no
        // output": it is a broken access unit. Return an error so the caller
        // forces a fresh IDR instead of silently dropping the frame.
        let format = unsafe { sample.format_description() }
            .ok_or_else(|| H264Error::Rejected("missing_format_description".into()))?;
        let block = unsafe { sample.data_buffer() }
            .ok_or_else(|| H264Error::Rejected("missing_data_buffer".into()))?;
        // One sample buffer carries one H.264 access unit. Multiple samples
        // would be separate access units and cannot be concatenated into one
        // AVCC sample.
        if unsafe { sample.num_samples() } > 1 {
            return Err(H264Error::Rejected("multiple_samples_in_buffer".into()));
        }
        // `CMSampleBufferGetTotalSampleSize` is 0 when the buffer has no sample
        // size array, so fall back to the whole block buffer. `CMBlockBufferGetDataLength`
        // covers every segment of a non-contiguous / multi-block buffer, and
        // `CMBlockBufferCopyDataBytes` walks those segments, unlike a raw pointer.
        let block_length = unsafe { block.data_length() };
        let total_sample_size = unsafe { sample.total_sample_size() };
        let length = if total_sample_size == 0 {
            block_length
        } else if total_sample_size <= block_length {
            total_sample_size
        } else {
            return Err(H264Error::Rejected("invalid_sample_length".into()));
        };
        if length == 0 || length > MAX_SAMPLE_BYTES {
            return Err(H264Error::Rejected("invalid_sample_length".into()));
        }
        let mut bytes = vec![0u8; length];
        let destination = NonNull::new(bytes.as_mut_ptr() as *mut c_void)
            .ok_or_else(|| H264Error::Rejected("empty_sample_buffer".into()))?;
        let status = unsafe { block.copy_data_bytes(0, length, destination) };
        if status != 0 {
            return Err(H264Error::Rejected(format!(
                "CMBlockBufferCopyDataBytes(status={status})"
            )));
        }
        let keyframe = unsafe { is_keyframe(sample) };
        let ltr_token = unsafe { ltr_token(sample) };
        let (vps, sps, pps) = if keyframe {
            unsafe { parameter_sets(&format, codec)? }
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        Ok(Some(EncodedH264 {
            codec,
            keyframe,
            width: 0, // filled by the caller from the session
            height: 0,
            vps,
            sps,
            pps,
            sample: bytes,
            ltr_token,
            recovery: false,
        }))
    }

    /// `kVTSampleAttachmentKey_RequireLTRAcknowledgementToken` of the first
    /// sample attachment: a CFNumber that the receiver returns as an
    /// acknowledgement. `None` when the OS lacks the symbol, the frame is not
    /// an LTR, or the attachment is not a number.
    unsafe fn ltr_token(sample: &CMSampleBuffer) -> Option<u64> {
        let Symbol(key) = require_ltr_acknowledgement_token_key()?;
        let attachments = unsafe { sample.sample_attachments_array(false) }?;
        let array = CFRetained::as_ptr(&attachments).as_ptr() as CFTypeRef;
        if array.is_null() || unsafe { CFArrayGetCount(array) } <= 0 {
            return None;
        }
        let dict = unsafe { CFArrayGetValueAtIndex(array, 0) };
        if dict.is_null() {
            return None;
        }
        let value = unsafe { CFDictionaryGetValue(dict, key as CFTypeRef) };
        if value.is_null() {
            return None;
        }
        let mut token = 0i64;
        let ok =
            unsafe { CFNumberGetValue(value, K_CF_NUMBER_SINT64, (&mut token as *mut i64).cast()) };
        (ok != 0 && token >= 0).then_some(token as u64)
    }

    unsafe fn is_keyframe(sample: &CMSampleBuffer) -> bool {
        let Some(attachments) = (unsafe { sample.sample_attachments_array(false) }) else {
            return true;
        };
        let array = CFRetained::as_ptr(&attachments).as_ptr() as CFTypeRef;
        if array.is_null() {
            return true;
        }
        let count = unsafe { CFArrayGetCount(array) };
        if count <= 0 {
            return true;
        }
        let dict = unsafe { CFArrayGetValueAtIndex(array, 0) };
        if dict.is_null() {
            return true;
        }
        // AVFoundation marks non-sync frames with `NotSync`; absent means IDR.
        let not_sync = unsafe { kCMSampleAttachmentKey_NotSync } as *const CFString as CFTypeRef;
        if not_sync.is_null() {
            return true;
        }
        (unsafe { CFDictionaryContainsKey(dict, not_sync) }) == 0
    }

    unsafe fn parameter_sets(
        format: &CMFormatDescription,
        codec: super::VideoCodec,
    ) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>), H264Error> {
        match codec {
            super::VideoCodec::H264 => {
                // CMFormatDescription is an opaque CF type; the H.264 accessor
                // accepts it directly.
                let mut sps = Vec::new();
                let mut pps = Vec::new();
                let mut count = 0usize;
                let mut header_length = 0i32;
                for index in 0..2usize {
                    let mut pointer: *const u8 = ptr::null();
                    let mut size = 0usize;
                    let status = unsafe {
                        objc2_core_media::CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                            format,
                            index,
                            &mut pointer,
                            &mut size,
                            &mut count,
                            &mut header_length,
                        )
                    };
                    if status != 0 {
                        return Err(H264Error::Rejected(format!(
                            "CMVideoFormatDescriptionGetH264ParameterSetAtIndex(index={index},status={status})"
                        )));
                    }
                    if pointer.is_null() || size == 0 || size > 1024 {
                        return Err(H264Error::Rejected("invalid_parameter_set".into()));
                    }
                    let bytes = unsafe { std::slice::from_raw_parts(pointer, size) }.to_vec();
                    if index == 0 {
                        sps = bytes;
                    } else {
                        pps = bytes;
                    }
                }
                if count < 2 {
                    return Err(H264Error::Rejected("missing_parameter_sets".into()));
                }
                if header_length != AVCC_HEADER_BYTES {
                    return Err(H264Error::Rejected(format!(
                        "unexpected_nal_length_size:{header_length}"
                    )));
                }
                Ok((Vec::new(), sps, pps))
            }
            super::VideoCodec::Hevc => unsafe { hevc_parameter_sets(format) },
        }
    }

    /// HEVC carries VPS/SPS/PPS. The decoder-configuration record order is
    /// defined by ISO/IEC 14496-15 (indices 0/1/2), but classify by NAL type so
    /// a record carrying extra NALs still yields the three required sets.
    unsafe fn hevc_parameter_sets(
        format: &CMFormatDescription,
    ) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>), H264Error> {
        let mut count = 0usize;
        let mut header_length = 0i32;
        let status = unsafe {
            objc2_core_media::CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                format,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut count,
                &mut header_length,
            )
        };
        if status != 0 || count == 0 {
            return Err(H264Error::Rejected(format!(
                "CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(count,status={status})"
            )));
        }
        let mut vps: Option<Vec<u8>> = None;
        let mut sps: Option<Vec<u8>> = None;
        let mut pps: Option<Vec<u8>> = None;
        for index in 0..count {
            let mut pointer: *const u8 = ptr::null();
            let mut size = 0usize;
            let status = unsafe {
                objc2_core_media::CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                    format,
                    index,
                    &mut pointer,
                    &mut size,
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            if status != 0 || pointer.is_null() || size == 0 || size > 1024 {
                return Err(H264Error::Rejected(format!(
                    "invalid_hevc_parameter_set(index={index},status={status})"
                )));
            }
            let bytes = unsafe { std::slice::from_raw_parts(pointer, size) }.to_vec();
            match hevc_nal_type(&bytes) {
                32 => vps = Some(bytes),
                33 => sps = Some(bytes),
                34 => pps = Some(bytes),
                _ => {}
            }
        }
        if header_length != AVCC_HEADER_BYTES {
            return Err(H264Error::Rejected(format!(
                "unexpected_nal_length_size:{header_length}"
            )));
        }
        match (vps, sps, pps) {
            (Some(vps), Some(sps), Some(pps)) => Ok((vps, sps, pps)),
            _ => Err(H264Error::Rejected("missing_hevc_parameter_sets".into())),
        }
    }

    /// HEVC NAL unit type: forbidden_zero_bit(1) + nal_unit_type(6).
    fn hevc_nal_type(nal: &[u8]) -> u8 {
        nal.first().map_or(0, |byte| (byte >> 1) & 0x3f)
    }

    /// Cheap session lifecycle check used by `available()`/`available_hevc()`.
    pub(super) fn probe(codec: super::VideoCodec) -> Result<(), String> {
        let encoder = Encoder::new(codec, 320, 240, 1_000, 30).map_err(|error| error.reason())?;
        drop(encoder);
        Ok(())
    }

    /// True when the encoder chosen for `codec` under the low-latency
    /// specification lists `EnableLTR` in its supported properties. Uses the
    /// same encoder specification as `Encoder::new` so the answer matches the
    /// session that will actually be created.
    pub(super) fn probe_ltr(codec: super::VideoCodec) -> bool {
        let (Some(Symbol(enable_ltr)), Some(Symbol(low_latency))) =
            (enable_ltr_key(), low_latency_rate_control_key())
        else {
            return false;
        };
        let codec_type = match codec {
            super::VideoCodec::H264 => K_CM_VIDEO_CODEC_TYPE_H264,
            super::VideoCodec::Hevc => K_CM_VIDEO_CODEC_TYPE_HEVC,
        };
        let hardware_key: &CFString =
            unsafe { &*kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder };
        let low_latency_key: &CFString = unsafe { &*low_latency };
        let specification = CFDictionary::from_slices(
            &[hardware_key, low_latency_key],
            &[CFBoolean::new(true), CFBoolean::new(true)],
        );
        let mut encoder_id: CFTypeRef = ptr::null();
        let mut supported: CFTypeRef = ptr::null();
        let status = unsafe {
            VTCopySupportedPropertyDictionaryForEncoder(
                320,
                240,
                codec_type,
                CFRetained::as_ptr(&specification).as_ptr() as CFTypeRef,
                &mut encoder_id,
                &mut supported,
            )
        };
        if status != 0 || supported.is_null() {
            log::info!(
                "desktop_ltr_probe_failed codec={} status={status}",
                codec.stream_codec().as_str()
            );
            return false;
        }
        let contains = unsafe { CFDictionaryContainsKey(supported, enable_ltr as CFTypeRef) != 0 };
        if !encoder_id.is_null() {
            unsafe { CFRelease(encoder_id) };
        }
        if contains {
            log::info!(
                "desktop_ltr_supported codec={}",
                codec.stream_codec().as_str()
            );
        }
        unsafe { CFRelease(supported) };
        contains
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    use std::time::Instant;

    /// Synthetic frames need no screen-recording permission (no TCC prompt).
    fn synthetic(width: u32, height: u32, tick: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let a = ((x + tick) & 0xff) as u8;
            let b = ((y * 3 / 2 + tick * 5) & 0xff) as u8;
            Rgba([a, b, a.wrapping_add(b), 255])
        })
    }

    #[test]
    fn rgba_to_bgra_copy_honors_a_padded_destination_stride() {
        let (width, height) = (2usize, 3usize);
        let source_stride = width * 4;
        let destination_stride = width * 4 + 8; // padded, as CVPixelBuffer may return
        let source: Vec<u8> = (0..(source_stride * height) as u8).collect();
        let mut destination = vec![0xAAu8; destination_stride * height];
        copy_rgba_to_bgra(
            &source,
            source_stride,
            &mut destination,
            destination_stride,
            width,
            height,
        )
        .unwrap();
        for row in 0..height {
            for x in 0..width {
                let s = row * source_stride + x * 4;
                let d = row * destination_stride + x * 4;
                assert_eq!(
                    &destination[d..d + 4],
                    &[source[s + 2], source[s + 1], source[s], source[s + 3]],
                    "row={row} pixel={x}"
                );
            }
            // The row padding is never overwritten by the next row's copy.
            let pad = row * destination_stride + width * 4;
            assert!(
                destination[pad..pad + 8].iter().all(|byte| *byte == 0xAA),
                "row {row} padding must stay untouched"
            );
        }
        // A stride narrower than one row cannot be copied safely.
        let mut too_short = vec![0u8; destination_stride * height];
        assert!(copy_rgba_to_bgra(
            &source,
            source_stride,
            &mut too_short,
            width * 4 - 4,
            width,
            height
        )
        .is_err());
    }

    #[test]
    fn video_toolbox_encodes_idr_with_parameter_sets() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let (width, height) = (1280, 720);
        let mut encoder = H264Encoder::new(width, height, 4_000, 30).expect("create encoder");
        assert_eq!(encoder.dimensions(), (1280, 720));

        let frames = 60u32;
        let mut keyframes = 0u32;
        let mut total_bytes = 0usize;
        let mut delta_bytes = 0usize;
        let mut deltas = 0u32;
        let started = Instant::now();
        for tick in 0..frames {
            let image = synthetic(width, height, tick * 4);
            let encoded = encoder
                .encode(&image, tick == 0, false, &[])
                .expect("encode frame")
                .expect("video toolbox returned a frame");
            assert_even(&encoded);
            if encoded.keyframe {
                keyframes += 1;
                assert_eq!(encoded.sps.first().map(|b| b & 0x1f), Some(7));
                assert_eq!(encoded.pps.first().map(|b| b & 0x1f), Some(8));
                assert!(!encoded.sps.is_empty() && !encoded.pps.is_empty());
            } else {
                assert!(encoded.sps.is_empty() && encoded.pps.is_empty());
                deltas += 1;
                delta_bytes += encoded.sample.len();
            }
            // The AVCC sample must be structurally valid, exactly as framed.
            let mut offset = 0usize;
            while offset < encoded.sample.len() {
                assert!(encoded.sample.len() - offset >= 4, "truncated NAL length");
                let len = u32::from_be_bytes(encoded.sample[offset..offset + 4].try_into().unwrap())
                    as usize;
                assert!(len > 0, "empty NAL");
                offset += 4 + len;
                assert!(offset <= encoded.sample.len(), "NAL length overflow");
            }
            assert_eq!(offset, encoded.sample.len(), "trailing sample bytes");
            total_bytes += encoded.sample.len() + encoded.sps.len() + encoded.pps.len();

            // Every packet must round-trip through the frozen wire framing.
            let frame = super::super::codec::H264Frame {
                header: super::super::codec::H264Header {
                    r#type: super::super::codec::H264FrameType::H264,
                    display: "1".into(),
                    seq: u64::from(tick),
                    w: encoded.width,
                    h: encoded.height,
                    key: encoded.keyframe,
                    ps: if encoded.keyframe {
                        vec![encoded.sps.len() as u32, encoded.pps.len() as u32]
                    } else {
                        Vec::new()
                    },
                    len: encoded.sample.len() as u32,
                    ltr: None,
                    recovery: None,
                    ts: None,
                },
                payload: encoded.payload(),
            };
            let packet = super::super::codec::encode_h264_frame(&frame).expect("frame valid");
            super::super::codec::decode_h264_frame(&packet).expect("frame round-trips");
        }
        let elapsed = started.elapsed();
        let fps = f64::from(frames) / elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
        eprintln!(
            "h264 synthetic benchmark: frames={frames} size={width}x{height} keyframes={keyframes} \
             deltas={deltas} total_bytes={total_bytes} avg_delta_bytes={} fps={fps:.1} \
             avg_bytes_per_frame={:.0} bitrate_mbps={:.2}",
            delta_bytes / deltas.max(1) as usize,
            total_bytes as f64 / f64::from(frames),
            (total_bytes as f64 * 8.0) / elapsed.as_secs_f64() / 1_000_000.0,
        );
        assert!(keyframes >= 1, "at least the first frame must be an IDR");
        assert!(deltas > 0, "later frames must be deltas");
        assert!(total_bytes > 0);
        // Throughput is reported, not benchmarked: the whole lib test binary
        // runs in parallel, so a strict fps floor here would be flaky. The
        // floor only catches a completely stalled hardware encoder.
        assert!(
            fps >= 3.0,
            "host encoder should exceed 3fps at 720p, got {fps:.1}"
        );
    }

    fn assert_even(encoded: &EncodedH264) {
        assert_eq!(encoded.width % 2, 0);
        assert_eq!(encoded.height % 2, 0);
    }

    #[test]
    fn odd_capture_is_cropped_to_even_dimensions() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let (width, height) = (1919, 1081);
        let mut encoder = H264Encoder::new(width, height, 4_000, 30).expect("create encoder");
        assert_eq!(encoder.dimensions(), (1918, 1080));
        let image = synthetic(width, height, 0);
        let encoded = encoder.encode(&image, true, false, &[]).unwrap().unwrap();
        assert_eq!((encoded.width, encoded.height), (1918, 1080));
        assert!(encoded.keyframe);
    }

    /// Forced keyframes must always carry SPS/PPS, including mid-stream.
    #[test]
    fn forced_keyframe_carries_parameter_sets() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let mut encoder = H264Encoder::new(640, 360, 2_000, 30).expect("create encoder");
        let mut saw_delta = false;
        for tick in 0..20u32 {
            let encoded = encoder
                .encode(&synthetic(640, 360, tick), false, false, &[])
                .unwrap()
                .unwrap();
            if !encoded.keyframe {
                saw_delta = true;
            }
        }
        assert!(saw_delta, "expected at least one delta frame");
        let forced = encoder
            .encode(&synthetic(640, 360, 99), true, false, &[])
            .unwrap()
            .unwrap();
        assert!(forced.keyframe, "forced keyframe must be an IDR");
        assert!(!forced.sps.is_empty() && !forced.pps.is_empty());
    }

    /// HEVC hardware encoding: a keyframe must carry VPS/SPS/PPS (NAL types
    /// 32/33/34) and round-trip through the shared 3-slot wire framing.
    #[test]
    fn video_toolbox_encodes_hevc_idr_with_three_parameter_sets() {
        let _guard = lock_test_encoder();
        if !available_hevc() {
            eprintln!("skipping: HEVC VideoToolbox unavailable on this host");
            return;
        }
        let (width, height) = (640, 360);
        let mut encoder = H264Encoder::new_with_codec(VideoCodec::Hevc, width, height, 2_000, 30)
            .expect("create HEVC encoder");
        let encoded = encoder
            .encode(&synthetic(width, height, 0), true, false, &[])
            .expect("encode HEVC keyframe")
            .expect("HEVC encoder returned a frame");
        assert_eq!(encoded.codec, VideoCodec::Hevc);
        assert!(encoded.keyframe, "the first frame must be an IDR");
        assert_eq!(encoded.vps[0] >> 1 & 0x3f, 32, "VPS NAL type");
        assert_eq!(encoded.sps[0] >> 1 & 0x3f, 33, "SPS NAL type");
        assert_eq!(encoded.pps[0] >> 1 & 0x3f, 34, "PPS NAL type");
        // Exactly the frozen 3-slot contract, verified end to end.
        let frame = super::super::codec::H264Frame {
            header: super::super::codec::H264Header {
                r#type: super::super::codec::H264FrameType::Hevc,
                display: "1".into(),
                seq: 0,
                w: encoded.width,
                h: encoded.height,
                key: true,
                ps: vec![
                    encoded.vps.len() as u32,
                    encoded.sps.len() as u32,
                    encoded.pps.len() as u32,
                ],
                len: encoded.sample.len() as u32,
                ltr: None,
                recovery: None,
                ts: None,
            },
            payload: encoded.payload(),
        };
        let packet = super::super::codec::encode_h264_frame(&frame).expect("valid HEVC frame");
        let decoded = super::super::codec::decode_h264_frame(&packet).expect("round-trips");
        assert_eq!(decoded.codec(), super::super::codec::StreamCodec::Hevc);
        assert_eq!(decoded.header.ps.len(), 3);

        // A follow-up frame must still encode after the IDR.
        let delta = encoder
            .encode(&synthetic(width, height, 7), false, false, &[])
            .expect("encode HEVC delta")
            .expect("HEVC delta produced");
        assert!(!delta.sample.is_empty());
        if !delta.keyframe {
            assert!(delta.vps.is_empty() && delta.sps.is_empty() && delta.pps.is_empty());
        }
    }

    /// Zero-copy path: encode a BGRA `CVPixelBuffer` directly (no RGBA copy),
    /// as ScreenCaptureKit delivers it.
    #[test]
    fn video_toolbox_encodes_a_retained_pixel_buffer_without_copy() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let (width, height) = (320u32, 240u32);
        let mut encoder = H264Encoder::new(width, height, 1_000, 30).expect("create encoder");
        let pixel_buffer = fill_pixel_buffer(width, height);
        let encoded = encoder
            .encode_pixel_buffer(pixel_buffer.0, true, false, &[])
            .expect("encode CVPixelBuffer")
            .expect("frame produced");
        assert!(encoded.keyframe);
        assert_eq!((encoded.width, encoded.height), (width, height));
        assert!(!encoded.sample.is_empty());
        assert_eq!(encoded.sps[0] & 0x1f, 7);
        assert_eq!(encoded.pps[0] & 0x1f, 8);
    }

    /// A retained BGRA CVPixelBuffer holding a deterministic gradient.
    struct TestPixelBuffer(*mut objc2_core_video::CVPixelBuffer);

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const std::ffi::c_void);
    }

    impl Drop for TestPixelBuffer {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0 as *const std::ffi::c_void) };
        }
    }

    fn fill_pixel_buffer(width: u32, height: u32) -> TestPixelBuffer {
        use objc2_core_video::{
            kCVPixelFormatType_32BGRA, CVPixelBuffer, CVPixelBufferGetBaseAddress,
            CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
            CVPixelBufferUnlockBaseAddress,
        };
        use std::ptr::NonNull;
        let mut raw: *mut CVPixelBuffer = std::ptr::null_mut();
        let status = unsafe {
            objc2_core_video::CVPixelBufferCreate(
                None,
                width as usize,
                height as usize,
                kCVPixelFormatType_32BGRA,
                None,
                NonNull::new_unchecked(&mut raw),
            )
        };
        assert_eq!(status, 0, "CVPixelBufferCreate");
        let buffer = TestPixelBuffer(raw);
        let view = unsafe { &*raw };
        assert_eq!(
            unsafe { CVPixelBufferLockBaseAddress(view, CVPixelBufferLockFlags(0)) },
            0
        );
        let base = CVPixelBufferGetBaseAddress(view) as *mut u8;
        let stride = CVPixelBufferGetBytesPerRow(view);
        for y in 0..height as usize {
            for x in 0..width as usize {
                let offset = y * stride + x * 4;
                unsafe {
                    *base.add(offset) = (x & 0xff) as u8;
                    *base.add(offset + 1) = (y & 0xff) as u8;
                    *base.add(offset + 2) = ((x + y) & 0xff) as u8;
                    *base.add(offset + 3) = 255;
                }
            }
        }
        assert_eq!(
            unsafe { CVPixelBufferUnlockBaseAddress(view, CVPixelBufferLockFlags(0)) },
            0
        );
        buffer
    }

    /// Deterministic NV12 (`420v`) CVPixelBuffer matching the ScreenCaptureKit
    /// delivery format.
    fn fill_nv12_pixel_buffer(width: u32, height: u32, tick: u8) -> TestPixelBuffer {
        use objc2_core_video::{
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, CVPixelBuffer,
            CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
            CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount,
            CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
        };
        use std::ptr::NonNull;
        let mut raw: *mut CVPixelBuffer = std::ptr::null_mut();
        let status = unsafe {
            objc2_core_video::CVPixelBufferCreate(
                None,
                width as usize,
                height as usize,
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                None,
                NonNull::new_unchecked(&mut raw),
            )
        };
        assert_eq!(status, 0, "CVPixelBufferCreate NV12");
        let buffer = TestPixelBuffer(raw);
        let view = unsafe { &*raw };
        let format = CVPixelBufferGetPixelFormatType(view);
        assert_eq!(format, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
        assert_eq!(CVPixelBufferGetPlaneCount(view), 2);
        assert_eq!(
            unsafe { CVPixelBufferLockBaseAddress(view, CVPixelBufferLockFlags(0)) },
            0
        );
        let y_base = CVPixelBufferGetBaseAddressOfPlane(view, 0) as *mut u8;
        let y_stride = CVPixelBufferGetBytesPerRowOfPlane(view, 0);
        let uv_base = CVPixelBufferGetBaseAddressOfPlane(view, 1) as *mut u8;
        let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(view, 1);
        assert!(!y_base.is_null() && !uv_base.is_null());
        for y in 0..height as usize {
            for x in 0..width as usize {
                let value = (x.wrapping_add(usize::from(tick)) & 0xff) as u8;
                // SAFETY: `y_base` is the locked luma plane with `y_stride` bytes per row.
                unsafe { *y_base.add(y * y_stride + x) = value };
            }
        }
        for y in 0..(height as usize).div_ceil(2) {
            for x in 0..(width as usize).div_ceil(2) {
                let offset = y * uv_stride + x * 2;
                // SAFETY: `uv_base` is the locked interleaved chroma plane.
                unsafe {
                    *uv_base.add(offset) = 128u8.wrapping_add(tick);
                    *uv_base.add(offset + 1) = 128;
                }
            }
        }
        assert_eq!(
            unsafe { CVPixelBufferUnlockBaseAddress(view, CVPixelBufferLockFlags(0)) },
            0
        );
        buffer
    }

    /// Hardware encode of NV12 (`420v`) buffers exactly as ScreenCaptureKit
    /// delivers them: IDR with parameter sets followed by a delta.
    #[test]
    fn video_toolbox_encodes_nv12_pixel_buffer_idr_and_delta() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let (width, height) = (320u32, 240u32);
        let mut encoder = H264Encoder::new(width, height, 1_500, 30).expect("create encoder");
        let first = fill_nv12_pixel_buffer(width, height, 0);
        let idr = encoder
            .encode_pixel_buffer(first.0, true, false, &[])
            .expect("encode NV12 keyframe")
            .expect("NV12 keyframe produced");
        assert!(idr.keyframe, "first NV12 frame must be an IDR");
        assert_eq!((idr.width, idr.height), (width, height));
        assert_eq!(idr.sps[0] & 0x1f, 7);
        assert_eq!(idr.pps[0] & 0x1f, 8);
        assert!(!idr.sample.is_empty());
        let second = fill_nv12_pixel_buffer(width, height, 40);
        let delta = encoder
            .encode_pixel_buffer(second.0, false, false, &[])
            .expect("encode NV12 delta")
            .expect("NV12 delta produced");
        assert!(!delta.keyframe, "follow-up NV12 frame must be a delta");
        assert!(delta.sps.is_empty() && delta.pps.is_empty());
        assert!(!delta.sample.is_empty());
    }

    /// Submission without any `CompleteFrames`: the callback hands every frame
    /// back through the bounded channel, in order, with session metadata.
    #[test]
    fn async_pipeline_encodes_multiple_frames_without_completing() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let (width, height) = (320u32, 240u32);
        let mut encoder = H264Encoder::new(width, height, 4_000, 60).expect("create encoder");
        let frames = 8u64;
        // Gentle per-frame changes (a small moving block) keep the low-latency
        // rate controller from skipping frames, so every submission must come
        // back through the channel.
        let base = synthetic(width, height, 0);
        for tick in 0..frames {
            let mut image = base.clone();
            let top = tick as u32 * 8;
            for y in top..top + 16 {
                for x in 0..16 {
                    image.put_pixel(x, y, Rgba([220, 40, 40, 255]));
                }
            }
            encoder
                .submit_rgba(&image, tick == 0, false, &[], tick * 16_666_667, 100 + tick)
                .expect("submit async frame");
        }
        // No CompleteFrames call: poll the channel until every frame has been
        // handed back by the callback thread.
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let mut received = Vec::new();
        while (received.len() as u64) < frames && Instant::now() < deadline {
            if let Some(event) = encoder.try_recv_encoded() {
                received.push(event.expect("async encode error"));
            } else {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        assert_eq!(
            received.len() as u64,
            frames,
            "every async frame must arrive without CompleteFrames"
        );
        assert!(received[0].encoded.keyframe, "first async frame is an IDR");
        let session_id = encoder.session_id();
        for (index, frame) in received.iter().enumerate() {
            assert_eq!(frame.submission_id, 100 + index as u64, "order preserved");
            assert_eq!(frame.session_id, session_id);
            assert_eq!(frame.display_time_ns, index as u64 * 16_666_667);
            assert_eq!((frame.encoded.width, frame.encoded.height), (width, height));
            assert!(!frame.encoded.sample.is_empty());
            if index > 0 {
                assert!(!frame.encoded.keyframe, "later frames must be deltas");
            }
        }
        assert!(
            !encoder.take_overflow(),
            "channel must not overflow in test"
        );
    }

    /// Mixing BGRA and NV12 in one VideoToolbox session is rejected so the
    /// stream recreates the encoder instead of feeding an undefined format.
    #[test]
    fn mixing_pixel_formats_in_one_session_is_rejected() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let (width, height) = (320u32, 240u32);
        let mut encoder = H264Encoder::new(width, height, 1_500, 30).expect("create encoder");
        let bgra = fill_pixel_buffer(width, height);
        encoder
            .encode_pixel_buffer(bgra.0, true, false, &[])
            .expect("BGRA frame encodes")
            .expect("BGRA frame produced");
        let nv12 = fill_nv12_pixel_buffer(width, height, 0);
        let error = encoder
            .submit_pixel_buffer(nv12.0, false, false, &[], 0, 0)
            .expect_err("mismatched pixel format must be rejected");
        assert!(
            matches!(&error, H264Error::Rejected(reason) if reason == "pixel_format_mismatch"),
            "unexpected error: {error:?}"
        );
    }

    /// A live session must accept a new bitrate and keep encoding afterwards.
    #[test]
    fn live_encoder_accepts_a_new_bitrate() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let mut encoder = H264Encoder::new(640, 360, 4_000, 30).expect("create encoder");
        encoder.set_bitrate(2_000).expect("live bitrate update");
        let encoded = encoder
            .encode(&synthetic(640, 360, 1), true, false, &[])
            .unwrap()
            .unwrap();
        assert!(encoded.keyframe);
        assert!(!encoded.sample.is_empty());
    }

    // -- Long-term reference (LTR) -------------------------------------------------

    /// Frames with enough change that the encoder does not emit a trivially
    /// small P frame: a moving block plus a varying gradient.
    fn ltr_synthetic(width: u32, height: u32, tick: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let moving = if (x + tick * 9) % 320 < 160 && (y + tick * 5) % 180 < 90 {
                255u8
            } else {
                0u8
            };
            Rgba([
                moving,
                ((y * 3 / 2 + tick * 5) & 0xff) as u8,
                ((x + tick) & 0xff) as u8,
                255,
            ])
        })
    }

    /// Desktop-like content: a fixed detailed background (text/icons stand-in)
    /// with one small moving window, so an IDR is expensive while a reference
    /// frame a few ticks old still predicts almost the whole picture.
    fn desktop_like(width: u32, height: u32, tick: u32) -> RgbaImage {
        let (box_x, box_y) = ((tick * 12) % (width - 96), (tick * 7) % (height - 96));
        RgbaImage::from_fn(width, height, |x, y| {
            if x >= box_x && x < box_x + 96 && y >= box_y && y < box_y + 96 {
                return Rgba([240, 40, 40, 255]);
            }
            let h = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77);
            let h = (h ^ (h >> 13)).wrapping_mul(0xC2B2_AE35);
            let v = (h >> 24) as u8;
            Rgba([v, v.wrapping_add((x / 8) as u8), v ^ (y as u8), 255])
        })
    }

    /// Plan §4: with LTR enabled the encoder returns a token; acknowledging it
    /// on frame k and forcing `ForceLTRRefresh` on frame k+5 (with the cumulative
    /// set attached to every frame) yields a non-IDR frame clearly smaller than
    /// an IDR. This is the multi-frame probe RV-006 asked for.
    #[test]
    fn ltr_refresh_after_acknowledgement_is_a_small_non_idr_frame() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        if !ltr_supported(VideoCodec::H264) {
            eprintln!("skipping: this host's H.264 encoder does not list EnableLTR");
            return;
        }
        let (width, height) = (1280, 720);
        let mut encoder = H264Encoder::new(width, height, 4_000, 30).expect("create encoder");
        assert!(
            encoder.ltr_enabled(),
            "the session must have EnableLTR when ltr_supported is true"
        );
        // IDR baseline for the size comparison.
        let idr = encoder
            .encode(&desktop_like(width, height, 0), true, false, &[])
            .expect("encode idr")
            .expect("idr produced");
        assert!(idr.keyframe);
        let idr_bytes = idr.sample.len();
        eprintln!("ltr probe: idr_bytes={idr_bytes}");

        // Encode frames until the encoder tags one as a long-term reference.
        let mut acked: Vec<u64> = Vec::new();
        let mut token_frame = None;
        let mut k = 0u32;
        while token_frame.is_none() && k < 60 {
            let frame = encoder
                .encode(&desktop_like(width, height, k + 1), false, false, &acked)
                .expect("encode delta")
                .expect("delta produced");
            assert!(!frame.keyframe, "only the first frame is an IDR");
            if let Some(token) = frame.ltr_token {
                token_frame = Some((k, token, frame.sample.len()));
                acked.push(token);
            }
            k += 1;
        }
        let Some((token_at, token, token_bytes)) = token_frame else {
            panic!("encoder never issued an LTR token in 60 frames although EnableLTR is listed");
        };
        eprintln!("ltr probe: token_frame={token_at} token_bytes={token_bytes}");
        // Keep encoding with the cumulative set attached to every frame; five
        // frames after the token, force a refresh.
        let mut refresh_frame = None;
        for step in 1..=6u32 {
            let force = step >= 5;
            let frame = encoder
                .encode(
                    &desktop_like(width, height, token_at + step + 2),
                    false,
                    force,
                    &acked,
                )
                .expect("encode refresh")
                .expect("refresh produced");
            if force && refresh_frame.is_none() {
                refresh_frame = Some(frame);
            }
        }
        let refresh = refresh_frame.expect("a refresh frame was produced");
        assert!(
            !refresh.keyframe,
            "ForceLTRRefresh after an acknowledged token must be a P-sized frame, not an IDR"
        );
        assert!(refresh.recovery, "the host marks the frame as recovery");
        assert!(
            refresh.sps.is_empty() && refresh.pps.is_empty(),
            "a recovery frame carries no parameter sets"
        );
        let refresh_bytes = refresh.sample.len();
        eprintln!("ltr probe: refresh_bytes={refresh_bytes} (idr={idr_bytes})");
        assert!(
            refresh_bytes * 2 < idr_bytes,
            "recovery frame must be clearly smaller than an IDR: refresh={refresh_bytes} idr={idr_bytes}"
        );
        // The refresh itself may be tagged as a new LTR; that is fine either way.
    }

    /// Plan §4: with LTR disabled the encoder never issues a token. The
    /// `SE_DESKTOP_LTR=0` switch is read once per process, so in-test the
    /// disabled path is reached through `ltr_supported` (env or encoder). The
    /// session flag must follow it exactly, and an unsupported session must
    /// ignore `force_ltr_refresh` and never attach a token.
    #[test]
    fn ltr_disabled_session_emits_no_tokens() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let supported = ltr_supported(VideoCodec::H264);
        let mut encoder = H264Encoder::new(640, 360, 2_000, 30).expect("create encoder");
        assert_eq!(
            encoder.ltr_enabled(),
            supported,
            "EnableLTR on the session must follow ltr_supported exactly"
        );
        if supported {
            eprintln!("skipping: LTR is supported on this host (SE_DESKTOP_LTR unset); disabled path covered by ltr_supported");
            return;
        }
        let mut acked = Vec::new();
        for tick in 0..20u32 {
            let frame = encoder
                .encode(
                    &ltr_synthetic(640, 360, tick),
                    tick == 0,
                    tick == 10,
                    &acked,
                )
                .expect("encode")
                .expect("frame produced");
            assert!(frame.ltr_token.is_none(), "no token without EnableLTR");
            assert!(!frame.recovery, "no recovery flag without EnableLTR");
        }
    }

    /// Plan §4 / RV-011: on a low-latency session (no DataRateLimits) lowering
    /// AverageBitRate alone must actually shrink the output.
    #[test]
    fn low_latency_bitrate_drop_reduces_average_frame_size() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let (width, height) = (1280, 720);
        let mut encoder = H264Encoder::new(width, height, 8_000, 30).expect("create encoder");
        let measure = |encoder: &mut H264Encoder, tick_base: u32, frames: u32| -> usize {
            let mut total = 0usize;
            for step in 0..frames {
                // The low-latency rate controller may skip a frame (None):
                // that contributes zero bytes, which is what the budget means.
                let Some(frame) = encoder
                    .encode(
                        &ltr_synthetic(width, height, tick_base + step),
                        false,
                        false,
                        &[],
                    )
                    .expect("encode")
                else {
                    continue;
                };
                // Count deltas only: the first IDR would dominate the average.
                if step > 0 || !frame.keyframe {
                    total += frame.sample.len();
                }
            }
            total
        };
        // Prime with an IDR, then measure at the high rate.
        encoder
            .encode(&ltr_synthetic(width, height, 0), true, false, &[])
            .expect("idr")
            .expect("idr produced");
        let high = measure(&mut encoder, 1, 40);
        encoder.set_bitrate(1_000).expect("live bitrate update");
        // Let the rate controller settle at the new target before measuring.
        let _ = measure(&mut encoder, 200, 15);
        let low = measure(&mut encoder, 300, 40);
        eprintln!("low_latency_bitrate_drop: high_bytes={high} low_bytes={low}");
        assert!(
            low * 10 < high * 7,
            "a 8x bitrate drop must shrink the output: high={high} low={low}"
        );
    }

    /// Live frame-rate switch on a real session: VideoToolbox accepts the
    /// dynamic `ExpectedFrameRate`, the session reports the new rate, the same
    /// rate again is a no-op, 0 is rejected and leaves the rate untouched, and
    /// frames keep flowing through the synchronous path and the asynchronous
    /// path the stream uses (now on a 6 fps duration cadence).
    #[test]
    fn live_encoder_accepts_frame_rate_changes_and_keeps_encoding() {
        let _guard = lock_test_encoder();
        if !available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let (width, height) = (640u32, 360u32);
        let mut encoder = H264Encoder::new(width, height, 4_000, 30).expect("create encoder");
        assert_eq!(encoder.fps(), 30);
        let idr = encoder
            .encode(&synthetic(width, height, 0), true, false, &[])
            .expect("encode idr")
            .expect("idr produced");
        assert!(idr.keyframe);

        // 30 -> 120: accepted, reported, and the session still encodes.
        encoder.set_fps(120).expect("live frame-rate update to 120");
        assert_eq!(encoder.fps(), 120);
        for tick in 1..=3u32 {
            let frame = encoder
                .encode(&synthetic(width, height, tick), false, false, &[])
                .expect("encode at 120 fps")
                .expect("frame at 120 fps");
            assert!(!frame.sample.is_empty());
        }

        // 120 -> 6, and the same 6 again: both Ok, the rate is still 6.
        encoder.set_fps(6).expect("live frame-rate update to 6");
        assert_eq!(encoder.fps(), 6);
        encoder
            .set_fps(6)
            .expect("repeating the current rate is a no-op");
        assert_eq!(encoder.fps(), 6);

        // 0 is never a frame rate: rejected, previous rate kept.
        let error = encoder.set_fps(0).expect_err("0 fps must be rejected");
        assert!(
            matches!(&error, H264Error::Rejected(reason) if reason == "invalid_fps"),
            "unexpected error: {error:?}"
        );
        assert_eq!(encoder.fps(), 6);

        // Asynchronous path (the stream's) after the switches: every submitted
        // frame comes back in order with its metadata.
        let base = synthetic(width, height, 0);
        for tick in 0..4u64 {
            let mut image = base.clone();
            let top = tick as u32 * 8;
            for y in top..top + 16 {
                for x in 0..16 {
                    image.put_pixel(x, y, Rgba([220, 40, 40, 255]));
                }
            }
            encoder
                .submit_rgba(
                    &image,
                    tick == 0,
                    false,
                    &[],
                    tick * 1_000_000_000 / 6,
                    7_000 + tick,
                )
                .expect("submit after frame-rate changes");
        }
        encoder.flush().expect("flush");
        let drained = encoder.drain_encoded();
        assert_eq!(drained.len(), 4, "every submitted frame comes back");
        for (index, event) in drained.into_iter().enumerate() {
            let frame = event.expect("async encode after frame-rate changes");
            assert_eq!(frame.submission_id, 7_000 + index as u64, "order preserved");
            assert_eq!(frame.display_time_ns, index as u64 * 1_000_000_000 / 6);
            assert!(!frame.encoded.sample.is_empty());
            assert_eq!(
                frame.encoded.keyframe,
                index == 0,
                "only the forced frame is an IDR"
            );
        }
        assert!(
            !encoder.take_overflow(),
            "channel must not overflow in test"
        );

        // Back to the creation rate for a final synchronous frame.
        encoder
            .set_fps(30)
            .expect("live frame-rate update back to 30");
        let last = encoder
            .encode(&synthetic(width, height, 99), false, false, &[])
            .expect("encode at 30 fps")
            .expect("frame at 30 fps");
        assert!(!last.sample.is_empty());
        assert_eq!(encoder.fps(), 30);
    }
}

#[cfg(test)]
mod pure_tests {
    use super::*;

    #[test]
    fn data_rate_limit_applies_25_percent_headroom() {
        // 4000 kbps = 500_000 B/s; * 1.25 = 625_000 B/s.
        assert!((data_rate_limit_bytes(4_000) - 625_000.0).abs() < f64::EPSILON);
        assert!((data_rate_limit_bytes(1) - 156.25).abs() < f64::EPSILON);
        // Zero is treated as the minimum 1 kbps, never a zero-byte budget.
        assert!((data_rate_limit_bytes(0) - 156.25).abs() < f64::EPSILON);
    }
}

/// The submission clock is the one piece of `set_fps` every platform shares,
/// so its contract (continuous PTS, matching duration, bounded state) is
/// tested here on the exact code path `submit_buffer` uses.
#[cfg(test)]
mod encoder_clock_tests {
    use super::*;

    /// `(pts, duration)` pairs of `frames` submissions at the current rate.
    fn run(clock: &mut EncoderClock, frames: usize) -> Vec<(i64, i64)> {
        (0..frames).map(|_| clock.tick().expect("tick")).collect()
    }

    #[test]
    fn one_frame_is_a_whole_number_of_ticks_across_the_adaptive_ladder() {
        for fps in [6u32, 10, 15, 24, 25, 30, 45, 60, 90, 120] {
            assert_eq!(
                frame_duration_ticks(fps) * i64::from(fps),
                PTS_TICKS_PER_SECOND,
                "{fps} fps must divide the clock exactly"
            );
        }
        // Rates that do not divide the clock are rounded, never truncated.
        assert_eq!(frame_duration_ticks(7), 12_857);
        // `new` keeps its lenient contract: 0 is 1 fps, absurd rates are bounded.
        assert_eq!(frame_duration_ticks(0), PTS_TICKS_PER_SECOND);
        assert_eq!(frame_duration_ticks(u32::MAX), 375, "clamped to 240 fps");
    }

    #[test]
    fn pts_stays_continuous_and_monotonic_across_rate_changes() {
        let mut clock = EncoderClock::new(30);
        let mut timeline = run(&mut clock, 100);
        clock.set_fps(120);
        timeline.extend(run(&mut clock, 100));
        clock.set_fps(6);
        timeline.extend(run(&mut clock, 100));
        clock.set_fps(6); // repeating the rate inserts no gap
        timeline.extend(run(&mut clock, 50));

        // Strictly increasing PTS with no gap or overlap: every frame starts
        // exactly where the previous one ended, whatever the rate was.
        for pair in timeline.windows(2) {
            let (pts, duration) = pair[0];
            assert_eq!(pair[1].0, pts + duration, "frames must tile the timeline");
        }
        // The old `frame_index / fps` clock moved frame 100 from 3.33 s back to
        // 0.83 s on a 30 -> 120 switch; this one is past 3.33 s and has the
        // 120 fps duration from the very first frame after the switch.
        assert_eq!(
            timeline[99],
            (297_000, 3_000),
            "still 30 fps before the switch"
        );
        assert_eq!(
            timeline[100],
            (300_000, 750),
            "120 fps right after, no jump"
        );
        assert_eq!(
            timeline[200],
            (375_000, 15_000),
            "6 fps right after, no jump"
        );
        assert_eq!(clock.next_pts, 2_625_000, "advanced by every duration");
    }

    #[test]
    fn duration_follows_the_rate_and_matches_the_tick_spacing() {
        let mut clock = EncoderClock::new(60);
        assert_eq!(clock.tick().unwrap(), (0, 1_500));
        clock.set_fps(6);
        assert_eq!(clock.tick().unwrap(), (1_500, 15_000));
        clock.set_fps(120);
        assert_eq!(clock.tick().unwrap(), (16_500, 750));
        assert_eq!(clock.fps(), 120);
    }

    #[test]
    fn zero_rate_is_rejected_and_absurd_rates_are_bounded() {
        assert!(matches!(
            validate_fps(0),
            Err(H264Error::Rejected(reason)) if reason == "invalid_fps"
        ));
        assert_eq!(validate_fps(6).unwrap(), 6);
        assert_eq!(validate_fps(120).unwrap(), 120);
        assert_eq!(validate_fps(MAX_ENCODER_FPS).unwrap(), MAX_ENCODER_FPS);
        assert_eq!(validate_fps(u32::MAX).unwrap(), MAX_ENCODER_FPS);
        assert_eq!(EncoderClock::new(0).fps(), 1);
    }

    #[test]
    fn a_long_session_never_overflows_and_an_exhausted_one_is_rejected() {
        // 24 hours at 120 fps is ~10.4 million frames: the tick counter stays
        // far inside i64 and the timeline keeps its cadence throughout.
        let frames = 24 * 60 * 60 * 120u64;
        let mut clock = EncoderClock::new(120);
        let mut last = (0i64, 0i64);
        for _ in 0..frames {
            last = clock.tick().expect("tick");
        }
        assert_eq!(last.0, (frames as i64 - 1) * 750);
        assert_eq!(clock.next_pts, frames as i64 * 750);
        // Saturating would freeze the timeline; the clock refuses instead and
        // does not advance.
        let mut exhausted = EncoderClock::new(120);
        exhausted.next_pts = i64::MAX;
        assert!(matches!(
            exhausted.tick(),
            Err(H264Error::Rejected(reason)) if reason == "pts_overflow"
        ));
        assert_eq!(exhausted.next_pts, i64::MAX);
    }
}
