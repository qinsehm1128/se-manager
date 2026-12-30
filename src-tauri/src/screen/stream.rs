//! Low-frame-rate desktop capture on a dedicated, joinable thread.
//!
//! `StreamEvent::Frame` is ready to send as a WebSocket binary message. Poll
//! `StreamReceiver::try_recv` from an async host, or use `recv_timeout` only on
//! a blocking thread. A receiver must preserve order; if the *transport* drops
//! a frame, it must discard subsequent deltas and call `request_keyframe()`.
//! The internal bounded queue repairs its own drops by replacing the backlog
//! with a full keyframe, never a delta whose baseline has been discarded.

use super::codec::{
    self, Frame, FrameHeader, FrameType, H264Frame, H264FrameType, H264Header, StreamCodec, Tile,
    TILE_SIZE,
};
use super::h264::{self, H264Encoder, VideoCodec};
use super::sck;
use super::{capture_raw, supported, ScreenError};
use image::{codecs::jpeg::JpegEncoder, Rgb, RgbImage, RgbaImage};
use std::{
    collections::VecDeque,
    sync::{
        mpsc::{RecvTimeoutError, TryRecvError},
        Arc, Condvar, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// JPEG defaults stay identical to the pre-P1 transport.
pub const DEFAULT_FPS: u32 = codec::DEFAULT_FPS_JPEG;
pub const MAX_FPS: u32 = codec::MAX_FPS_JPEG;
/// Capture width default (kept at 1920 when omitted for compatibility) and
/// upper bound: 4K panels scale down in ScreenCaptureKit hardware.
const DEFAULT_CAPTURE_WIDTH: u32 = 1920;
const MAX_CAPTURE_WIDTH: u32 = 3840;
/// Upper bound between audio drains while the video capture rate is low.
const AUDIO_KEEPALIVE: Duration = Duration::from_millis(20);

fn capture_error(message: impl ToString) -> ScreenError {
    ScreenError::CaptureFailed(message.to_string())
}

/// Client-side reception report used by the closed-loop ABR controller.
///
/// Fields are per-interval counters from the client (roughly once per 500 ms).
/// `queue_ms`/`trend_ms` are the delay-based signals the new iOS sends only
/// after negotiating `delayAbr`; a report without them takes the legacy path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClientStats {
    pub acked_seq: u32,
    pub lost_frames: u32,
    pub received_frames: u32,
    pub jitter_ms: u32,
    pub rtt_ms: u32,
    /// Queuing delay estimate (one-way delay minus its recent minimum).
    pub queue_ms: Option<u32>,
    /// Delay trend: linear-regression slope over the last samples, ms per 4 frames.
    pub trend_ms: Option<i32>,
}

impl ClientStats {
    /// Loss in parts-per-thousand over this reporting interval.
    pub fn loss_permille(&self) -> u32 {
        let lost = u64::from(self.lost_frames);
        let total = lost + u64::from(self.received_frames);
        if total == 0 {
            0
        } else {
            ((lost * 1000) / total).min(1000) as u32
        }
    }

    /// Isolates implausible delay samples while keeping every real counter.
    ///
    /// Loss, RTT and jitter still reach the controller (the legacy path still
    /// reacts to them); only the delay fields are dropped, so a backlog measured
    /// across a suspension cannot masquerade as severe overload and drive a
    /// healthy 5000 kbps / 60 fps stream to the 500 kbps / 6 fps floor.
    pub fn with_plausible_delay(self) -> Self {
        let queue_implausible = self
            .queue_ms
            .is_some_and(|queue| queue > IMPLAUSIBLE_QUEUE_MS);
        let trend_implausible = self
            .trend_ms
            .is_some_and(|trend| trend.unsigned_abs() > IMPLAUSIBLE_TREND_MS);
        if queue_implausible || trend_implausible {
            Self {
                queue_ms: None,
                trend_ms: None,
                ..self
            }
        } else {
            self
        }
    }

    /// Frames the host itself dropped never reached the wire, yet the client
    /// reports their `seq` gaps as loss. Moves up to `host_dropped` of them out
    /// of the loss counter so one backpressure event is not punished twice
    /// (host step-down, then the client's loss report for the same frames);
    /// loss beyond that count is real and kept. Returns the adjusted report and
    /// how many frames it excused.
    pub fn excluding_host_drops(self, host_dropped: u32) -> (Self, u32) {
        let excused = self.lost_frames.min(host_dropped);
        let mut stats = self;
        stats.lost_frames -= excused;
        (stats, excused)
    }
}

/// One-way queuing delay (ms) above which a client sample cannot describe a
/// live desktop stream: the client's jitter buffer is bounded to a couple of
/// seconds, so a report of tens of seconds is a backlog measured across a
/// suspension (field: `queue_ms=532812` / `127993` with `loss=0` right after a
/// long pause), not congestion.
const IMPLAUSIBLE_QUEUE_MS: u32 = 10_000;
/// Delay trend (ms per 4 frames) whose magnitude is equally impossible.
const IMPLAUSIBLE_TREND_MS: u32 = 10_000;

/// Closed-loop adaptive bitrate / frame-rate controller.
///
/// Tracks the user's configured ceiling separately from the effective values
/// the encoder actually uses, so a user `reconfigure` is never silently
/// overridden by a previous step-down:
///
/// * Frame-rate-first: loss > 2%, RTT > 180 ms, or a host queue drop multiply
///   bitrate by 0.75 (floor 500 kbps). FPS is only stepped down when the
///   bitrate is near the floor (<= 550 kbps) or under sustained congestion /
///   heavy loss (> 10%) with a starved per-frame bit budget. Weak links keep
///   their frame rate and lower the bitrate; the still-screen refine restores
///   sharp text once the screen settles.
/// * clean link (no loss, RTT < 120 ms, jitter < 40 ms): add 10% (minimum
///   300 kbps) per interval up to the ceiling and recover FPS one ladder step
///   (120 <-> 90 <-> 60 <-> 45 <-> 30 <-> 15 <-> 10 <-> min_fps) once the
///   bitrate reaches 650 kbps or the target ceiling.
#[derive(Debug, Clone)]
pub struct AbrController {
    target_bitrate_kbps: u32,
    target_fps: u32,
    min_fps: u32,
    effective_bitrate_kbps: u32,
    effective_fps: u32,
    last_loss_permille: u32,
    // -- Delay-driven path (only when the client reports queue_ms/trend_ms) --
    /// Consecutive overuse reports; a step-down needs two of them.
    overuse_reports: u32,
    /// Normal reports still required before the bitrate may ramp again.
    hold_reports: u32,
    /// Consecutive normal reports (ramp needs three).
    normal_reports: u32,
    /// Latest delay figures, surfaced for the periodic ABR log line.
    last_queue_ms: Option<u32>,
    last_trend_ms: Option<i32>,
    /// True after the last report took the delay path.
    delay_mode: bool,
    /// Last timestamp a host queue drop stepped the bitrate down, used to
    /// coalesce burst drops inside a single tick or cooldown window.
    last_drop_backoff: Option<Instant>,
    /// Consecutive congested reports; FPS yields only from the second one.
    congested_reports: u32,
    /// Times the link congested again after a ramp; slows the next ramp.
    relapses: usize,
    /// Whether the bitrate has ramped since the last back-off.
    ramped_since_backoff: bool,
    /// Reports since the last back-off, used to forget old relapses.
    calm_reports: u32,
}

/// Overuse: trend above this many ms (per 4 frames) is congestion.
const DELAY_TREND_OVERUSE_MS: i32 = 12;
/// Overuse: queued delay above this many ms is congestion.
const DELAY_QUEUE_OVERUSE_MS: u32 = 180;
/// Severe overload: act on a single report.
const DELAY_QUEUE_SEVERE_MS: u32 = 500;
/// Normal: trend at or below this and queue below this.
const DELAY_TREND_NORMAL_MS: i32 = 6;
const DELAY_QUEUE_NORMAL_MS: u32 = 80;
/// Excellent link queue threshold for accelerated low-bitrate recovery.
const DELAY_QUEUE_EXCELLENT_MS: u32 = 40;
/// Reports to hold after a back-off before the ramp may start, by relapse
/// count: a first back-off recovers fast, a link that congests after every
/// ramp waits 3 s and probes in quarter steps.
const DELAY_HOLD_REPORTS: [u32; 3] = [1, 3, 6];
/// Reports without a back-off (~30 s) after which relapses are forgotten.
const DELAY_CALM_REPORTS: u32 = 60;
/// Consecutive normal reports before each ramp step.
const DELAY_RAMP_NORMAL_REPORTS: u32 = 2;
/// Bitrate ceiling below which an excellent link uses accelerated recovery.
const FAST_RECOVERY_CEILING_KBPS: u32 = 2_000;
/// Frame-rate-first weak-network threshold: FPS is only stepped down once the
/// effective bitrate is near the floor. Weak links keep 60 fps and lower the
/// bitrate instead (the still-screen refine restores sharp text once idle).
///
/// 550 kbps: a relay link measured at 554–981 kbps must not be pushed to
/// 15 fps when HEVC desktop content still fits that budget at 60 fps.
const FPS_DROP_BITRATE_KBPS: u32 = 550;
/// Per-frame bit budget (kbps per frame) below which sustained congestion or
/// heavy loss (> 10%) may lower FPS.
/// 10 kbps/frame: 600 kbps at 60 fps still carries a HEVC desktop stream.
const FPS_MIN_KBPS_PER_FRAME: u32 = 10;
/// Minimum bitrate required before stepping FPS back up on recovery; also
/// bypassed automatically once the effective bitrate reaches the target cap.
///
/// 650 kbps: a clean 700–980 kbps relay link climbs 15 -> 30 -> 45 -> 60 fps
/// instead of sitting at 15 fps below the former 1000 kbps gate.
const FPS_RECOVERY_MIN_BITRATE_KBPS: u32 = 650;
/// Cooldown window for coalescing burst host queue drops into one ABR step-down.
const QUEUE_DROP_COOLDOWN: Duration = Duration::from_millis(500);
/// Window in which host-side queue drops are counted toward "sustained".
const QUEUE_DROP_WINDOW: Duration = Duration::from_secs(10);
/// Host-queue drops inside `QUEUE_DROP_WINDOW` below this count are sparse: a
/// large IDR, a retransmitted repair frame or a momentary transport stall on
/// a link whose delay reports are clean (field: 1-2 frames per 10 s at queue
/// 2-6 ms, loss 0) must not ratchet the bitrate down 25% and reset the ramp
/// per event. At or above it the drops are real overload and the ABR still
/// steps down exactly as before.
const SUSTAINED_QUEUE_DROPS: usize = 8;
/// Longest a host-dropped frame may be excused from a client loss report.
const HOST_DROP_LOSS_GRACE: Duration = Duration::from_secs(3);

/// Decides which host-side queue drops reach the ABR controller.
///
/// Only the capture path uses it: `AbrController::on_queue_drops_at` keeps its
/// contract (any admitted drop is a step-down), while the live stream forgives
/// sparse backpressure on a healthy link so clean feedback can recover the
/// bitrate and frame rate instead of being cut again every few seconds.
#[derive(Debug, Default)]
struct QueueDropGate {
    recent: VecDeque<Instant>,
}

impl QueueDropGate {
    /// Records `drops` host-side frames dropped at `now` and returns how many
    /// the ABR should be told about: zero while the drops stay sparse, the whole
    /// window once they are sustained. The window then starts over, so every
    /// step-down needs fresh sustained evidence.
    fn admit(&mut self, drops: u32, now: Instant) -> u32 {
        for _ in 0..drops.min(SUSTAINED_QUEUE_DROPS as u32) {
            self.recent.push_back(now);
        }
        while self
            .recent
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) > QUEUE_DROP_WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() < SUSTAINED_QUEUE_DROPS {
            return 0;
        }
        let sustained = self.recent.len() as u32;
        self.recent.clear();
        sustained
    }
}

/// Host-dropped frames waiting for the client's `seq`-gap report.
///
/// A frame the host itself dropped is not network loss; the client still
/// counts its gap, so the next report is adjusted by at most this many frames.
/// Real loss beyond the ledger is kept, and a ledger older than
/// `HOST_DROP_LOSS_GRACE` without a matching report is dropped so it can never
/// mask later real loss.
#[derive(Debug, Default)]
struct HostDropLedger {
    pending: VecDeque<(Instant, u32)>,
}

impl HostDropLedger {
    fn expire(&mut self, now: Instant) {
        while self
            .pending
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) > HOST_DROP_LOSS_GRACE)
        {
            self.pending.pop_front();
        }
    }

    fn record(&mut self, drops: u32, now: Instant) {
        if drops == 0 {
            return;
        }
        self.expire(now);
        self.pending.push_back((now, drops));
    }

    /// Adjusts one client report: up to `pending` host-dropped frames are moved
    /// out of its loss counter.
    fn excuse(&mut self, mut stats: ClientStats, now: Instant) -> ClientStats {
        self.expire(now);
        while stats.lost_frames > 0 {
            let Some((_, count)) = self.pending.front_mut() else {
                break;
            };
            let (adjusted, excused) = stats.excluding_host_drops(*count);
            stats = adjusted;
            *count -= excused;
            if *count == 0 {
                self.pending.pop_front();
            }
        }
        stats
    }
}

impl AbrController {
    pub fn new(target_bitrate_kbps: u32, target_fps: u32, min_fps: u32) -> Self {
        Self::new_with_initial_bitrate(
            target_bitrate_kbps,
            target_bitrate_kbps,
            target_fps,
            min_fps,
        )
    }

    /// Creates an ABR controller whose ceiling is `target_bitrate_kbps` while
    /// starting the encoder at `initial_bitrate_kbps` (clamped into
    /// `MIN_BITRATE_KBPS..=target_bitrate_kbps`), so relayed paths can probe up
    /// from a conservative start without losing the user's configured ceiling.
    pub fn new_with_initial_bitrate(
        target_bitrate_kbps: u32,
        initial_bitrate_kbps: u32,
        target_fps: u32,
        min_fps: u32,
    ) -> Self {
        let target_bitrate_kbps =
            target_bitrate_kbps.clamp(codec::MIN_BITRATE_KBPS, codec::MAX_BITRATE_KBPS);
        let effective_bitrate_kbps =
            initial_bitrate_kbps.clamp(codec::MIN_BITRATE_KBPS, target_bitrate_kbps);
        let min_fps = min_fps.max(1).min(target_fps.max(1));
        Self {
            target_bitrate_kbps,
            target_fps: target_fps.max(1),
            min_fps,
            effective_bitrate_kbps,
            effective_fps: target_fps.max(1),
            last_loss_permille: 0,
            overuse_reports: 0,
            hold_reports: 0,
            normal_reports: 0,
            last_queue_ms: None,
            last_trend_ms: None,
            delay_mode: false,
            last_drop_backoff: None,
            congested_reports: 0,
            relapses: 0,
            ramped_since_backoff: false,
            calm_reports: 0,
        }
    }

    /// Caps the current effective bitrate without changing `target_bitrate_kbps`,
    /// allowing ABR to climb back toward the ceiling once the link proves clean.
    pub fn cap_initial_bitrate(&mut self, max_bitrate_kbps: u32) {
        let cap = max_bitrate_kbps.clamp(codec::MIN_BITRATE_KBPS, self.target_bitrate_kbps);
        self.effective_bitrate_kbps = self.effective_bitrate_kbps.min(cap);
    }

    pub fn effective_bitrate_kbps(&self) -> u32 {
        self.effective_bitrate_kbps
    }

    pub fn effective_fps(&self) -> u32 {
        self.effective_fps
    }

    pub fn target_bitrate_kbps(&self) -> u32 {
        self.target_bitrate_kbps
    }

    pub fn target_fps(&self) -> u32 {
        self.target_fps
    }

    pub fn last_loss_permille(&self) -> u32 {
        self.last_loss_permille
    }

    /// `("delay"|"legacy", queue_ms, trend_ms)` of the last report, for the
    /// periodic ABR log line.
    pub fn last_report(&self) -> (&'static str, Option<u32>, Option<i32>) {
        let mode = if self.delay_mode { "delay" } else { "legacy" };
        (mode, self.last_queue_ms, self.last_trend_ms)
    }

    /// A user `reconfigure` changed the ceiling. Effective values are pulled
    /// back under the new ceiling but never reset upward for free.
    pub fn set_targets(&mut self, target_bitrate_kbps: u32, target_fps: u32) {
        let bitrate = target_bitrate_kbps.clamp(codec::MIN_BITRATE_KBPS, codec::MAX_BITRATE_KBPS);
        let fps = target_fps.max(1);
        if bitrate == self.target_bitrate_kbps && fps == self.target_fps {
            return;
        }
        // A raised ceiling lets the ramp recover; a lowered one caps now.
        self.target_bitrate_kbps = bitrate;
        self.target_fps = fps;
        self.min_fps = self.min_fps.min(fps);
        self.effective_bitrate_kbps = self.effective_bitrate_kbps.min(bitrate);
        self.effective_fps = self.effective_fps.min(fps);
        // A new ceiling is an explicit operator action: the hold-after-backoff
        // and the ramp confirmation restart from it.
        self.overuse_reports = 0;
        self.hold_reports = 0;
        self.normal_reports = 0;
        self.last_drop_backoff = None;
        self.congested_reports = 0;
        self.relapses = 0;
        self.ramped_since_backoff = false;
        self.calm_reports = 0;
    }

    fn near_bitrate_floor(&self) -> bool {
        self.effective_bitrate_kbps <= codec::MIN_BITRATE_KBPS.saturating_mul(2)
    }

    /// True when the current per-frame bit budget is starved (e.g. 500 kbps
    /// spread across 60 frames).
    fn per_frame_budget_starved(&self) -> bool {
        self.effective_bitrate_kbps / self.effective_fps.max(1) < FPS_MIN_KBPS_PER_FRAME
    }

    /// Frame-rate-first: dropping FPS costs smoothness, so FPS only steps down
    /// near the bitrate floor or under sustained congestion / heavy loss
    /// (> 10%) with a genuinely starved per-frame bit budget.
    fn should_step_fps_down(&self, loss_permille: u32, sustained_congestion: bool) -> bool {
        if self.effective_bitrate_kbps <= FPS_DROP_BITRATE_KBPS {
            return true;
        }
        sustained_congestion && loss_permille > 100 && self.per_frame_budget_starved()
    }

    /// Recovery gate: raise FPS once bitrate is healthy again or at the target.
    fn recovered_enough_for_fps_up(&self) -> bool {
        self.effective_bitrate_kbps >= FPS_RECOVERY_MIN_BITRATE_KBPS
            || self.effective_bitrate_kbps >= self.target_bitrate_kbps
    }

    fn step_bitrate_down(&mut self) {
        self.effective_bitrate_kbps = ((self.effective_bitrate_kbps as u64 * 3) / 4)
            .max(u64::from(codec::MIN_BITRATE_KBPS)) as u32;
    }

    fn step_bitrate_up(&mut self) {
        let increment = (self.effective_bitrate_kbps / 10).max(300);
        self.effective_bitrate_kbps = self
            .effective_bitrate_kbps
            .saturating_add(increment)
            .min(self.target_bitrate_kbps);
    }

    fn step_fps_down(&mut self) {
        let next = if self.effective_fps > 120 {
            120
        } else if self.effective_fps > 90 {
            90
        } else if self.effective_fps > 60 {
            60
        } else if self.effective_fps > 45 {
            45
        } else if self.effective_fps > 30 {
            30
        } else if self.effective_fps > 15 {
            15
        } else if self.effective_fps > 10 {
            10
        } else {
            self.min_fps
        };
        self.effective_fps = next.max(self.min_fps).min(self.effective_fps);
    }

    fn step_fps_up(&mut self) {
        let next = if self.effective_fps < 10 {
            10
        } else if self.effective_fps < 15 {
            15
        } else if self.effective_fps < 30 {
            30
        } else if self.effective_fps < 45 {
            45
        } else if self.effective_fps < 60 {
            60
        } else if self.effective_fps < 90 {
            90
        } else if self.effective_fps < 120 {
            120
        } else {
            self.target_fps
        };
        self.effective_fps = next.min(self.target_fps).max(self.effective_fps);
    }

    /// Applies one client reception report. Implausible delay samples (a
    /// backlog measured across a suspension) are isolated first; every real
    /// counter in the report still drives the controller.
    pub fn on_stats(&mut self, stats: ClientStats) {
        let stats = stats.with_plausible_delay();
        let loss = stats.loss_permille();
        self.last_loss_permille = loss;
        if stats.queue_ms.is_some() || stats.trend_ms.is_some() {
            self.on_delay_stats(stats, loss);
            return;
        }
        self.delay_mode = false;
        let congested = loss > 20 || stats.rtt_ms > 180;
        if congested {
            self.step_bitrate_down();
            if self.should_step_fps_down(loss, true) {
                self.step_fps_down();
            }
            return;
        }
        let clean = loss == 0 && stats.rtt_ms < 120 && stats.jitter_ms < 40;
        if clean {
            self.step_bitrate_up();
            if self.effective_fps < self.target_fps && self.recovered_enough_for_fps_up() {
                self.step_fps_up();
            }
        }
        // Mild loss / moderate RTT: hold, do not oscillate.
    }

    /// Delay-driven control (GCC-style trend + AIMD), used only when the
    /// client reports `queueMs`/`trendMs`. The trend is the primary signal; the
    /// queue estimate corroborates it because its baseline drifts up during a
    /// long queue. After any back-off the bitrate holds for `DELAY_HOLD_REPORTS`
    /// and ramps only after `DELAY_RAMP_NORMAL_REPORTS` consecutive normal
    /// reports, which prevents a slow sawtooth against that drifting baseline.
    fn on_delay_stats(&mut self, stats: ClientStats, loss: u32) {
        self.delay_mode = true;
        let queue_ms = stats.queue_ms;
        let trend_ms = stats.trend_ms;
        // The last cut is already working while the queue shrinks; cutting on
        // every report until it is empty would drive the bitrate to the floor.
        let draining = queue_ms
            .zip(self.last_queue_ms)
            .is_some_and(|(queue, last)| u64::from(queue) * 10 <= u64::from(last) * 9)
            && trend_ms.is_none_or(|trend| trend <= DELAY_TREND_NORMAL_MS);
        self.last_queue_ms = queue_ms;
        self.last_trend_ms = trend_ms;
        let severe = queue_ms.is_some_and(|queue| queue > DELAY_QUEUE_SEVERE_MS);
        let overuse = trend_ms.is_some_and(|trend| trend > DELAY_TREND_OVERUSE_MS)
            || queue_ms.is_some_and(|queue| queue > DELAY_QUEUE_OVERUSE_MS);
        // Fallback: heavy loss always costs bitrate, delay signals or not.
        let loss_backstop = loss > 100;

        self.calm_reports = self.calm_reports.saturating_add(1);
        if self.calm_reports >= DELAY_CALM_REPORTS {
            self.relapses = 0;
        }
        self.congested_reports = if severe || overuse || loss_backstop {
            self.congested_reports.saturating_add(1)
        } else {
            0
        };
        let fps_may_yield = self.congested_reports >= 2;

        if severe && draining && !loss_backstop {
            self.normal_reports = 0;
            return;
        }
        if severe {
            self.effective_bitrate_kbps = ((self.effective_bitrate_kbps as u64 * 78) / 100)
                .max(u64::from(codec::MIN_BITRATE_KBPS))
                as u32;
            // Frame-rate-first: a single overload spike lowers bitrate only;
            // FPS steps only near the floor or under heavy loss.
            if fps_may_yield && self.should_step_fps_down(loss, loss > 100) {
                self.step_fps_down();
            }
            self.reset_after_backoff();
            return;
        }
        if overuse || loss_backstop {
            self.overuse_reports = self.overuse_reports.saturating_add(1);
            self.normal_reports = 0;
            if (self.overuse_reports >= 2 && !draining) || loss_backstop {
                self.effective_bitrate_kbps = ((self.effective_bitrate_kbps as u64 * 85) / 100)
                    .max(u64::from(codec::MIN_BITRATE_KBPS))
                    as u32;
                // Frame-rate-first: keep the frame rate while the bitrate and
                // per-frame budget can still carry a smooth stream; FPS only
                // yields near the floor or under sustained congestion + loss.
                if fps_may_yield && self.should_step_fps_down(loss, self.overuse_reports >= 2) {
                    self.step_fps_down();
                }
                self.reset_after_backoff();
            }
            return;
        }
        self.overuse_reports = 0;

        let normal = trend_ms.is_none_or(|trend| trend <= DELAY_TREND_NORMAL_MS)
            && queue_ms.is_some_and(|queue| queue < DELAY_QUEUE_NORMAL_MS)
            && loss < 20;
        if !normal {
            // Mild delay: hold, do not oscillate.
            self.normal_reports = 0;
            return;
        }
        if self.hold_reports > 0 {
            self.hold_reports = self.hold_reports.saturating_sub(1);
            return;
        }
        self.normal_reports = self.normal_reports.saturating_add(1);
        if self.normal_reports < DELAY_RAMP_NORMAL_REPORTS {
            return;
        }
        // Hybrid multiplicative + additive recovery:
        // - Excellent link (< 40 ms queue, 0 loss) while repairing from low
        //   bitrate (< 2 Mbps): +max(18%, 300 kbps) per report (~3-4 s from
        //   500 kbps back to 2500+ kbps).
        // - Normal relay link (< 80 ms queue, < 2% loss): +max(12%, 200 kbps)
        //   per report so a 500 kbps trough climbs past 2000 kbps within 5 s.
        let excellent = queue_ms.is_some_and(|queue| queue < DELAY_QUEUE_EXCELLENT_MS) && loss == 0;
        let current = self.effective_bitrate_kbps;
        let increment = if excellent && current < FAST_RECOVERY_CEILING_KBPS {
            ((u64::from(current) * 18) / 100).max(300) as u32
        } else {
            ((u64::from(current) * 12) / 100).max(200) as u32
        } >> self.relapse_step();
        self.ramped_since_backoff = true;
        self.effective_bitrate_kbps = current
            .saturating_add(increment)
            .min(self.target_bitrate_kbps);
        // Only recover FPS once bitrate is healthy again or has reached the
        // user's configured target ceiling.
        if self.effective_fps < self.target_fps && self.recovered_enough_for_fps_up() {
            self.step_fps_up();
        }
    }

    fn relapse_step(&self) -> usize {
        self.relapses.min(DELAY_HOLD_REPORTS.len() - 1)
    }

    /// After a back-off: hold for the configured number of reports and require
    /// a fresh run of normal reports before ramping. A back-off that follows a
    /// ramp is a relapse and makes the next recovery more cautious.
    fn reset_after_backoff(&mut self) {
        if self.ramped_since_backoff && self.calm_reports < DELAY_CALM_REPORTS {
            self.relapses = self.relapses.saturating_add(1);
        }
        self.ramped_since_backoff = false;
        self.calm_reports = 0;
        self.overuse_reports = 0;
        self.normal_reports = 0;
        self.hold_reports = DELAY_HOLD_REPORTS[self.relapse_step()];
    }

    /// The host could not push a frame (transport or internal queue full).
    ///
    /// Burst drops within `QUEUE_DROP_COOLDOWN` coalesce into at most one
    /// bitrate step-down so a momentary stall cannot repeatedly slash bitrate.
    pub fn on_queue_drop(&mut self) {
        self.on_queue_drops_at(1, Instant::now());
    }

    /// Applies `drops` host queue drops observed at `now`, coalescing any burst
    /// within a tick or `QUEUE_DROP_COOLDOWN` into at most one step-down.
    pub fn on_queue_drops_at(&mut self, drops: u32, now: Instant) -> bool {
        if drops == 0 {
            return false;
        }
        if self
            .last_drop_backoff
            .is_some_and(|at| now.saturating_duration_since(at) < QUEUE_DROP_COOLDOWN)
        {
            return false;
        }
        self.step_bitrate_down();
        if self.effective_bitrate_kbps <= FPS_DROP_BITRATE_KBPS {
            self.step_fps_down();
        }
        // A host-side queue drop is a backoff too: the delay path must not
        // ramp straight back up on the next report.
        self.reset_after_backoff();
        self.last_drop_backoff = Some(now);
        true
    }
}

/// Puts an unanswered keyframe / LTR refresh request back for the next tick
/// of the same stream generation. A keyframe still wins over a refresh.
fn rearm_repair(shared: &Shared, stamp: (u64, u64), force_keyframe: bool, force_ltr_refresh: bool) {
    let mut state = shared.lock();
    if !state.admits(stamp) {
        return;
    }
    state.force_keyframe |= force_keyframe;
    state.force_ltr_refresh =
        !state.force_keyframe && (state.force_ltr_refresh || force_ltr_refresh);
}

/// Exact raw-pixel differ. JPEG is lossy, but baselines are compared in raw
/// pixels so compression artifacts do not cause continuous idle updates.
pub struct FrameDiffer {
    previous: Option<RgbaImage>,
    display: Option<String>,
    quality: u8,
}

impl Default for FrameDiffer {
    fn default() -> Self {
        Self::new(75)
    }
}

impl FrameDiffer {
    pub fn new(quality: u8) -> Self {
        Self {
            previous: None,
            display: None,
            quality: quality.clamp(1, 100),
        }
    }

    pub fn reset(&mut self) {
        self.previous = None;
        self.display = None;
    }

    /// Applies a hot-reconfigured JPEG quality without discarding the current
    /// baseline, so the next tick still emits only changed tiles.
    pub fn set_quality(&mut self, quality: u8) {
        self.quality = quality.clamp(1, 100);
    }

    /// First image, display/size changes, explicit requests and all-tile
    /// changes produce one full JPEG. Identical images produce `None`.
    /// Callers dropping an output must force a keyframe before sending deltas.
    pub fn diff(
        &mut self,
        display: &str,
        seq: u64,
        image: &RgbaImage,
        force_keyframe: bool,
    ) -> Result<Option<Frame>, ScreenError> {
        let (w, h) = image.dimensions();
        if w == 0
            || h == 0
            || w > codec::MAX_DIMENSION
            || h > codec::MAX_DIMENSION
            || u64::from(w) * u64::from(h) > codec::MAX_PIXELS
            || display.trim().is_empty()
            || display.len() > 256
        {
            return Err(capture_error("invalid capture dimensions or display id"));
        }
        let key = force_keyframe
            || self.display.as_deref() != Some(display)
            || self
                .previous
                .as_ref()
                .is_none_or(|old| old.dimensions() != (w, h));
        let mut changed = Vec::new();
        if !key {
            let old = self.previous.as_ref().unwrap();
            for y in (0..h).step_by(TILE_SIZE as usize) {
                for x in (0..w).step_by(TILE_SIZE as usize) {
                    let tw = TILE_SIZE.min(w - x);
                    let th = TILE_SIZE.min(h - y);
                    if !tile_equal(old, image, x, y, tw, th) {
                        changed.push((x, y, tw, th));
                    }
                }
            }
            if changed.is_empty() {
                return Ok(None);
            }
        }
        let total_tiles = w.div_ceil(TILE_SIZE) as usize * h.div_ceil(TILE_SIZE) as usize;
        let key = key || changed.len() == total_tiles || changed.len() > codec::MAX_TILES;
        if key {
            changed = vec![(0, 0, w, h)];
        }
        let mut jpeg = Vec::new();
        let mut tiles = Vec::with_capacity(changed.len());
        for (x, y, w, h) in changed {
            let start = jpeg.len();
            let rgb = RgbImage::from_fn(w, h, |dx, dy| {
                let pixel = image.get_pixel(x + dx, y + dy);
                Rgb([pixel[0], pixel[1], pixel[2]])
            });
            JpegEncoder::new_with_quality(&mut jpeg, self.quality)
                .encode_image(&rgb)
                .map_err(capture_error)?;
            tiles.push(Tile {
                x,
                y,
                w,
                h,
                len: (jpeg.len() - start) as u32,
            });
            if jpeg.len() > codec::MAX_PACKET_BYTES {
                return Err(capture_error("encoded capture exceeds packet limit"));
            }
        }
        self.previous = Some(image.clone());
        self.display = Some(display.to_owned());
        Ok(Some(Frame {
            header: FrameHeader {
                r#type: if key {
                    FrameType::Key
                } else {
                    FrameType::Tiles
                },
                display: display.to_owned(),
                seq,
                w,
                h,
                tiles,
            },
            jpeg,
        }))
    }
}

fn tile_equal(a: &RgbaImage, b: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> bool {
    let stride = a.width() as usize * 4;
    let width = w as usize * 4;
    (y..y + h).all(|row| {
        let start = row as usize * stride + x as usize * 4;
        a.as_raw()[start..start + width] == b.as_raw()[start..start + width]
    })
}

#[derive(Debug, Clone)]
pub struct StreamConfig {
    pub display: String,
    /// Clamped per negotiated codec: 1..=5 for JPEG, 1..=120 for H.264/HEVC.
    /// A value of zero selects the codec default (3fps / 30fps).
    pub fps: u32,
    /// Capture width, clamped to 1..=3840; zero selects 1920.
    pub max_width: u32,
    pub quality: u8,
    /// Clamped to 1..=4. No unbounded frame backlog is allowed.
    pub queue_capacity: usize,
    /// Requested transport codec; falls back to JPEG when H.264 is unavailable.
    pub codec: StreamCodec,
    /// H.264 average bitrate in kbps, clamped to 500..=50000.
    pub bitrate_kbps: u32,
    /// Optional conservative starting bitrate cap (kbps) applied to ABR while
    /// keeping `bitrate_kbps` as the ramp-up ceiling (used on relayed paths).
    pub initial_bitrate_kbps: Option<u32>,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            display: String::new(),
            fps: DEFAULT_FPS,
            max_width: 1920,
            quality: 75,
            queue_capacity: 2,
            codec: StreamCodec::Jpeg,
            bitrate_kbps: codec::DEFAULT_BITRATE_KBPS,
            initial_bitrate_kbps: None,
        }
    }
}

/// Clamped settings actually in effect for a live session. `reconfigure`
/// returns this so the transport can echo an authoritative `meta` message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamSettings {
    pub fps: u32,
    pub max_width: u32,
    pub quality: u8,
    pub bitrate_kbps: u32,
}

#[derive(Debug)]
pub enum StreamEvent {
    Frame(Vec<u8>),
    /// Terminal error; the receiver disconnects after this event is consumed.
    Error(ScreenError),
}

struct State {
    queue: VecDeque<StreamEvent>,
    display: String,
    generation: u64,
    /// Incremented ONLY on `switch_display`, never on `request_keyframe`:
    /// retiring the VideoToolbox encoder must happen on display switches and
    /// visibility transitions, not on every keyframe request.
    display_epoch: u64,
    force_keyframe: bool,
    paused: bool,
    visibility_epoch: u64,
    stopped: bool,
    closed: bool,
    receiver_alive: bool,
    /// Keyframe requests folded into an already pending/sent IDR.
    coalesced_keyframes: u64,
    /// Last accepted (non-coalesced) keyframe request.
    last_keyframe_request: Option<Instant>,
    /// Last IDR actually published; requests inside the coalesce window wait
    /// for that IDR instead of bumping the generation again.
    last_keyframe_sent: Option<Instant>,
    /// Live, already-clamped settings. `reconfigure` mutates these in place so
    /// the socket and its input controller are never torn down.
    fps: u32,
    max_width: u32,
    quality: u8,
    bitrate_kbps: u32,
    /// Pending cap applied to ABR's effective bitrate on the next capture tick
    /// without altering the configured `bitrate_kbps` ceiling.
    pending_bitrate_cap: Option<u32>,
    /// Latest client reception report, consumed by the capture thread's ABR
    /// controller. Only the newest report matters; older ones are stale.
    pending_stats: Option<ClientStats>,
    /// Host-side queue drops since the last ABR tick.
    queue_drops: u32,
    /// Latest client-reported loss in permille, surfaced to the transport so
    /// FEC can be toggled without a second stats path.
    loss_permille: u32,
    /// Pending LTR refresh request; consumed by the next capture tick.
    force_ltr_refresh: bool,
    /// LTR tokens issued by this session's encoder (bounded, newest last).
    ltr_issued: VecDeque<u64>,
    /// Tokens the client has acknowledged. Only tokens in `ltr_issued` are
    /// accepted; cleared on IDR publish, encoder recreate, encode failure and
    /// display switch (an IDR invalidates every earlier reference).
    ltr_acked: Vec<u64>,
    /// True once the client declared `ltr` in `start.features`.
    client_ltr: bool,
    /// True once the client declared `delayAbr` in `start.features`.
    client_delay_abr: bool,
    /// Mirrored from the live encoder session so the transport can report it
    /// without reaching into the capture thread.
    encoder_ltr_enabled: bool,
    audio_grant: Option<crate::remote::desktop::MediaConsent>,
    audio_status: AudioStatus,
    /// Audio epoch/sequence stamps for the 0x16 datagrams; bumped on every
    /// (re)start so the client flushes its jitter buffer.
    audio_epoch: u32,
    audio_seq: u32,
    /// Encoded packets waiting for the transport (bounded, newest last).
    audio_queue: VecDeque<super::audio::AudioPacket>,
    audio_dropped: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioStatus {
    Off,
    Pending,
    Active,
    Unavailable,
}

impl State {
    fn restart_audio(&mut self) {
        static NEXT_EPOCH: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        self.audio_epoch = NEXT_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.audio_seq = 0;
        self.audio_queue.clear();
        self.audio_status = if self.audio_grant.is_some() && !self.paused {
            AudioStatus::Pending
        } else {
            AudioStatus::Off
        };
    }

    fn admits(&self, stamp: (u64, u64)) -> bool {
        !self.stopped
            && !self.paused
            && self.receiver_alive
            && (self.generation, self.visibility_epoch) == stamp
    }
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    /// Async wakeup notified whenever a video frame, audio packet, error, or
    /// stream closure lands so async transports drain immediately instead of
    /// polling on a 15 ms timer.
    ready: Arc<tokio::sync::Notify>,
    capacity: usize,
    /// Minimum spacing between accepted keyframe requests: one frame interval,
    /// never less than 250 ms.
    keyframe_coalesce_window: Duration,
}

/// Most recent acknowledged LTR tokens kept (the encoder rotates LTRs).
const MAX_LTR_TOKENS: usize = 8;

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Declares which negotiated features the client supports. Called once at
    /// `start` with the host/client intersection.
    fn set_client_features(&self, ltr: bool, delay_abr: bool) {
        let mut state = self.lock();
        state.client_ltr = ltr;
        state.client_delay_abr = delay_abr;
    }

    /// Records a token the encoder attached to a published frame.
    fn note_ltr_issued(&self, token: u64) {
        let mut state = self.lock();
        if state.ltr_issued.back() == Some(&token) {
            return;
        }
        state.ltr_issued.push_back(token);
        while state.ltr_issued.len() > MAX_LTR_TOKENS {
            let dropped = state.ltr_issued.pop_front();
            if let Some(dropped) = dropped {
                state.ltr_acked.retain(|acked| *acked != dropped);
            }
        }
    }

    /// Applies client acknowledgements: only tokens this session issued are
    /// accepted. Returns the number of newly acknowledged tokens.
    fn acknowledge_ltr(&self, tokens: &[u64]) -> usize {
        let mut state = self.lock();
        let before = state.ltr_acked.len();
        for token in tokens {
            if state.ltr_issued.contains(token) && !state.ltr_acked.contains(token) {
                state.ltr_acked.push(*token);
            }
        }
        // Bound the set by the issued list (which is itself bounded).
        let inner = &mut *state;
        let issued = &inner.ltr_issued;
        inner.ltr_acked.retain(|token| issued.contains(token));
        let added = state.ltr_acked.len().saturating_sub(before);
        if added > 0 {
            log::info!(
                "operation=desktop_ltr_ack added={added} acked={}",
                state.ltr_acked.len()
            );
        }
        added
    }

    /// Clears all LTR bookkeeping: an IDR, encoder recreate, encode failure or
    /// display switch makes every earlier reference unusable.
    fn clear_ltr(&self, reason: &str) {
        let mut state = self.lock();
        let cleared = state.ltr_acked.len();
        state.ltr_issued.clear();
        state.ltr_acked.clear();
        if cleared > 0 {
            log::info!("operation=desktop_ltr_cleared reason={reason} tokens={cleared}");
        }
    }

    /// Cumulative acknowledged set to attach to the next encoded frame.
    fn acked_ltr_tokens(&self) -> Vec<u64> {
        self.lock().ltr_acked.clone()
    }

    /// True when the client declared `ltr` and at least one issued token has
    /// been acknowledged, i.e. a refresh can actually be encoded as a P frame.
    fn ltr_refresh_available(&self) -> bool {
        let state = self.lock();
        state.client_ltr && !state.ltr_acked.is_empty()
    }

    /// Whether `stats` may carry the delay fields (client declared `delayAbr`).
    fn client_delay_abr(&self) -> bool {
        self.lock().client_delay_abr
    }

    /// Records a client reception report for the next ABR tick.
    fn report_stats(&self, stats: ClientStats) -> u32 {
        let loss = stats.loss_permille();
        let mut state = self.lock();
        state.pending_stats = Some(stats);
        state.loss_permille = loss;
        loss
    }

    /// Records a host queue drop (transport backpressure) for ABR and loss.
    fn note_queue_drop(&self) {
        let mut state = self.lock();
        state.queue_drops = state.queue_drops.saturating_add(1);
        // A dropped frame the client never sees is real loss even before its
        // next report arrives.
        state.loss_permille = state.loss_permille.max(20);
    }

    /// Drains ABR inputs for one capture tick.
    fn take_abr_inputs(&self) -> (Option<ClientStats>, u32) {
        let mut state = self.lock();
        (
            state.pending_stats.take(),
            std::mem::take(&mut state.queue_drops),
        )
    }

    fn fail(&self, error: ScreenError) {
        let mut state = self.lock();
        if !state.stopped && state.receiver_alive {
            state.queue.clear();
            state.queue.push_back(StreamEvent::Error(error));
        }
        state.closed = true;
        self.changed.notify_all();
        self.ready.notify_one();
    }

    /// Drains encoded audio for one transport tick.
    fn take_audio(&self) -> Vec<super::audio::AudioPacket> {
        let mut state = self.lock();
        if state
            .audio_grant
            .as_ref()
            .is_some_and(|grant| grant.is_current())
        {
            state.audio_queue.drain(..).collect()
        } else {
            state.audio_queue.clear();
            Vec::new()
        }
    }

    /// Stamps one raw packet from the capture with the stream's epoch/seq and
    /// queues it for the transport. Oldest packets are dropped on overflow;
    /// the client conceals the gap through `seq` with PLC.
    fn stamp_audio(&self, epoch: u32, sample_time: u64, discontinuity: bool, opus: Vec<u8>) {
        if opus.is_empty() || opus.len() > se_transport::MAX_DESKTOP_OPUS_BYTES {
            return;
        }
        let mut state = self.lock();
        if state.stopped
            || state.closed
            || state.paused
            || !state.receiver_alive
            || state.audio_epoch != epoch
            || state.audio_status != AudioStatus::Active
            || !state
                .audio_grant
                .as_ref()
                .is_some_and(|grant| grant.is_current())
        {
            return;
        }
        let seq = state.audio_seq;
        state.audio_seq = state.audio_seq.wrapping_add(1);
        let packet = super::audio::AudioPacket {
            epoch: state.audio_epoch,
            seq,
            sample_time,
            // seq 0 of an epoch always flags: the stream just (re)started.
            discontinuity: discontinuity || seq == 0,
            opus,
        };
        while state.audio_queue.len() >= super::audio::MAX_QUEUED_PACKETS {
            state.audio_queue.pop_front();
            state.audio_dropped = state.audio_dropped.saturating_add(1);
        }
        state.audio_queue.push_back(packet);
        self.ready.notify_one();
    }
}

/// One consumer, with standard mpsc-style empty/disconnected distinctions.
/// Dropping the receiver also requests capture-thread shutdown.
pub struct StreamReceiver {
    shared: Arc<Shared>,
}

impl StreamReceiver {
    /// Async notifier signaled whenever a frame, audio packet, error, or close
    /// is published to this receiver.
    pub fn ready_notify(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.shared.ready)
    }

    pub fn try_recv(&self) -> Result<StreamEvent, TryRecvError> {
        let mut state = self.shared.lock();
        if let Some(event) = state.queue.pop_front() {
            Ok(event)
        } else if state.closed || state.stopped {
            Err(TryRecvError::Disconnected)
        } else {
            Err(TryRecvError::Empty)
        }
    }

    /// Drains encoded Opus packets queued since the last call. The transport
    /// sends each as one 0x16 datagram; audio never rides the reliable stream.
    pub fn take_audio(&self) -> Vec<super::audio::AudioPacket> {
        self.shared.take_audio()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<StreamEvent, RecvTimeoutError> {
        let start = Instant::now();
        let mut state = self.shared.lock();
        loop {
            if let Some(event) = state.queue.pop_front() {
                return Ok(event);
            }
            if state.closed || state.stopped {
                return Err(RecvTimeoutError::Disconnected);
            }
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err(RecvTimeoutError::Timeout);
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

impl Drop for StreamReceiver {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.receiver_alive = false;
        state.stopped = true;
        state.queue.clear();
        self.shared.changed.notify_all();
    }
}

/// Where captured pixels come from.
enum CaptureSource {
    /// Test hook or `xcap` fallback (`RgbaImage`, CPU-resized).
    Rgba(Box<dyn FnMut(&str, u32) -> Result<RgbaImage, ScreenError> + Send + 'static>),
    /// Native macOS ScreenCaptureKit: hardware-scaled NV12 `CVPixelBuffer`s.
    #[cfg(target_os = "macos")]
    Sck(SckSource),
}

#[cfg(target_os = "macos")]
struct SckSource {
    capture: Option<sck::SckCapture>,
    /// Whether the open capture was created with system audio.
    audio: bool,
    /// Shared handle notified when a new frame arrives so the capture loop is
    /// event-driven.
    waker: Option<Arc<Shared>>,
}

#[cfg(target_os = "macos")]
impl SckSource {
    /// Opens a stream for `display`, scaling in hardware to `max_width`.
    fn open(display: &str, max_width: u32, audio: bool) -> Result<Self, ScreenError> {
        let display_id = sck::parse_display_id(display).ok_or(ScreenError::DisplayNotFound)?;
        let (pixel_width, pixel_height) = super::display_pixel_size(display)?;
        let (width, height) = sck::target_size(pixel_width, pixel_height, max_width)
            .ok_or_else(|| capture_error("invalid ScreenCaptureKit target size"))?;
        // Configure at the maximum capture rate: ABR throttles consumption, so
        // FPS step-downs never need to recreate the stream (and never stall it).
        let capture =
            sck::SckCapture::new_with_audio(display_id, width, height, codec::MAX_FPS_H264, audio)?;
        Ok(Self {
            capture: Some(capture),
            audio,
            waker: None,
        })
    }

    /// Registers the frame-arrival wake callback on the current capture.
    fn arm_waker(&mut self) {
        let (Some(capture), Some(shared)) = (self.capture.as_mut(), self.waker.as_ref()) else {
            return;
        };
        let shared = Arc::clone(shared);
        capture.set_waker(move || shared.changed.notify_all());
    }

    /// Stores the shared handle and arms the waker on the current capture.
    fn set_waker(&mut self, shared: Arc<Shared>) {
        self.waker = Some(shared);
        self.arm_waker();
    }

    /// Drains encoded Opus packets from the open capture into the stream's
    /// audio queue. Called from the capture thread every tick; a static desktop
    /// still ticks at the capture rate so packets never wait longer than a frame.
    fn drain_audio(&mut self, shared: &Shared, epoch: u32) {
        let Some(capture) = self.capture.as_mut().filter(|_| self.audio) else {
            return;
        };
        // Non-blocking: anything already encoded is taken; the capture thread
        // returns to frames immediately.
        while let sck::AudioPoll::Packet(packet) = capture.next_audio(Duration::ZERO) {
            shared.stamp_audio(epoch, packet.sample_time, packet.discontinuity, packet.opus);
        }
    }
}

/// Owns the dedicated capture thread; dropping it always signals and joins.
/// An OS capture already in progress must return before the join can finish.
pub struct StreamSession {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    /// Codec negotiated at start; reported by `meta` so clients never guess.
    codec: StreamCodec,
    /// True only when the native ScreenCaptureKit path is capturing with
    /// `showsCursor = false`; false for the `xcap` fallback.
    cursor_hidden: bool,
}

impl StreamSession {
    pub fn start(config: StreamConfig) -> Result<(Self, StreamReceiver), ScreenError> {
        if !supported() {
            return Err(ScreenError::Unsupported);
        }
        Self::start_inner(config, None)
    }

    pub(crate) fn start_with_capture<F>(
        config: StreamConfig,
        capture: F,
    ) -> Result<(Self, StreamReceiver), ScreenError>
    where
        F: FnMut(&str, u32) -> Result<RgbaImage, ScreenError> + Send + 'static,
    {
        Self::start_inner(config, Some(Box::new(capture)))
    }

    fn start_inner(
        mut config: StreamConfig,
        test_capture: Option<
            Box<dyn FnMut(&str, u32) -> Result<RgbaImage, ScreenError> + Send + 'static>,
        >,
    ) -> Result<(Self, StreamReceiver), ScreenError> {
        if config.display.trim().is_empty() || config.display.len() > 256 {
            return Err(ScreenError::DisplayNotFound);
        }
        // Hardware video codecs are only advertised when a VideoToolbox session
        // can actually be created; a request on Windows/Linux or a broken host
        // falls back to JPEG.
        let requested_codec = config.codec;
        config.codec = match requested_codec {
            StreamCodec::H264 if !h264::available() => {
                log::warn!("desktop_h264_fallback requested=h264 codec=jpeg reason=unavailable");
                StreamCodec::Jpeg
            }
            StreamCodec::Hevc if !h264::available_hevc() => {
                log::warn!("desktop_hevc_fallback requested=hevc codec=jpeg reason=unavailable");
                StreamCodec::Jpeg
            }
            codec => codec,
        };
        config.fps = codec::clamp_fps(config.codec, Some(config.fps));
        config.bitrate_kbps = codec::clamp_bitrate_kbps(Some(config.bitrate_kbps));
        config.initial_bitrate_kbps = config
            .initial_bitrate_kbps
            .map(|kbps| codec::clamp_bitrate_kbps(Some(kbps)).min(config.bitrate_kbps));
        config.max_width = if config.max_width == 0 {
            DEFAULT_CAPTURE_WIDTH
        } else {
            config.max_width.min(MAX_CAPTURE_WIDTH)
        };
        config.quality = config.quality.clamp(1, 100);
        let effective_codec = config.codec;
        if requested_codec != effective_codec {
            log::info!(
                "desktop_codec_negotiated requested={} codec={}",
                requested_codec.as_str(),
                effective_codec.as_str()
            );
        }
        // Prefer the zero-copy native path for video codecs; any start failure
        // falls back to `xcap` and reports `cursorHidden: false`.
        let (source, cursor_hidden) = if let Some(capture) = test_capture {
            (CaptureSource::Rgba(capture), false)
        } else {
            #[cfg(target_os = "macos")]
            {
                if effective_codec.is_video() && sck::available() {
                    match SckSource::open(&config.display, config.max_width, false) {
                        Ok(source) => (CaptureSource::Sck(source), true),
                        Err(error) => {
                            log::warn!(
                                "operation=desktop_sck_fallback stable_code={}",
                                error.code()
                            );
                            (CaptureSource::Rgba(Box::new(capture_raw)), false)
                        }
                    }
                } else {
                    (CaptureSource::Rgba(Box::new(capture_raw)), false)
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                (CaptureSource::Rgba(Box::new(capture_raw)), false)
            }
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                queue: VecDeque::new(),
                display: config.display.clone(),
                generation: 0,
                display_epoch: 0,
                force_keyframe: true,
                paused: false,
                visibility_epoch: 0,
                stopped: false,
                closed: false,
                receiver_alive: true,
                coalesced_keyframes: 0,
                last_keyframe_request: None,
                last_keyframe_sent: None,
                fps: config.fps,
                max_width: config.max_width,
                quality: config.quality,
                bitrate_kbps: config.bitrate_kbps,
                pending_bitrate_cap: None,
                pending_stats: None,
                queue_drops: 0,
                loss_permille: 0,
                force_ltr_refresh: false,
                ltr_issued: VecDeque::new(),
                ltr_acked: Vec::new(),
                client_ltr: false,
                client_delay_abr: false,
                encoder_ltr_enabled: false,
                audio_grant: None,
                audio_status: AudioStatus::Off,
                audio_epoch: 0,
                audio_seq: 0,
                audio_queue: VecDeque::new(),
                audio_dropped: 0,
            }),
            changed: Condvar::new(),
            ready: Arc::new(tokio::sync::Notify::new()),
            capacity: config.queue_capacity.clamp(1, 4),
            keyframe_coalesce_window: Duration::from_secs_f64(1.0 / f64::from(config.fps.max(1)))
                .max(Duration::from_millis(250)),
        });
        let mut source = source;
        // Register the frame-arrival waker now that `Shared` exists: new SCK
        // frames wake the capture loop on `shared.changed` instead of polling.
        #[cfg(target_os = "macos")]
        if let CaptureSource::Sck(sck_source) = &mut source {
            sck_source.set_waker(Arc::clone(&shared));
        }
        let thread_shared = shared.clone();
        let worker = thread::Builder::new()
            .name("desktop-capture".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    capture_loop(&thread_shared, &config, source);
                }));
                if result.is_err() {
                    thread_shared.fail(capture_error("desktop capture worker panicked"));
                }
                thread_shared.lock().closed = true;
                thread_shared.changed.notify_all();
                thread_shared.ready.notify_one();
            })
            .map_err(capture_error)?;
        Ok((
            Self {
                shared: shared.clone(),
                worker: Some(worker),
                codec: effective_codec,
                cursor_hidden,
            },
            StreamReceiver { shared },
        ))
    }

    /// Codec actually negotiated for this session (JPEG after any fallback).
    pub fn codec(&self) -> StreamCodec {
        self.codec
    }

    /// True when the native ScreenCaptureKit path hides the OS cursor.
    pub fn cursor_hidden(&self) -> bool {
        self.cursor_hidden
    }

    /// Feeds one client reception report to the ABR controller. Returns the
    /// report's loss in permille for the transport's FEC hook. The delay
    /// fields are honored only when the client negotiated `delayAbr`.
    pub fn report_stats(&self, stats: ClientStats) -> u32 {
        let stats = if self.shared.client_delay_abr() {
            stats
        } else {
            ClientStats {
                queue_ms: None,
                trend_ms: None,
                ..stats
            }
        };
        self.shared.report_stats(stats)
    }

    /// Declares the negotiated feature set (host ∩ client) for this session.
    pub fn set_client_features(&self, ltr: bool, delay_abr: bool) {
        self.shared.set_client_features(ltr, delay_abr);
    }

    /// Applies client LTR acknowledgements. Only tokens this session issued
    /// are accepted; returns how many were newly acknowledged.
    pub fn acknowledge_ltr(&self, tokens: &[u64]) -> usize {
        self.shared.acknowledge_ltr(tokens)
    }

    /// True when the client negotiated `delayAbr` (stats may carry delay fields).
    pub fn client_delay_abr(&self) -> bool {
        self.shared.client_delay_abr()
    }

    /// True when the live encoder session has LTR enabled.
    pub fn ltr_enabled(&self) -> bool {
        self.shared.lock().encoder_ltr_enabled
    }

    /// Latest client-reported loss in permille (0 when unknown/clean).
    pub fn loss_permille(&self) -> u32 {
        self.shared.lock().loss_permille
    }

    /// Records a host-side queue drop (transport backpressure) for ABR.
    pub fn note_host_queue_drop(&self) {
        self.shared.note_queue_drop();
    }

    /// Caps ABR's effective bitrate on the next capture tick without lowering
    /// the configured target ceiling (e.g. after a relayed `reconfigure`).
    pub fn cap_effective_bitrate(&self, max_bitrate_kbps: u32) {
        let mut state = self.shared.lock();
        let cap = codec::clamp_bitrate_kbps(Some(max_bitrate_kbps)).min(state.bitrate_kbps);
        state.pending_bitrate_cap = Some(
            state
                .pending_bitrate_cap
                .map_or(cap, |existing| existing.min(cap)),
        );
        drop(state);
        self.shared.changed.notify_all();
    }

    pub fn request_keyframe(&self) {
        self.request_keyframe_inner(false);
    }

    /// Host-side drop of the IDR itself: the replacement must not wait behind
    /// the coalesce window (RV-008).
    pub fn request_keyframe_now(&self) {
        self.request_keyframe_inner(true);
    }

    fn request_keyframe_inner(&self, bypass_coalesce: bool) {
        let now = Instant::now();
        let mut state = self.shared.lock();
        // A keyframe request always supersedes a pending refresh (IDR wins) and
        // invalidates every LTR: the IDR resets the client's reference buffer.
        let had_refresh = std::mem::take(&mut state.force_ltr_refresh);
        if !state.force_keyframe && !state.ltr_acked.is_empty() {
            log::info!(
                "operation=desktop_ltr_cleared reason=keyframe tokens={}",
                state.ltr_acked.len()
            );
        }
        state.ltr_acked.clear();
        state.ltr_issued.clear();
        // Coalesce: an IDR is already pending (start/switch/overflow), or one
        // was sent inside the coalesce window (>= 250 ms, one per frame
        // interval). Bumping the generation here would make every in-flight
        // capture stale and starve the canvas.
        let pending = state.force_keyframe;
        // A refresh this request just cancelled must become an IDR now, never
        // be coalesced away (that would leave the client with no repair).
        let bypass_coalesce = bypass_coalesce || had_refresh;
        let recently_sent = !bypass_coalesce
            && state.last_keyframe_sent.is_some_and(|sent| {
                now.saturating_duration_since(sent) < self.shared.keyframe_coalesce_window
            });
        let recently_requested = !bypass_coalesce
            && state.last_keyframe_request.is_some_and(|request| {
                now.saturating_duration_since(request) < Duration::from_millis(250)
            });
        if pending || recently_sent || recently_requested {
            state.coalesced_keyframes = state.coalesced_keyframes.wrapping_add(1);
            let coalesced = state.coalesced_keyframes;
            drop(state);
            // Rate-limited count only: no per-request line.
            if coalesced == 1 || coalesced % 30 == 0 {
                log::info!("operation=desktop_keyframe_coalesced count={coalesced}");
            }
            return;
        }
        state.force_keyframe = true;
        state.generation = state.generation.wrapping_add(1);
        state.last_keyframe_request = Some(now);
        state.queue.clear();
        self.shared.changed.notify_all();
    }

    /// Client `recover`: asks for an LTR refresh frame. Shares the keyframe
    /// coalesce window. Falls back to a full keyframe when the client did not
    /// negotiate `ltr` or no issued token has been acknowledged yet. An IDR
    /// pending on the same tick wins and clears the acknowledged set.
    /// `bypass_coalesce` is for the host-side drop of the very key/recovery
    /// frame that should have repaired the picture (RV-008).
    pub fn request_recovery(&self) {
        self.request_recovery_inner(false);
    }

    pub fn request_recovery_now(&self) {
        self.request_recovery_inner(true);
    }

    fn request_recovery_inner(&self, bypass_coalesce: bool) {
        if !self.shared.ltr_refresh_available() {
            self.request_keyframe_inner(bypass_coalesce);
            return;
        }
        let now = Instant::now();
        let mut state = self.shared.lock();
        let pending = state.force_keyframe || state.force_ltr_refresh;
        let recently_sent = !bypass_coalesce
            && state.last_keyframe_sent.is_some_and(|sent| {
                now.saturating_duration_since(sent) < self.shared.keyframe_coalesce_window
            });
        let recently_requested = !bypass_coalesce
            && state.last_keyframe_request.is_some_and(|request| {
                now.saturating_duration_since(request) < Duration::from_millis(250)
            });
        if pending || recently_sent || recently_requested {
            state.coalesced_keyframes = state.coalesced_keyframes.wrapping_add(1);
            let coalesced = state.coalesced_keyframes;
            drop(state);
            if coalesced == 1 || coalesced % 30 == 0 {
                log::info!("operation=desktop_recovery_coalesced count={coalesced}");
            }
            return;
        }
        state.force_ltr_refresh = true;
        state.last_keyframe_request = Some(now);
        state.queue.clear();
        log::info!(
            "operation=desktop_recovery_requested acked={}",
            state.ltr_acked.len()
        );
        self.shared.changed.notify_all();
    }

    /// Clears queued frames for the old display. An in-flight old capture is
    /// discarded by generation, and the new display starts with a keyframe.
    pub fn switch_display(&self, display: impl Into<String>) -> Result<(), ScreenError> {
        let display = display.into();
        if display.trim().is_empty() || display.len() > 256 {
            return Err(ScreenError::DisplayNotFound);
        }
        let mut state = self.shared.lock();
        if state.stopped || state.closed {
            return Err(capture_error("stream already stopped"));
        }
        state.display = display;
        if state.audio_grant.is_some() {
            state.restart_audio();
        }
        state.generation = state.generation.wrapping_add(1);
        state.display_epoch = state.display_epoch.wrapping_add(1);
        state.pending_stats = None;
        state.queue_drops = 0;
        state.force_keyframe = true;
        state.force_ltr_refresh = false;
        // The new display starts with an IDR: every earlier reference is gone.
        state.ltr_issued.clear();
        state.ltr_acked.clear();
        state.queue.clear();
        self.shared.changed.notify_all();
        Ok(())
    }

    /// Clamped settings currently in effect for the live session.
    pub fn settings(&self) -> StreamSettings {
        let state = self.shared.lock();
        StreamSettings {
            fps: state.fps,
            max_width: state.max_width,
            quality: state.quality,
            bitrate_kbps: state.bitrate_kbps,
        }
    }

    /// Updates capture/encoder settings in place. No socket, queue, generation
    /// or input controller is torn down: the capture thread reads these values
    /// on its next tick, applies a live H.264 bitrate change through
    /// `H264Encoder::set_bitrate`, and forces a keyframe when fps or capture
    /// width changed so the decoder can resynchronize immediately.
    pub fn reconfigure(
        &self,
        fps: Option<u32>,
        max_width: Option<u32>,
        bitrate: Option<u32>,
        quality: Option<u32>,
    ) -> Result<StreamSettings, ScreenError> {
        let mut state = self.shared.lock();
        if state.stopped || state.closed {
            return Err(capture_error("stream already stopped"));
        }
        let next_fps = fps.map_or(state.fps, |value| codec::clamp_fps(self.codec, Some(value)));
        let next_max_width = max_width.map_or(state.max_width, |value| {
            if value == 0 {
                DEFAULT_CAPTURE_WIDTH
            } else {
                value.min(MAX_CAPTURE_WIDTH)
            }
        });
        let next_bitrate = bitrate.map_or(state.bitrate_kbps, |value| {
            codec::clamp_bitrate_kbps(Some(value))
        });
        let next_quality = quality.map_or(state.quality, |value| value.clamp(1, 100) as u8);
        let geometry_changed = next_fps != state.fps || next_max_width != state.max_width;
        state.fps = next_fps;
        state.max_width = next_max_width;
        state.bitrate_kbps = next_bitrate;
        state.quality = next_quality;
        if geometry_changed {
            // Resolution/fps changes are not transparent to a decoder; publish a
            // fresh IDR instead of letting deltas reference the old geometry.
            state.force_keyframe = true;
            state.force_ltr_refresh = false;
        }
        let settings = StreamSettings {
            fps: state.fps,
            max_width: state.max_width,
            quality: state.quality,
            bitrate_kbps: state.bitrate_kbps,
        };
        drop(state);
        self.shared.changed.notify_all();
        Ok(settings)
    }

    /// Pause the producer without dropping the session or changing generation.
    /// Audio stops with the picture (hide, lock, sleep) and resumes on a new
    /// epoch so the client flushes its jitter buffer.
    pub(crate) fn set_paused(&self, paused: bool) {
        let mut state = self.shared.lock();
        if state.paused == paused {
            return;
        }
        state.paused = paused;
        state.visibility_epoch = state.visibility_epoch.wrapping_add(1);
        state.queue_drops = 0;
        state.ltr_issued.clear();
        state.ltr_acked.clear();
        state
            .queue
            .retain(|event| matches!(event, StreamEvent::Error(_)));
        state.force_keyframe = true;
        state.force_ltr_refresh = false;
        state.pending_stats = None;
        if state.audio_grant.is_some() {
            state.restart_audio();
        }
        self.shared.changed.notify_all();
    }

    /// A grant is an operator-consent generation, not just a requested flag.
    pub(crate) fn set_audio_grant(&self, grant: Option<crate::remote::desktop::MediaConsent>) {
        let mut state = self.shared.lock();
        if state.stopped || state.closed {
            return;
        }
        state.audio_grant = grant;
        state.restart_audio();
        self.shared.changed.notify_all();
    }

    pub(crate) fn audio_status(&self) -> (u32, AudioStatus) {
        let state = self.shared.lock();
        (state.audio_epoch, state.audio_status)
    }

    pub fn stop(&mut self) {
        {
            let mut state = self.shared.lock();
            state.stopped = true;
            state.queue.clear();
            state.loss_permille = 0;
            state.pending_stats = None;
            state.queue_drops = 0;
            self.shared.changed.notify_all();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for StreamSession {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A captured frame, either CPU RGBA (`xcap`/tests) or a hardware-retained
/// ScreenCaptureKit `CVPixelBuffer`. Never converted between the two.
enum CapturedFrame {
    Rgba(RgbaImage),
    #[cfg(target_os = "macos")]
    Pixel(sck::CapturedBuffer),
}

/// Pixel size of a captured frame (both capture paths).
fn captured_dimensions(frame: &CapturedFrame) -> (u32, u32) {
    match frame {
        CapturedFrame::Rgba(image) => image.dimensions(),
        #[cfg(target_os = "macos")]
        CapturedFrame::Pixel(buffer) => (buffer.width(), buffer.height()),
    }
}

impl CaptureSource {
    fn suspend(&mut self) {
        #[cfg(target_os = "macos")]
        if let Self::Sck(source) = self {
            source.capture = None;
        }
    }

    fn acquire(
        &mut self,
        display: &str,
        max_width: u32,
        audio: bool,
    ) -> Result<Option<CapturedFrame>, ScreenError> {
        match self {
            Self::Rgba(capture) => Ok(Some(CapturedFrame::Rgba(capture(display, max_width)?))),
            #[cfg(target_os = "macos")]
            Self::Sck(source) => {
                // The audio-enabled source was already admitted above.
                if !audio {
                    source.ensure(display, max_width, false, None)?;
                }
                // Event-driven: the frame-arrival waker (and control changes)
                // already woke the capture loop on `shared.changed`, so the
                // handoff must not block or poll with a fixed timeout.
                let Some(capture) = source.capture.as_mut() else {
                    return Ok(None);
                };
                match capture.next_frame(Duration::ZERO) {
                    sck::Poll::Frame(buffer) => Ok(Some(CapturedFrame::Pixel(buffer))),
                    sck::Poll::Timeout | sck::Poll::Reset => Ok(None),
                }
            }
        }
    }

    /// An audio-open failure leaves (or reopens) a video-only source.
    fn ensure_audio(
        &mut self,
        display: &str,
        max_width: u32,
        grant: &crate::remote::desktop::MediaConsent,
    ) -> bool {
        match self {
            Self::Rgba(_) => {
                let _ = (display, max_width, grant);
                false
            }
            #[cfg(target_os = "macos")]
            Self::Sck(source) => {
                source.ensure(display, max_width, true, Some(grant)).is_ok()
                    && source
                        .capture
                        .as_ref()
                        .is_some_and(|capture| capture.captures_audio())
            }
        }
    }

    /// Drains audio packets that SCK already encoded (SCK source only).
    fn drain_audio(&mut self, shared: &Shared, epoch: u32) {
        #[cfg(target_os = "macos")]
        if let Self::Sck(source) = self {
            source.drain_audio(shared, epoch);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (self, shared, epoch);
    }
}

#[cfg(target_os = "macos")]
impl SckSource {
    /// Rebinds to a different display, capture width or audio mode. FPS is
    /// deliberately not part of the identity: SCK runs at the ceiling and ABR
    /// throttles.
    fn ensure(
        &mut self,
        display: &str,
        max_width: u32,
        audio: bool,
        grant: Option<&crate::remote::desktop::MediaConsent>,
    ) -> Result<(), ScreenError> {
        // Stop the old audio source before any potentially blocking setup.
        if self.audio && !audio {
            self.capture = None;
        }
        let display_id = sck::parse_display_id(display).ok_or(ScreenError::DisplayNotFound)?;
        let (pixel_width, pixel_height) = super::display_pixel_size(display)?;
        let (width, height) = sck::target_size(pixel_width, pixel_height, max_width)
            .ok_or_else(|| capture_error("invalid ScreenCaptureKit target size"))?;
        if self.capture.as_ref().is_some_and(|capture| {
            capture.display_id() == display_id
                && capture.dimensions() == (width, height)
                && self.audio == audio
        }) {
            return Ok(());
        }
        self.capture = None;
        if grant.is_some_and(|g| !g.is_current()) {
            return Err(capture_error("audio consent revoked"));
        }
        let admit = || grant.is_none_or(|grant| grant.is_current());
        self.capture = Some(sck::SckCapture::new_with_audio_admission(
            display_id,
            width,
            height,
            codec::MAX_FPS_H264,
            audio,
            &admit,
        )?);
        self.audio = audio;
        self.arm_waker();
        Ok(())
    }
}

/// What one capture tick accomplished; drives repair re-arming and stats.
#[derive(Default)]
struct TickResult {
    /// A frame was submitted (video) or published (JPEG) this tick.
    accepted: bool,
    /// Frames published to the stream queue this tick (video drains).
    published: u64,
}

fn capture_loop(shared: &Arc<Shared>, config: &StreamConfig, mut source: CaptureSource) {
    let mut next_capture = Instant::now();
    let mut differ = FrameDiffer::new(config.quality);
    let mut video_state = H264State::default();
    let encoder_waker: Arc<dyn Fn() + Send + Sync> = {
        let shared = Arc::clone(shared);
        Arc::new(move || shared.changed.notify_all())
    };
    // Allow video streams to step down to 6 fps under weak 5G/relay links so
    // per-frame bit budget stays high enough to read dense terminal text.
    let min_fps = match config.codec {
        StreamCodec::H264 | StreamCodec::Hevc => 6.min(config.fps.max(1)),
        StreamCodec::Jpeg => codec::clamp_fps(config.codec, Some(0)).min(15),
    };
    let initial_bitrate = config.initial_bitrate_kbps.unwrap_or(config.bitrate_kbps);
    let mut abr = AbrController::new_with_initial_bitrate(
        config.bitrate_kbps,
        initial_bitrate,
        config.fps,
        min_fps,
    );
    let mut seq = 0u64;
    // Boundaries only: start/stop/errors at info, aggregate stats at debug and
    // never more than once per 30 s. A per-tick info line would be 30 lines/s.
    let mut ticks = 0u64;
    let mut published = 0u64;
    let mut errors = 0u64;
    let mut last_stats = Instant::now();
    let mut last_abr_log = Instant::now();
    let mut source_visibility_epoch = 0;
    let mut source_display_epoch = 0;
    let mut source_audio_epoch = None;
    let mut audio_keepalive_at = Instant::now();
    // Host-side drops: sparse backpressure on a clean link is forgiven and only
    // sustained drops reach the ABR; the frames the host dropped are excused
    // from the client's next gap report so one event is never punished twice.
    let mut drop_gate = QueueDropGate::default();
    let mut host_drops = HostDropLedger::default();
    // Last captured picture size, for the per-tick clarity frame-rate budget.
    let mut frame_dims: Option<(u32, u32)> = None;
    log::info!(
        "operation=desktop_capture_start codec={} fps={} max_width={}",
        config.codec.as_str(),
        config.fps,
        config.max_width
    );
    loop {
        let (
            display,
            stamp,
            display_epoch,
            force_keyframe,
            force_ltr_refresh,
            fps,
            max_width,
            quality,
            bitrate_kbps,
            pending_bitrate_cap,
        ) = {
            let mut state = shared.lock();
            loop {
                if state.stopped || !state.receiver_alive {
                    log::info!(
                        "operation=desktop_capture_stop ticks={ticks} frames={published} errors={errors}"
                    );
                    return;
                }
                if state.paused {
                    // Closing the native capture can block. Never hold the
                    // queue/state lock across that call.
                    drop(state);
                    source.suspend();
                    state = shared
                        .changed
                        .wait_while(shared.lock(), |state| {
                            state.paused && !state.stopped && state.receiver_alive
                        })
                        .unwrap_or_else(|e| e.into_inner());
                    next_capture = Instant::now();
                    continue;
                }
                // A display/visibility epoch change retires the encoder (and
                // discards its in-flight frames) in the tick below before any
                // completed callback can be published under the new stamp: a
                // frame encoded for the old picture must never leak into the
                // new one right after a resume or a screen switch.
                if matches!(config.codec, StreamCodec::H264 | StreamCodec::Hevc)
                    && (source_visibility_epoch != state.visibility_epoch
                        || source_display_epoch != state.display_epoch)
                {
                    break;
                }
                // Publish completed async VideoToolbox frames immediately on
                // callback wakeup instead of holding them until `next_capture`.
                if matches!(config.codec, StreamCodec::H264 | StreamCodec::Hevc)
                    && video_state
                        .encoder
                        .as_ref()
                        .is_some_and(H264Encoder::has_encoded_ready)
                {
                    let drain_display = state.display.clone();
                    let drain_stamp = (state.generation, state.visibility_epoch);
                    let drain_bitrate = state.bitrate_kbps;
                    drop(state);
                    match collect_video(
                        shared,
                        drain_stamp,
                        &drain_display,
                        &mut seq,
                        &mut video_state,
                        drain_bitrate,
                    ) {
                        Ok(count) => published = published.saturating_add(count),
                        Err(error) => {
                            shared.fail(error);
                            return;
                        }
                    }
                    state = shared.lock();
                    continue;
                }
                let now = Instant::now();
                // Event-driven wait: a new SCK frame (waker), async encoder
                // completions, control changes and <=20 ms audio keepalive all
                // wake `shared.changed`.
                let audio_wait = source_audio_epoch.is_some();
                if audio_wait && now < next_capture && now >= audio_keepalive_at {
                    // Keepalive tick: drain encoded audio without disturbing
                    // the minimum capture spacing or the video pipeline.
                    let epoch = source_audio_epoch;
                    drop(state);
                    if let Some(epoch) = epoch {
                        source.drain_audio(shared, epoch);
                    }
                    audio_keepalive_at = Instant::now() + AUDIO_KEEPALIVE;
                    state = shared.lock();
                    continue;
                }
                let deadline = if audio_wait {
                    next_capture.min(audio_keepalive_at)
                } else {
                    next_capture
                };
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    break;
                }
                state = shared
                    .changed
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            (
                state.display.clone(),
                (state.generation, state.visibility_epoch),
                state.display_epoch,
                std::mem::take(&mut state.force_keyframe),
                std::mem::take(&mut state.force_ltr_refresh),
                state.fps,
                state.max_width,
                state.quality,
                state.bitrate_kbps,
                state.pending_bitrate_cap.take(),
            )
        };
        // Closed-loop ABR: a user reconfigure moves the ceiling; client stats
        // and host queue drops move the effective values below it.
        abr.set_targets(bitrate_kbps, fps);
        if let Some(cap) = pending_bitrate_cap {
            abr.cap_initial_bitrate(cap);
        }
        // A hide/show during native work still retires the old SCK source,
        // including its retained frames. A fresh encoder starts with an IDR.
        if source_visibility_epoch != stamp.1 || source_display_epoch != display_epoch {
            drop_gate = QueueDropGate::default();
            host_drops = HostDropLedger::default();
        }
        if source_visibility_epoch != stamp.1 {
            source.suspend();
            reset_video_state(shared, &mut video_state);
            differ.reset();
            frame_dims = None;
            source_visibility_epoch = stamp.1;
        }
        // Only a display switch retires and recreates the encoder session;
        // `request_keyframe` bumps `generation` to drop queued deltas without
        // tearing down the live VideoToolbox session.
        if source_display_epoch != display_epoch {
            reset_video_state(shared, &mut video_state);
            frame_dims = None;
            source_display_epoch = display_epoch;
        }
        let (audio_epoch, grant, audio_status) = {
            let mut state = shared.lock();
            if !state.admits(stamp) {
                continue;
            }
            if state.audio_grant.as_ref().is_some_and(|g| !g.is_current()) {
                state.audio_grant = None;
                state.restart_audio();
            }
            (
                state.audio_epoch,
                state.audio_grant.clone(),
                state.audio_status,
            )
        };
        let (stats, drops) = shared.take_abr_inputs();
        let abr_now = Instant::now();
        // The client's report predates this tick's drops: excuse first and
        // record afterwards, so those gaps are excused from the next report.
        if let Some(stats) = stats {
            abr.on_stats(host_drops.excuse(stats, abr_now));
        }
        host_drops.record(drops, abr_now);
        let sustained = drop_gate.admit(drops, abr_now);
        if sustained > 0 {
            abr.on_queue_drops_at(sustained, abr_now);
        }
        let effective_bitrate_kbps = abr.effective_bitrate_kbps();
        let effective_fps = abr.effective_fps();
        // Clarity-first frame-rate budget: recomputed from the effective
        // bitrate every tick (upward recovery included), it only ever caps the
        // ABR's frame rate when the picture is starved.
        let budget_fps = frame_dims
            .map(|(width, height)| {
                clarity_fps_budget(width, height, effective_bitrate_kbps, effective_fps)
            })
            .unwrap_or(effective_fps)
            .max(min_fps);
        // Fixed cadence: advance by one period instead of re-anchoring to
        // `Instant::now()` every tick (which drifted below the target FPS). If
        // more than a full period behind, snap to now to avoid a catch-up burst.
        let capture_started = Instant::now();
        let interval = Duration::from_secs_f64(1.0 / f64::from(budget_fps.max(1)));
        next_capture += interval;
        if next_capture + interval <= capture_started {
            next_capture = capture_started;
        }
        // Frame rate actually asked of the encoder this tick; the ABR log
        // reports it next to the controller's ladder value.
        let mut tick_fps = budget_fps;
        let result: Result<TickResult, ScreenError> = (|| {
            let mut tick = TickResult::default();
            // Publish frames the encoder finished since the previous tick
            // first, so capture(N+1) overlaps encode(N).
            if matches!(config.codec, StreamCodec::H264 | StreamCodec::Hevc) {
                tick.published = collect_video(
                    shared,
                    stamp,
                    &display,
                    &mut seq,
                    &mut video_state,
                    bitrate_kbps,
                )?;
            }
            let mut audio = grant.as_ref().is_some_and(|g| g.is_current())
                && audio_status != AudioStatus::Unavailable;
            if audio {
                if source_audio_epoch.is_some_and(|previous| previous != audio_epoch) {
                    source.suspend();
                }
                let Some(grant_ref) = grant.as_ref() else {
                    return Ok(tick);
                };
                let ready = source.ensure_audio(&display, max_width, grant_ref);
                let mut state = shared.lock();
                let admitted = state.admits(stamp)
                    && state.audio_epoch == audio_epoch
                    && grant.as_ref().is_some_and(|g| g.is_current());
                if admitted {
                    state.audio_status = if ready {
                        AudioStatus::Active
                    } else {
                        AudioStatus::Unavailable
                    };
                }
                drop(state);
                if !admitted {
                    source.suspend();
                    return Ok(tick);
                }
                audio = ready;
                if audio {
                    source.drain_audio(shared, audio_epoch);
                }
            }
            source_audio_epoch = audio.then_some(audio_epoch);
            if audio {
                audio_keepalive_at = Instant::now() + AUDIO_KEEPALIVE;
            }
            let acquired = source.acquire(&display, max_width, audio)?;
            // Why the retained picture is re-encoded when no new sample arrived.
            let mut static_refresh_kind = None;
            let frame = match acquired {
                Some(frame) => frame,
                None => {
                    // Static desktop. The retained picture (exactly one buffer,
                    // from the current display/visibility epoch) answers a
                    // pending repair first, then — rate limited — sharpens a
                    // picture encoded below the clarity budget, or one that the
                    // recovered bitrate has overtaken.
                    let reason = if !matches!(config.codec, StreamCodec::H264 | StreamCodec::Hevc) {
                        None
                    } else if force_keyframe || force_ltr_refresh {
                        Some(StaticRefresh::Repair)
                    } else if video_state.pending_video.is_empty() {
                        video_state.still_frame.as_ref().and_then(|settled| {
                            let (width, height) = captured_dimensions(settled);
                            static_refresh(
                                video_state.last_encoded_bitrate_kbps,
                                video_state.still_refined,
                                video_state.last_motion_at,
                                video_state.last_static_refresh,
                                effective_bitrate_kbps,
                                still_refine_trigger_kbps(width, height),
                                false,
                                Instant::now(),
                            )
                        })
                    } else {
                        None
                    };
                    match video_state.take_static_frame(reason) {
                        Some((kind, settled)) => {
                            static_refresh_kind = Some(kind);
                            settled
                        }
                        _ => return Ok(tick),
                    }
                }
            };
            if !shared.lock().admits(stamp) {
                return Ok(tick);
            }
            match config.codec {
                StreamCodec::H264 | StreamCodec::Hevc => {
                    let codec = VideoCodec::from_stream(config.codec)
                        .ok_or_else(|| capture_error("invalid video codec"))?;
                    let (frame_width, frame_height) = captured_dimensions(&frame);
                    frame_dims = Some((frame_width, frame_height));
                    let is_static = static_refresh_kind.is_some();
                    let is_still_refine = static_refresh_kind == Some(StaticRefresh::Refine);
                    let encode_bitrate = match static_refresh_kind {
                        Some(StaticRefresh::Refine) => still_refine_boost_kbps(
                            bitrate_kbps,
                            effective_bitrate_kbps,
                            frame_width,
                            frame_height,
                        ),
                        _ => effective_bitrate_kbps,
                    };
                    // The encoder frame rate follows the clarity budget of this
                    // picture; the next tick's capture cadence follows it too.
                    let encode_fps = clarity_fps_budget(
                        frame_width,
                        frame_height,
                        effective_bitrate_kbps,
                        effective_fps,
                    )
                    .max(min_fps);
                    tick_fps = encode_fps;
                    if is_static {
                        // The retained picture is re-encoded by request: the
                        // identical-canvas check must not skip it.
                        video_state.last_frame = None;
                    }
                    let now = Instant::now();
                    let mut encode_force_keyframe = force_keyframe;
                    let mut encode_force_ltr_refresh = force_ltr_refresh;
                    let mut clarity_refresh_trough = None;
                    if matches!(
                        static_refresh_kind,
                        Some(StaticRefresh::Refine | StaticRefresh::Recovered)
                    ) {
                        if static_refresh_kind == Some(StaticRefresh::Recovered) {
                            clarity_refresh_trough = Some(video_state.last_encoded_bitrate_kbps);
                        }
                        if video_state.last_encoded_bitrate_kbps
                            < STILL_REFINE_KEYFRAME_THRESHOLD_KBPS
                            && !encode_force_keyframe
                            && !encode_force_ltr_refresh
                        {
                            if shared.ltr_refresh_available() {
                                encode_force_ltr_refresh = true;
                            } else {
                                encode_force_keyframe = true;
                            }
                        }
                    } else if !is_static
                        && should_trigger_clarity_refresh(
                            video_state.degraded_trough_kbps,
                            encode_bitrate,
                            video_state.last_clarity_refresh,
                            now,
                        )
                    {
                        clarity_refresh_trough = video_state.degraded_trough_kbps;
                        if !encode_force_keyframe && !encode_force_ltr_refresh {
                            if shared.ltr_refresh_available() {
                                encode_force_ltr_refresh = true;
                            } else {
                                encode_force_keyframe = true;
                            }
                        }
                    }
                    let submitted = {
                        let input = match &frame {
                            CapturedFrame::Rgba(image) => FrameInput::Rgba(image),
                            #[cfg(target_os = "macos")]
                            CapturedFrame::Pixel(buffer) => FrameInput::Pixel(buffer),
                        };
                        submit_video(
                            shared,
                            &display,
                            stamp,
                            input,
                            encode_force_keyframe,
                            encode_force_ltr_refresh,
                            &mut video_state,
                            encode_bitrate,
                            encode_fps,
                            codec,
                            is_still_refine,
                            clarity_refresh_trough,
                            Some(&encoder_waker),
                        )?
                    };
                    if is_static {
                        // Every static re-encode (repair included) counts toward
                        // the spacing, so an intermittently updating screen gets
                        // at most one per interval.
                        video_state.last_static_refresh = Some(Instant::now());
                    }
                    // Keep exactly one buffer — the newest picture — whether or
                    // not it was submitted, so a static desktop can always answer
                    // a forced repair or a clarity refresh.
                    video_state.still_frame = Some(frame);
                    tick.accepted = submitted;
                    Ok(tick)
                }
                StreamCodec::Jpeg => {
                    let did_publish = match &frame {
                        CapturedFrame::Rgba(image) => {
                            differ.set_quality(quality);
                            match differ.diff(&display, seq, image, force_keyframe)? {
                                Some(jpeg) => {
                                    publish_frame(shared, stamp, jpeg, image, &mut differ)?;
                                    true
                                }
                                None => false,
                            }
                        }
                        // JPEG only ever runs over the `xcap` path.
                        #[cfg(target_os = "macos")]
                        CapturedFrame::Pixel(_) => false,
                    };
                    if did_publish {
                        seq = seq
                            .checked_add(1)
                            .ok_or_else(|| capture_error("frame sequence exhausted"))?;
                        tick.accepted = true;
                        tick.published = 1;
                    }
                    Ok(tick)
                }
            }
        })();
        // A repair request taken this tick but not handed to the encoder
        // (static desktop: no new SCK sample) is re-armed for the next picture
        // instead of being lost.
        let not_accepted = matches!(&result, Ok(tick) if !tick.accepted);
        if not_accepted && (force_keyframe || force_ltr_refresh) {
            rearm_repair(shared, stamp, force_keyframe, force_ltr_refresh);
        }
        ticks = ticks.saturating_add(1);
        if last_abr_log.elapsed() >= Duration::from_secs(10) {
            let (mode, queue_ms, trend_ms) = abr.last_report();
            // `fps` is the frame rate actually asked of the encoder and the
            // capture cadence; `abr_fps` is the controller's ladder value.
            log::info!(
                "desktop_abr mode={mode} bitrate={} fps={} abr_fps={} queue_ms={} trend_ms={} loss={}",
                abr.effective_bitrate_kbps(),
                tick_fps,
                abr.effective_fps(),
                queue_ms.map_or(-1, |queue| queue as i64),
                trend_ms.unwrap_or(0),
                abr.last_loss_permille()
            );
            last_abr_log = Instant::now();
        }
        if last_stats.elapsed() >= Duration::from_secs(30) {
            log::debug!(
                "operation=desktop_capture_stats codec={} ticks={ticks} frames={published} errors={errors} \
                 abr_bitrate_kbps={} abr_fps={} fps={} loss_permille={}",
                config.codec.as_str(),
                abr.effective_bitrate_kbps(),
                abr.effective_fps(),
                tick_fps,
                abr.last_loss_permille()
            );
            last_stats = Instant::now();
        }
        if let Ok(tick) = &result {
            published = published.saturating_add(tick.published);
        }
        if let Err(error) = result {
            errors = errors.saturating_add(1);
            log::info!(
                "operation=desktop_capture_error stable_code={} duration_ms={}",
                error.code(),
                capture_started.elapsed().as_millis()
            );
            let mut state = shared.lock();
            if state.stopped {
                return;
            }
            if !state.admits(stamp) {
                // A display switch supersedes failures of an old capture.
                differ.reset();
                continue;
            }
            state.queue.clear();
            state.queue.push_back(StreamEvent::Error(error));
            state.closed = true;
            shared.changed.notify_all();
            shared.ready.notify_one();
            return;
        }
    }
}

/// Single producer only. Locks cover tiny queue/control operations, never OS
/// capture, JPEG encoding or socket I/O. On overflow discard the entire stale
/// dependency chain, not merely its oldest keyframe, and publish a new key.
fn publish_frame(
    shared: &Shared,
    stamp: (u64, u64),
    mut frame: Frame,
    image: &RgbaImage,
    differ: &mut FrameDiffer,
) -> Result<(), ScreenError> {
    let dropped = {
        let mut state = shared.lock();
        if !state.admits(stamp) {
            return Ok(());
        }
        if state.queue.len() >= shared.capacity {
            state.queue.clear();
            true
        } else {
            false
        }
    };
    if dropped && frame.header.r#type != FrameType::Key {
        frame = differ
            .diff(&frame.header.display, frame.header.seq, image, true)?
            .ok_or_else(|| capture_error("keyframe was not produced"))?;
    }
    let packet = codec::encode_frame(&frame).map_err(capture_error)?;
    let mut state = shared.lock();
    if state.admits(stamp) {
        state.queue.push_back(StreamEvent::Frame(packet));
        shared.changed.notify_all();
        shared.ready.notify_one();
    }
    Ok(())
}

/// Settle time after the last moving frame before sending one sharp P-frame.
const STILL_REFINE_DELAY: Duration = Duration::from_millis(400);
/// Frames encoded below this bitrate trigger a single still-screen refinement.
const STILL_REFINE_TRIGGER_KBPS: u32 = 2_500;
/// Temporary encoder bitrate used for the one-shot crisp refinement frame.
const STILL_REFINE_BOOST_KBPS: u32 = 6_000;
/// When a still screen was last encoded below this bitrate, still refinement
/// forces an LTR refresh / keyframe to clear the blurry high-QP reference.
const STILL_REFINE_KEYFRAME_THRESHOLD_KBPS: u32 = 1_500;
/// Frames encoded below this bitrate record a low-bitrate visual trough.
const CLARITY_TROUGH_THRESHOLD_KBPS: u32 = 1_400;
/// Bitrate gain above the recorded trough needed before firing a clarity refresh.
const CLARITY_REFRESH_MIN_GAIN_KBPS: u32 = 500;
/// Minimum recovered bitrate needed before firing a clarity refresh.
const CLARITY_REFRESH_MIN_BITRATE_KBPS: u32 = 1_500;
/// Cooldown between automatic post-trough clarity refreshes.
const CLARITY_REFRESH_COOLDOWN: Duration = Duration::from_secs(2);

/// Legacy fixed-threshold refine decision, kept for its regression test: the
/// live capture path decides through `static_refresh` (resolution-aware
/// trigger, spacing, repair priority, recovered refresh).
#[cfg(test)]
fn should_refine_still(
    last_motion_at: Option<Instant>,
    last_encoded_bitrate_kbps: u32,
    still_refined: bool,
    now: Instant,
) -> bool {
    !still_refined
        && last_encoded_bitrate_kbps > 0
        && last_encoded_bitrate_kbps < STILL_REFINE_TRIGGER_KBPS
        && last_motion_at.is_some_and(|at| now.saturating_duration_since(at) >= STILL_REFINE_DELAY)
}

fn should_trigger_clarity_refresh(
    trough_kbps: Option<u32>,
    current_bitrate_kbps: u32,
    last_refresh: Option<Instant>,
    now: Instant,
) -> bool {
    let Some(trough) = trough_kbps else {
        return false;
    };
    if current_bitrate_kbps < CLARITY_REFRESH_MIN_BITRATE_KBPS
        || current_bitrate_kbps < trough.saturating_add(CLARITY_REFRESH_MIN_GAIN_KBPS)
    {
        return false;
    }
    last_refresh.is_none_or(|last| now.saturating_duration_since(last) >= CLARITY_REFRESH_COOLDOWN)
}

/// Minimum spacing between two static re-encodes (refine / recovered), so an
/// intermittently updating screen cannot pump boost frames into the link.
const STATIC_REFRESH_MIN_INTERVAL: Duration = Duration::from_secs(2);
/// Per-frame bits (kbps per frame per megapixel) below which a picture is
/// starved at any frame rate. The controller's fixed 550 kbps / 10 kbps-per-frame
/// floors only describe the legacy 1080p tier (9.2 kbps/frame = 4.4 per Mpx).
const CLARITY_STARVED_KBPS_PER_FRAME_PER_MEGAPIXEL: u64 = 4;
/// Resolution part of the still-refine trigger: wider canvases need
/// proportionally more bits before a static picture counts as sharp.
const STILL_REFINE_KBPS_PER_MEGAPIXEL: u64 = 1_200;
/// Resolution part of the one-shot refinement bitrate.
const STILL_REFINE_BOOST_KBPS_PER_MEGAPIXEL: u64 = 2_000;
/// A refinement frame may exceed the effective bitrate by at most this factor,
/// so the sharp frame itself cannot congest a weak link; beyond it the picture
/// sharpens with the ABR ramp (`StaticRefresh::Recovered`) instead.
const STILL_REFINE_BOOST_HEADROOM: u32 = 2;

/// Largest ABR ladder step (120/90/60/45/30/15/10/6) not above `fps`, so the
/// clarity budget lands on the tiers the controller and the client already know.
fn fps_ladder_floor(fps: u32) -> u32 {
    [120u32, 90, 60, 45, 30, 15, 10, 6]
        .into_iter()
        .find(|step| *step <= fps)
        .unwrap_or(1)
}

/// Clarity-first frame-rate budget of the capture path.
///
/// The encoder is never asked to spread `bitrate_kbps` over more frames than
/// `CLARITY_STARVED_KBPS_PER_FRAME_PER_MEGAPIXEL` per frame per megapixel,
/// quantized down to the ABR ladder and never above `max_fps`. At the legacy
/// 1920 tier this never engages (1080p60 at the 550 kbps floor is 4.4 kbps per
/// frame per megapixel): it only stops absurd starvation at 2.5K-4K (a 4K
/// picture at 1 Mbps encodes at most 30 fps instead of 60). The budget follows
/// the effective bitrate on every tick, so it recovers upward with the ABR
/// ramp and never trades frame rate for sharpness on a healthy link.
fn clarity_fps_budget(width: u32, height: u32, bitrate_kbps: u32, max_fps: u32) -> u32 {
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 {
        return max_fps;
    }
    let budget = (u64::from(bitrate_kbps) * 1_000_000)
        / (CLARITY_STARVED_KBPS_PER_FRAME_PER_MEGAPIXEL * pixels).max(1);
    if budget >= u64::from(max_fps) {
        return max_fps;
    }
    fps_ladder_floor(budget as u32)
}

/// Resolution-aware still-refine trigger: the legacy 1080p tier keeps the fixed
/// 2500 kbps threshold (2.07 Mpx x 1200 = 2488), wider canvases need
/// proportionally more (1440p: 4428, 4K: 9948) before a static picture counts
/// as sharp.
fn still_refine_trigger_kbps(width: u32, height: u32) -> u32 {
    let by_pixels =
        (u64::from(width) * u64::from(height) * STILL_REFINE_KBPS_PER_MEGAPIXEL / 1_000_000) as u32;
    STILL_REFINE_TRIGGER_KBPS.max(by_pixels)
}

/// One-shot refinement bitrate: at least the legacy 6000 kbps (and the user's
/// ceiling), scaled by resolution, but never more than
/// `STILL_REFINE_BOOST_HEADROOM` x the effective bitrate so the sharp frame
/// cannot itself congest a weak link.
fn still_refine_boost_kbps(
    ceiling_kbps: u32,
    effective_bitrate_kbps: u32,
    width: u32,
    height: u32,
) -> u32 {
    let by_pixels = (u64::from(width) * u64::from(height) * STILL_REFINE_BOOST_KBPS_PER_MEGAPIXEL
        / 1_000_000) as u32;
    ceiling_kbps
        .max(STILL_REFINE_BOOST_KBPS)
        .max(by_pixels)
        .min(effective_bitrate_kbps.saturating_mul(STILL_REFINE_BOOST_HEADROOM))
        .max(effective_bitrate_kbps)
}

/// Why a static desktop (no new capture sample) re-encodes its retained picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StaticRefresh {
    /// A keyframe / LTR refresh is pending: the repair must not wait for the
    /// screen to change. Never rate limited.
    Repair,
    /// The picture was encoded below the resolution-aware clarity budget: one
    /// boosted frame snaps text into focus, once per motion.
    Refine,
    /// The bitrate recovered well past what the picture was encoded at:
    /// re-encode at the recovered bitrate so a static screen sharpens with the
    /// ramp instead of waiting for motion.
    Recovered,
}

/// Decides whether the retained picture of a static desktop is re-encoded.
///
/// Repair comes first and is never limited. A refine needs the screen settled
/// for `STILL_REFINE_DELAY`, a picture not refined since its last motion, and
/// the `STATIC_REFRESH_MIN_INTERVAL` spacing; a recovered refresh needs the
/// effective bitrate to have overtaken the picture's encode bitrate. A screen
/// that updates intermittently therefore gets at most one static re-encode per
/// interval (no sharp/blurry pumping), and a stalled link never sees a boost
/// frame larger than its headroom.
#[allow(
    clippy::too_many_arguments,
    reason = "pure decision over timing, picture and link samples"
)]
fn static_refresh(
    last_encoded_bitrate_kbps: u32,
    still_refined: bool,
    last_motion_at: Option<Instant>,
    last_static_refresh: Option<Instant>,
    effective_bitrate_kbps: u32,
    trigger_kbps: u32,
    force_repair: bool,
    now: Instant,
) -> Option<StaticRefresh> {
    if force_repair {
        return Some(StaticRefresh::Repair);
    }
    if last_encoded_bitrate_kbps == 0 {
        return None;
    }
    if !last_motion_at.is_some_and(|at| now.saturating_duration_since(at) >= STILL_REFINE_DELAY) {
        return None;
    }
    if !last_static_refresh
        .is_none_or(|at| now.saturating_duration_since(at) >= STATIC_REFRESH_MIN_INTERVAL)
    {
        return None;
    }
    if !still_refined && last_encoded_bitrate_kbps < trigger_kbps {
        return Some(StaticRefresh::Refine);
    }
    should_trigger_clarity_refresh(
        Some(last_encoded_bitrate_kbps),
        effective_bitrate_kbps,
        last_static_refresh,
        now,
    )
    .then_some(StaticRefresh::Recovered)
}

/// Retires the encoder for a new display/visibility epoch while keeping the
/// per-stream publish clock: `ts` stays continuous across pause, display switch
/// and encoder recreation, so the client's delay estimator never sees the
/// timeline restart (a reset reads as a huge negative/positive delay jump).
fn reset_video_state(shared: &Shared, state: &mut H264State) {
    retire_encoder(shared, state);
    let started = state.started;
    *state = H264State::default();
    state.started = started;
}

impl H264State {
    fn take_static_frame(
        &mut self,
        reason: Option<StaticRefresh>,
    ) -> Option<(StaticRefresh, CapturedFrame)> {
        // Keep the buffer across empty ticks until the settle delay has elapsed.
        let reason = reason?;
        Some((reason, self.still_frame.take()?))
    }
}

#[derive(Default)]
struct H264State {
    encoder: Option<H264Encoder>,
    /// Cheap change detection: `(width, height, fingerprint)`. A full RGBA
    /// copy per frame (~8 MiB at 1080p, 30 fps) is never retained.
    last_frame: Option<(u32, u32, u64)>,
    /// The most recent picture, exactly one buffer: a static desktop delivers
    /// no new SCK sample, so this is what answers a forced repair and the
    /// rate-limited clarity refresh. Replaced on every tick and dropped on
    /// retire/recreate, so a superseded display/visibility epoch never reuses it.
    still_frame: Option<CapturedFrame>,
    /// Timestamp of the last static re-encode. Repairs are never limited by it;
    /// refine/recovered refreshes wait `STATIC_REFRESH_MIN_INTERVAL` so an
    /// intermittently updating screen cannot pump boost frames.
    last_static_refresh: Option<Instant>,
    last_motion_at: Option<Instant>,
    last_encoded_bitrate_kbps: u32,
    still_refined: bool,
    /// Lowest bitrate observed when a frame was encoded below
    /// `CLARITY_TROUGH_THRESHOLD_KBPS`; cleared after a clarity refresh or IDR.
    degraded_trough_kbps: Option<u32>,
    /// Timestamp of the last automatic post-trough clarity refresh.
    last_clarity_refresh: Option<Instant>,
    /// Set after a dropped frame or queue overflow: the next frame must be an IDR.
    force_keyframe: bool,
    /// Effective bitrate after oversize/encode-failure step-downs.
    bitrate_kbps: Option<u32>,
    /// Bitrate last requested by `reconfigure`; a change resets step-down state
    /// so an explicit new target is not masked by an earlier failure.
    configured_bitrate_kbps: Option<u32>,
    /// Bitrate last applied to the live encoder, used to avoid redundant
    /// `VTSessionSetProperty` calls on every tick.
    applied_bitrate_kbps: Option<u32>,
    /// Frame rate last applied to the live encoder, so a changed clarity budget
    /// updates VideoToolbox once and an unchanged one never touches the session.
    applied_fps: Option<u32>,
    /// Consecutive encode failures; a fresh encoder gets three attempts.
    encode_failures: u32,
    /// Codec the live encoder was created for; a HEVC/H.264 switch recreates it.
    configured_codec: Option<VideoCodec>,
    /// Active encoder session id; events from older sessions are discarded.
    session_id: Option<u64>,
    /// Pending per-submission bookkeeping keyed by encoder submission id.
    pending_video: std::collections::HashMap<u64, PendingVideo>,
    /// Monotonic id handed to each async encoder submission.
    next_submission_id: u64,
    /// Stream start, for the per-stream publish timestamp in the frame header.
    started: Option<Instant>,
}

/// 64-bit fingerprint of one canvas. Hashing costs one pass with no
/// allocation; a collision would at worst skip one tick until the periodic IDR.
fn frame_fingerprint(width: u32, height: u32, image: &RgbaImage) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    width.hash(&mut hasher);
    height.hash(&mut hasher);
    image.as_raw().hash(&mut hasher);
    hasher.finish()
}

/// Recovers from a failed/oversize encode: drop the session, demand an IDR on
/// the next tick (even when the canvas did not change) and halve the bitrate.
/// Returns an error after three consecutive failures so a permanently broken
/// encoder still terminates the stream instead of spinning forever.
fn recover_from_encode_failure(
    state: &mut H264State,
    configured_bitrate_kbps: u32,
) -> Result<(), ScreenError> {
    state.encoder = None;
    state.applied_bitrate_kbps = None;
    state.applied_fps = None;
    state.session_id = None;
    state.pending_video.clear();
    state.force_keyframe = true;
    state.encode_failures = state.encode_failures.saturating_add(1);
    let current = state.bitrate_kbps.unwrap_or(configured_bitrate_kbps);
    state.bitrate_kbps = Some((current / 2).max(codec::MIN_BITRATE_KBPS));
    if state.encode_failures >= 3 {
        return Err(capture_error("h264 encoding failed"));
    }
    Ok(())
}

/// `recover_from_encode_failure` plus the session-wide LTR reset: the encoder
/// is dropped, so every token it issued is void (RV-004).
fn recover_from_encode_failure_clearing_ltr(
    shared: &Shared,
    state: &mut H264State,
    configured_bitrate_kbps: u32,
) -> Result<(), ScreenError> {
    shared.clear_ltr("encode_failure");
    shared.lock().encoder_ltr_enabled = false;
    recover_from_encode_failure(state, configured_bitrate_kbps)
}

#[derive(Debug, PartialEq, Eq)]
enum H264Publish {
    Sent,
    /// The queue overflowed and this delta lost its baseline: wait for an IDR.
    DroppedNeedsKeyframe,
    /// A display switch or stop superseded this frame.
    Stale,
}

/// Single producer only, like `publish_frame`. On overflow the whole backlog is
/// discarded; a delta frame is never published after its baseline was dropped.
fn publish_h264_packet(
    shared: &Shared,
    stamp: (u64, u64),
    keyframe: bool,
    packet: Vec<u8>,
) -> Result<H264Publish, ScreenError> {
    let mut state = shared.lock();
    if !state.admits(stamp) {
        return Ok(H264Publish::Stale);
    }
    let overflow = state.queue.len() >= shared.capacity;
    if overflow {
        // Frames, not events: every cleared frame consumed a `seq`, so the
        // client reports its gap. Counting frames lets the capture path both
        // measure drop density and excuse exactly those gaps from the report.
        let cleared = state.queue.len() as u32;
        state.queue.clear();
        // Host-side backpressure feeds the closed-loop ABR controller.
        state.queue_drops = state.queue_drops.saturating_add(cleared.max(1));
        state.loss_permille = state.loss_permille.max(20);
        if !keyframe {
            return Ok(H264Publish::DroppedNeedsKeyframe);
        }
    }
    state.queue.push_back(StreamEvent::Frame(packet));
    shared.changed.notify_all();
    shared.ready.notify_one();
    Ok(H264Publish::Sent)
}

/// One frame's pixel source for the video encoder.
enum FrameInput<'a> {
    Rgba(&'a RgbaImage),
    #[cfg(target_os = "macos")]
    Pixel(&'a sck::CapturedBuffer),
}

impl FrameInput<'_> {
    fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Rgba(image) => image.dimensions(),
            #[cfg(target_os = "macos")]
            Self::Pixel(buffer) => (buffer.width(), buffer.height()),
        }
    }

    /// Capture display time in nanoseconds (zero for CPU captures).
    fn display_time_ns(&self) -> u64 {
        match self {
            Self::Rgba(_) => 0,
            #[cfg(target_os = "macos")]
            Self::Pixel(buffer) => buffer.display_time_ns(),
        }
    }

    /// Zero-copy pixel-buffer input skips the identical-canvas check (the
    /// hardware stream already only emits on change).
    fn rgba(&self) -> Option<&RgbaImage> {
        match self {
            Self::Rgba(image) => Some(image),
            #[cfg(target_os = "macos")]
            Self::Pixel(_) => None,
        }
    }
}

/// Bookkeeping captured when a frame is submitted to the async encoder.
struct PendingVideo {
    is_still_refine: bool,
    clarity_refresh_trough: Option<u32>,
    encode_bitrate: u32,
    previous_bitrate_kbps: u32,
    encode_force_keyframe: bool,
    encode_force_ltr_refresh: bool,
    now: Instant,
    /// `(generation, visibility_epoch)` the frame was submitted under.
    stamp: (u64, u64),
}

impl PendingVideo {
    /// A frame is publishable only while the stream still admits the stamp it
    /// was submitted under; anything older belongs to a picture the client
    /// already moved past (pause, display switch, keyframe request).
    fn admits(&self, stamp: (u64, u64)) -> bool {
        self.stamp == stamp
    }
}

/// Flushes and discards an encoder session (reconfigure, display switch,
/// visibility change). Its in-flight frames belong to the old session and
/// must never be published against the new geometry/display.
fn retire_encoder(shared: &Shared, state: &mut H264State) {
    if let Some(mut encoder) = state.encoder.take() {
        if let Err(error) = encoder.flush() {
            log::warn!("desktop_video_flush_failed reason={}", error.reason());
        }
        let discarded = encoder.drain_encoded().len();
        if discarded > 0 {
            log::info!(
                "operation=desktop_video_discard_stale session_id={} frames={discarded}",
                encoder.session_id()
            );
        }
        if encoder.take_overflow() {
            log::warn!("desktop_video_channel_overflow stage=retire");
        }
    }
    state.pending_video.clear();
    state.session_id = None;
    state.applied_bitrate_kbps = None;
    state.applied_fps = None;
    shared.lock().encoder_ltr_enabled = false;
}

/// Validates geometry, manages encoder lifecycle/bitrate, and submits one
/// frame to the asynchronous pipeline. Returns true when the frame was handed
/// to VideoToolbox; completed frames are published by `collect_video`.
#[allow(clippy::too_many_arguments)]
fn submit_video(
    shared: &Shared,
    display: &str,
    stamp: (u64, u64),
    input: FrameInput<'_>,
    requested_keyframe: bool,
    requested_ltr_refresh: bool,
    state: &mut H264State,
    bitrate_kbps: u32,
    fps: u32,
    codec: VideoCodec,
    is_still_refine: bool,
    clarity_refresh_trough: Option<u32>,
    waker: Option<&Arc<dyn Fn() + Send + Sync>>,
) -> Result<bool, ScreenError> {
    let (width, height) = input.dimensions();
    if width == 0
        || height == 0
        || width > codec::MAX_DIMENSION
        || height > codec::MAX_DIMENSION
        || u64::from(width) * u64::from(height) > codec::MAX_PIXELS
        || display.trim().is_empty()
        || display.len() > 256
    {
        return Err(capture_error("invalid capture dimensions or display id"));
    }
    let (even_width, even_height) = (h264::even_dimension(width), h264::even_dimension(height));
    if !h264::can_encode(even_width, even_height) {
        return Err(capture_error("capture too small for video"));
    }
    let mut force_keyframe = requested_keyframe || state.force_keyframe;
    let force_ltr_refresh = requested_ltr_refresh && !force_keyframe;

    let rgba_fingerprint = input
        .rgba()
        .map(|image| (width, height, frame_fingerprint(width, height, image)));
    if let Some((w, h, fingerprint)) = rgba_fingerprint {
        let unchanged =
            !force_keyframe && !force_ltr_refresh && state.last_frame == Some((w, h, fingerprint));
        if unchanged {
            return Ok(false);
        }
    }
    if is_still_refine {
        state.last_frame = None;
    }
    if state.configured_bitrate_kbps != Some(bitrate_kbps) {
        // An explicit reconfigure target resets any prior step-down so the new
        // value is actually honored by the next live encoder update.
        state.configured_bitrate_kbps = Some(bitrate_kbps);
        state.bitrate_kbps = Some(bitrate_kbps);
        state.applied_bitrate_kbps = None;
    }
    let effective_bitrate_kbps = state.bitrate_kbps.unwrap_or(bitrate_kbps);
    // A new session starts with an IDR, which also covers display switches,
    // resolution changes and codec changes (all recreate the encoder).
    let recreate = state.encoder.as_ref().map(H264Encoder::dimensions)
        != Some((even_width, even_height))
        || state.configured_codec != Some(codec)
        || state.encoder.as_ref().map(H264Encoder::session_id) != state.session_id;
    if recreate {
        // A new encoder session invalidates every token the previous one issued.
        shared.clear_ltr("encoder_recreate");
        retire_encoder(shared, state);
        state.still_frame = None;
        state.still_refined = false;
        state.degraded_trough_kbps = None;
        force_keyframe = true;
        match H264Encoder::new_with_codec(
            codec,
            even_width,
            even_height,
            effective_bitrate_kbps,
            fps,
        ) {
            Ok(mut encoder) => {
                if let Some(wake) = waker {
                    encoder.set_waker(Arc::clone(wake));
                }
                log::info!(
                    "desktop_video_encoder_ready codec={} width={even_width} height={even_height} \
                     bitrate_kbps={effective_bitrate_kbps} fps={fps} ltr={}",
                    codec.stream_codec().as_str(),
                    encoder.ltr_enabled()
                );
                shared.lock().encoder_ltr_enabled = encoder.ltr_enabled();
                state.session_id = Some(encoder.session_id());
                state.encoder = Some(encoder);
                state.configured_codec = Some(codec);
                // The freshly created session already carries this bitrate and frame rate.
                state.applied_bitrate_kbps = Some(effective_bitrate_kbps);
                state.applied_fps = Some(fps);
            }
            Err(error) => {
                log::warn!("desktop_video_encoder_failed reason={}", error.reason());
                return Err(capture_error("video encoder unavailable"));
            }
        }
    }
    // Dynamic frame rate: the clarity budget follows the effective bitrate, so
    // the live session's frame rate is updated in place (idempotent on the
    // encoder side) and an unchanged value never touches VideoToolbox.
    if state.applied_fps != Some(fps) {
        if let Some(encoder) = state.encoder.as_mut() {
            match encoder.set_fps(fps) {
                Ok(()) => state.applied_fps = Some(fps),
                Err(error) => {
                    log::warn!("desktop_video_set_fps_failed reason={}", error.reason());
                }
            }
        }
    }
    // Hot bitrate change: VideoToolbox accepts a live AverageBitRate update on
    // an existing session (and DataRateLimits is refreshed with it).
    if state.applied_bitrate_kbps != Some(effective_bitrate_kbps) {
        if let Some(encoder) = state.encoder.as_mut() {
            match encoder.set_bitrate(effective_bitrate_kbps) {
                Ok(()) => state.applied_bitrate_kbps = Some(effective_bitrate_kbps),
                Err(error) => {
                    log::warn!("desktop_video_set_bitrate_failed reason={}", error.reason());
                }
            }
        }
    }
    // Cumulative acknowledged LTR set, attached to every frame (RV-006).
    let acked = shared.acked_ltr_tokens();
    let submission_id = state.next_submission_id;
    state.next_submission_id = state.next_submission_id.wrapping_add(1);
    let display_time_ns = input.display_time_ns();
    let previous_bitrate_kbps = state.last_encoded_bitrate_kbps;
    let encode_result = match (state.encoder.as_mut(), &input) {
        (Some(encoder), FrameInput::Rgba(image)) => encoder.submit_rgba(
            image,
            force_keyframe,
            force_ltr_refresh,
            &acked,
            display_time_ns,
            submission_id,
        ),
        #[cfg(target_os = "macos")]
        (Some(encoder), FrameInput::Pixel(buffer)) => encoder.submit_pixel_buffer(
            buffer.as_ptr(),
            force_keyframe,
            force_ltr_refresh,
            &acked,
            display_time_ns,
            submission_id,
        ),
        (None, _) => return Err(capture_error("video encoder unavailable")),
    };
    if let Err(error) = encode_result {
        log::warn!("desktop_video_encode_failed reason={}", error.reason());
        // Retry the same canvas as a smaller IDR on the next tick.
        recover_from_encode_failure_clearing_ltr(shared, state, bitrate_kbps)?;
        return Ok(false);
    }
    if force_keyframe {
        // Clear pending IDR immediately on submission so back-to-back async
        // ticks do not emit redundant IDRs while the first one is encoding.
        state.force_keyframe = false;
    }
    state.pending_video.insert(
        submission_id,
        PendingVideo {
            is_still_refine,
            clarity_refresh_trough,
            encode_bitrate: bitrate_kbps,
            previous_bitrate_kbps,
            encode_force_keyframe: force_keyframe,
            encode_force_ltr_refresh: force_ltr_refresh,
            now: Instant::now(),
            stamp,
        },
    );
    if let Some((w, h, fingerprint)) = rgba_fingerprint {
        state.last_frame = Some((w, h, fingerprint));
    }
    Ok(true)
}

/// Drains completed frames from the async encoder and publishes them in order.
/// Returns how many frames were published this call.
fn collect_video(
    shared: &Shared,
    stamp: (u64, u64),
    display: &str,
    seq: &mut u64,
    state: &mut H264State,
    configured_bitrate_kbps: u32,
) -> Result<u64, ScreenError> {
    let (events, overflow) = match state.encoder.as_mut() {
        Some(encoder) => {
            let overflow = encoder.take_overflow();
            (encoder.drain_encoded(), overflow)
        }
        None => return Ok(0),
    };
    if overflow {
        // A frame was dropped on the callback side: the reference chain is
        // broken, so demand a keyframe and reset LTR bookkeeping.
        shared.clear_ltr("encoder_overflow");
        state.force_keyframe = true;
    }
    let current_session = state.session_id;
    let mut published = 0u64;
    let mut stale_frames = 0u64;
    let mut failure = None;
    for event in events {
        match event {
            Ok(submitted) => {
                let meta = state.pending_video.remove(&submitted.submission_id);
                // Frames from a superseded encoder session are discarded, and
                // so is anything submitted under an older generation or
                // visibility epoch: the old picture must never be published
                // with the new stamp (stale pollution after a pause, a display
                // switch or a keyframe request).
                let stale = Some(submitted.session_id) != current_session
                    || state.encoder.as_ref().map(H264Encoder::session_id) != current_session
                    || !meta.as_ref().is_some_and(|meta| meta.admits(stamp));
                if stale {
                    stale_frames = stale_frames.saturating_add(1);
                    continue;
                }
                match publish_encoded_video(
                    shared,
                    stamp,
                    display,
                    seq,
                    state,
                    submitted.encoded,
                    meta.as_ref(),
                ) {
                    Ok(true) => published = published.saturating_add(1),
                    Ok(false) => {}
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            Err(error) => {
                log::warn!("desktop_video_encode_failed reason={}", error.reason());
                if let Err(stream_error) =
                    recover_from_encode_failure_clearing_ltr(shared, state, configured_bitrate_kbps)
                {
                    failure = Some(stream_error);
                }
                // The encoder session is gone; remaining events belong to it.
                break;
            }
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    if stale_frames > 0 {
        log::info!(
            "operation=desktop_video_discard_stale_stamp frames={stale_frames} generation={} visibility={}",
            stamp.0,
            stamp.1
        );
    }
    Ok(published)
}

/// Frames one encoded access unit into the frozen wire header and publishes it
/// under the same bounded-queue and keyframe rules as the synchronous path.
#[allow(clippy::too_many_arguments)]
fn publish_encoded_video(
    shared: &Shared,
    stamp: (u64, u64),
    display: &str,
    seq: &mut u64,
    state: &mut H264State,
    encoded: h264::EncodedH264,
    meta: Option<&PendingVideo>,
) -> Result<bool, ScreenError> {
    let (frame_type, ps) = match encoded.codec {
        VideoCodec::H264 => (
            H264FrameType::H264,
            if encoded.keyframe {
                vec![encoded.sps.len() as u32, encoded.pps.len() as u32]
            } else {
                Vec::new()
            },
        ),
        VideoCodec::Hevc => (
            H264FrameType::Hevc,
            if encoded.keyframe {
                vec![
                    encoded.vps.len() as u32,
                    encoded.sps.len() as u32,
                    encoded.pps.len() as u32,
                ]
            } else {
                Vec::new()
            },
        ),
    };
    // Per-stream publish timestamp: milliseconds since the first encoded
    // frame, monotonic within a session (resets on a new stream).
    let started = *state.started.get_or_insert_with(Instant::now);
    let ts_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let published_seq = *seq;
    let header = H264Header {
        r#type: frame_type,
        display: display.to_owned(),
        seq: published_seq,
        w: encoded.width,
        h: encoded.height,
        key: encoded.keyframe,
        ps,
        len: encoded.sample.len() as u32,
        ltr: encoded.ltr_token,
        recovery: encoded.recovery.then_some(true),
        ts: Some(ts_ms),
    };
    let packet = match codec::encode_h264_frame(&H264Frame {
        header,
        payload: encoded.payload(),
    }) {
        Ok(packet) => packet,
        Err(error) => {
            // Oversized or rejected framing: never a silent drop.
            log::warn!("desktop_video_packet_rejected reason={error}");
            let configured_bitrate = state
                .configured_bitrate_kbps
                .unwrap_or(codec::DEFAULT_BITRATE_KBPS);
            recover_from_encode_failure_clearing_ltr(shared, state, configured_bitrate)?;
            return Ok(false);
        }
    };
    let outcome = publish_h264_packet(shared, stamp, encoded.keyframe, packet)?;
    match outcome {
        H264Publish::Sent => {
            *seq = seq
                .checked_add(1)
                .ok_or_else(|| capture_error("frame sequence exhausted"))?;
            state.force_keyframe = false;
            state.encode_failures = 0;
            if encoded.keyframe {
                // An IDR retires every earlier reference: the client's DPB no
                // longer holds the LTRs it had acknowledged (RV-004).
                shared.lock().last_keyframe_sent = Some(Instant::now());
                shared.clear_ltr("idr_published");
            } else {
                if let Some(token) = encoded.ltr_token {
                    shared.note_ltr_issued(token);
                }
                if encoded.recovery {
                    log::info!(
                        "operation=desktop_ltr_refresh_sent seq={published_seq} bytes={}",
                        encoded.sample.len()
                    );
                }
            }
            if let Some(meta) = meta {
                let now = Instant::now();
                if meta.is_still_refine {
                    log::info!(
                        "operation=desktop_still_refine seq={published_seq} from_kbps={} boost_kbps={} keyframe={} ltr_refresh={}",
                        meta.previous_bitrate_kbps,
                        meta.encode_bitrate,
                        meta.encode_force_keyframe,
                        meta.encode_force_ltr_refresh
                    );
                    state.still_refined = true;
                    state.last_encoded_bitrate_kbps = meta.encode_bitrate;
                    if meta.encode_force_keyframe || meta.encode_force_ltr_refresh {
                        state.degraded_trough_kbps = None;
                        state.last_clarity_refresh = Some(now);
                    }
                } else {
                    if let Some(trough) = meta.clarity_refresh_trough {
                        log::info!(
                            "operation=desktop_clarity_refresh trough_kbps={trough} recovered_kbps={} keyframe={} ltr_refresh={}",
                            meta.encode_bitrate,
                            meta.encode_force_keyframe,
                            meta.encode_force_ltr_refresh
                        );
                        state.degraded_trough_kbps = None;
                        state.last_clarity_refresh = Some(now);
                    } else if meta.encode_bitrate < CLARITY_TROUGH_THRESHOLD_KBPS {
                        state.degraded_trough_kbps = Some(
                            state
                                .degraded_trough_kbps
                                .map_or(meta.encode_bitrate, |prev| prev.min(meta.encode_bitrate)),
                        );
                    }
                    state.last_motion_at = Some(meta.now);
                    state.last_encoded_bitrate_kbps = meta.encode_bitrate;
                    state.still_refined = false;
                }
            }
            Ok(true)
        }
        H264Publish::DroppedNeedsKeyframe => {
            // The dropped frame's baseline is gone: the next frame must be an
            // IDR, so the acknowledged set is void too.
            shared.clear_ltr("queue_overflow");
            state.force_keyframe = true;
            Ok(false)
        }
        H264Publish::Stale => Ok(false),
    }
}

/// One video tick (H.264 or HEVC): skip unchanged RGBA frames, encode (zero-copy
/// for ScreenCaptureKit buffers), then publish under the same bounded-queue and
/// keyframe rules as the JPEG path.
///
/// Synchronous test helper: the live capture loop uses `collect_video` and
/// `submit_video` directly so capture(N+1) overlaps encode(N).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn capture_video(
    shared: &Shared,
    stamp: (u64, u64),
    display: &str,
    seq: u64,
    input: FrameInput<'_>,
    requested_keyframe: bool,
    requested_ltr_refresh: bool,
    state: &mut H264State,
    bitrate_kbps: u32,
    fps: u32,
    codec: VideoCodec,
) -> Result<bool, ScreenError> {
    let (width, height) = input.dimensions();
    if width == 0
        || height == 0
        || width > codec::MAX_DIMENSION
        || height > codec::MAX_DIMENSION
        || u64::from(width) * u64::from(height) > codec::MAX_PIXELS
        || display.trim().is_empty()
        || display.len() > 256
    {
        return Err(capture_error("invalid capture dimensions or display id"));
    }
    let (even_width, even_height) = (h264::even_dimension(width), h264::even_dimension(height));
    if !h264::can_encode(even_width, even_height) {
        return Err(capture_error("capture too small for video"));
    }
    let mut force_keyframe = requested_keyframe || state.force_keyframe;
    // An IDR pending on the same tick wins over a refresh (RV-014): the IDR
    // invalidates every acknowledged LTR, so the refresh is dropped here and
    // the acknowledged set is cleared when the IDR is published.
    let force_ltr_refresh = requested_ltr_refresh && !force_keyframe;
    // Unchanged screen: the client already holds a decodable frame. A forced
    // keyframe (including retry after an encode failure) or a pending LTR
    // refresh always re-encodes, even on a static canvas (RV-007).
    if let Some(image) = input.rgba() {
        let unchanged = !force_keyframe
            && !force_ltr_refresh
            && state.last_frame.is_some_and(|(w, h, fingerprint)| {
                w == width && h == height && fingerprint == frame_fingerprint(width, height, image)
            });
        if unchanged {
            return Ok(false);
        }
    }
    if state.configured_bitrate_kbps != Some(bitrate_kbps) {
        // An explicit reconfigure target resets any prior step-down so the new
        // value is actually honored by the next live encoder update.
        state.configured_bitrate_kbps = Some(bitrate_kbps);
        state.bitrate_kbps = Some(bitrate_kbps);
        state.applied_bitrate_kbps = None;
    }
    let effective_bitrate_kbps = state.bitrate_kbps.unwrap_or(bitrate_kbps);
    // A new session starts with an IDR, which also covers display switches,
    // resolution changes and codec changes (all recreate the encoder).
    let recreate = state.encoder.as_ref().map(H264Encoder::dimensions)
        != Some((even_width, even_height))
        || state.configured_codec != Some(codec);
    if recreate {
        // A new encoder session invalidates every token the previous one issued.
        shared.clear_ltr("encoder_recreate");
        state.encoder = None;
        state.still_frame = None;
        state.still_refined = false;
        state.degraded_trough_kbps = None;
        force_keyframe = true;
        match H264Encoder::new_with_codec(
            codec,
            even_width,
            even_height,
            effective_bitrate_kbps,
            fps,
        ) {
            Ok(encoder) => {
                log::info!(
                    "desktop_video_encoder_ready codec={} width={even_width} height={even_height} \
                     bitrate_kbps={effective_bitrate_kbps} fps={fps} ltr={}",
                    codec.stream_codec().as_str(),
                    encoder.ltr_enabled()
                );
                shared.lock().encoder_ltr_enabled = encoder.ltr_enabled();
                state.encoder = Some(encoder);
                state.configured_codec = Some(codec);
                // The freshly created session already carries this bitrate.
                state.applied_bitrate_kbps = Some(effective_bitrate_kbps);
            }
            Err(error) => {
                log::warn!("desktop_video_encoder_failed reason={}", error.reason());
                return Err(capture_error("video encoder unavailable"));
            }
        }
    }
    // Hot bitrate change: VideoToolbox accepts a live AverageBitRate update on
    // an existing session (and DataRateLimits is refreshed with it).
    if state.applied_bitrate_kbps != Some(effective_bitrate_kbps) {
        if let Some(encoder) = state.encoder.as_mut() {
            match encoder.set_bitrate(effective_bitrate_kbps) {
                Ok(()) => state.applied_bitrate_kbps = Some(effective_bitrate_kbps),
                Err(error) => {
                    log::warn!("desktop_video_set_bitrate_failed reason={}", error.reason());
                }
            }
        }
    }
    // Cumulative acknowledged LTR set, attached to every frame (RV-006).
    let acked = shared.acked_ltr_tokens();
    let encode_result = match (state.encoder.as_mut(), &input) {
        (Some(encoder), FrameInput::Rgba(image)) => {
            encoder.encode(image, force_keyframe, force_ltr_refresh, &acked)
        }
        #[cfg(target_os = "macos")]
        (Some(encoder), FrameInput::Pixel(buffer)) => {
            encoder.encode_pixel_buffer(buffer.as_ptr(), force_keyframe, force_ltr_refresh, &acked)
        }
        (None, _) => return Err(capture_error("video encoder unavailable")),
    };
    let encoded = match encode_result {
        Ok(Some(encoded)) => {
            state.encode_failures = 0;
            encoded
        }
        Ok(None) => return Ok(false),
        Err(error) => {
            log::warn!("desktop_video_encode_failed reason={}", error.reason());
            // Retry the same canvas as a smaller IDR on the next tick.
            recover_from_encode_failure_clearing_ltr(shared, state, bitrate_kbps)?;
            return Ok(false);
        }
    };
    let (frame_type, ps) = match encoded.codec {
        VideoCodec::H264 => (
            H264FrameType::H264,
            if encoded.keyframe {
                vec![encoded.sps.len() as u32, encoded.pps.len() as u32]
            } else {
                Vec::new()
            },
        ),
        VideoCodec::Hevc => (
            H264FrameType::Hevc,
            if encoded.keyframe {
                vec![
                    encoded.vps.len() as u32,
                    encoded.sps.len() as u32,
                    encoded.pps.len() as u32,
                ]
            } else {
                Vec::new()
            },
        ),
    };
    // Per-stream publish timestamp: milliseconds since the first encoded
    // frame, monotonic within a session (resets on a new stream).
    let started = *state.started.get_or_insert_with(Instant::now);
    let ts_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let header = H264Header {
        r#type: frame_type,
        display: display.to_owned(),
        seq,
        w: encoded.width,
        h: encoded.height,
        key: encoded.keyframe,
        ps,
        len: encoded.sample.len() as u32,
        ltr: encoded.ltr_token,
        recovery: encoded.recovery.then_some(true),
        ts: Some(ts_ms),
    };
    let packet = match codec::encode_h264_frame(&H264Frame {
        header,
        payload: encoded.payload(),
    }) {
        Ok(packet) => packet,
        Err(error) => {
            // Oversized or rejected framing: never a silent drop.
            log::warn!("desktop_video_packet_rejected reason={error}");
            recover_from_encode_failure_clearing_ltr(shared, state, bitrate_kbps)?;
            return Ok(false);
        }
    };
    let outcome = publish_h264_packet(shared, stamp, encoded.keyframe, packet)?;
    if let Some(image) = input.rgba() {
        state.last_frame = Some((width, height, frame_fingerprint(width, height, image)));
    }
    match outcome {
        H264Publish::Sent => {
            state.force_keyframe = false;
            if encoded.keyframe {
                // An IDR retires every earlier reference: the client's DPB no
                // longer holds the LTRs it had acknowledged (RV-004).
                shared.lock().last_keyframe_sent = Some(Instant::now());
                shared.clear_ltr("idr_published");
            } else {
                if let Some(token) = encoded.ltr_token {
                    shared.note_ltr_issued(token);
                }
                if encoded.recovery {
                    log::info!(
                        "operation=desktop_ltr_refresh_sent seq={seq} bytes={}",
                        encoded.sample.len()
                    );
                }
            }
            Ok(true)
        }
        H264Publish::DroppedNeedsKeyframe => {
            // The dropped frame's baseline is gone: the next frame must be an
            // IDR, so the acknowledged set is void too.
            shared.clear_ltr("queue_overflow");
            state.force_keyframe = true;
            Ok(false)
        }
        H264Publish::Stale => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    fn canvas() -> RgbaImage {
        RgbaImage::from_pixel(256, 256, Rgba([0, 0, 0, 255]))
    }

    fn paint(image: &mut RgbaImage, x: u32, y: u32, color: [u8; 4]) {
        for dy in 0..128 {
            for dx in 0..128 {
                image.put_pixel(x + dx, y + dy, Rgba(color));
            }
        }
    }

    fn event_frame(event: StreamEvent) -> Frame {
        match event {
            StreamEvent::Frame(packet) => codec::decode_frame(&packet).unwrap(),
            StreamEvent::Error(error) => panic!("unexpected stream error: {error:?}"),
        }
    }

    /// Exercise the actual wire packets, not just the requested size or meta.
    /// Default to synthetic pixels; SE_TEST_LIVE_SCK=1 requires an unlocked
    /// desktop with Screen Recording permission. Never persist frame data.
    #[cfg(target_os = "macos")]
    #[test]
    fn hevc_quality_tiers_and_resume() {
        let live = std::env::var("SE_TEST_LIVE_SCK").as_deref() == Ok("1");
        let (display, width, height) = if live {
            let main = crate::screen::list_displays()
                .unwrap()
                .into_iter()
                .find(|display| display.is_primary)
                .unwrap();
            (main.id, main.pixel_width, main.pixel_height)
        } else {
            ("test".into(), 3456, 2234)
        };
        for (max_width, bitrate_kbps, reference) in [
            (1920, 5000, (1920, 1240)),
            (2560, 10000, (2560, 1654)),
            (3456, 18000, (3456, 2234)),
            (3840, 28000, (3456, 2234)),
        ] {
            let expected = sck::target_size(width, height, max_width).unwrap();
            let config = StreamConfig {
                display: display.clone(),
                fps: 60,
                max_width,
                bitrate_kbps,
                codec: StreamCodec::Hevc,
                ..Default::default()
            };
            let (mut session, rx) = if live {
                StreamSession::start(config).unwrap()
            } else {
                assert_eq!(expected, reference);
                StreamSession::start_with_capture(config, move |_, cap| {
                    assert_eq!(cap, max_width);
                    Ok(RgbaImage::new(reference.0, reference.1))
                })
                .unwrap()
            };
            assert_eq!(session.cursor_hidden(), live);
            if !live && !h264::available_hevc() {
                assert_eq!(session.codec(), StreamCodec::Jpeg);
                let frame = event_frame(rx.recv_timeout(Duration::from_secs(8)).unwrap());
                assert_eq!((frame.header.w, frame.header.h), reference);
                session.stop();
                continue;
            }
            assert_eq!(session.codec(), StreamCodec::Hevc);
            session.set_client_features(true, true);
            let next_key = || {
                let packet = match rx.recv_timeout(Duration::from_secs(8)).unwrap() {
                    StreamEvent::Frame(packet) => packet,
                    StreamEvent::Error(e) => panic!("capture failed: {}", e.code()),
                };
                assert_eq!(
                    codec::packet_codec(&packet).unwrap(),
                    Some(StreamCodec::Hevc)
                );
                let header = codec::decode_h264_frame(&packet).unwrap().header;
                assert!(header.key);
                assert_eq!((header.w, header.h), expected);
                header.ts.unwrap()
            };
            let mut ts = next_key();
            for _ in 0..3 {
                session.set_paused(true);
                thread::sleep(Duration::from_millis(300));
                session.set_paused(false);
                let resumed = next_key();
                assert!(resumed >= ts + 300, "publish clock lost the pause");
                ts = resumed;
            }
            session.stop();
            println!(
                "HEVC live={live} cap={max_width} actual={}x{} resumes=3",
                expected.0, expected.1
            );
        }
    }

    #[test]
    fn rapid_visibility_change_discards_blocked_capture_and_starts_with_new_key() {
        let (entered, blocked) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let mut first = true;
        let (session, receiver) = StreamSession::start_with_capture(
            StreamConfig {
                display: "test".into(),
                ..Default::default()
            },
            move |_, _| {
                let size = if std::mem::take(&mut first) {
                    entered.send(()).unwrap();
                    resume.recv_timeout(Duration::from_secs(2)).unwrap();
                    16
                } else {
                    32
                };
                Ok(RgbaImage::from_pixel(
                    size,
                    size,
                    image::Rgba([0, 0, 0, 255]),
                ))
            },
        )
        .unwrap();
        blocked.recv_timeout(Duration::from_secs(2)).unwrap();
        session.set_paused(true);
        session.set_paused(false);
        release.send(()).unwrap();
        let frame = event_frame(receiver.recv_timeout(Duration::from_secs(2)).unwrap());
        assert_eq!(frame.header.r#type, FrameType::Key);
        assert_eq!(
            frame.header.w, 32,
            "the 16px frame finished after the hide/show and must not publish"
        );
        assert_eq!(session.shared.lock().generation, 0);
    }

    #[test]
    fn audio_opt_out_fences_queued_and_deferred_epochs_even_after_reenable() {
        use crate::remote::desktop::{DesktopService, DesktopSettingsUpdate};
        let service = DesktopService::for_tests(true, true);
        let opt_in = |allowed| {
            service
                .update_settings(DesktopSettingsUpdate {
                    allow_audio: Some(allowed),
                    ..Default::default()
                })
                .unwrap()
        };
        opt_in(true);
        let grant = service.audio_consent().unwrap();
        let shared = shared(2);
        let active = {
            let mut state = shared.lock();
            state.audio_grant = Some(grant.clone());
            state.restart_audio();
            state.audio_status = AudioStatus::Active;
            state.audio_epoch
        };
        shared.stamp_audio(active, 1, false, vec![1]);
        assert_eq!(shared.lock().audio_queue.len(), 1);
        opt_in(false);
        opt_in(true);
        assert!(
            !grant.is_current(),
            "deferred Start must not consume an invalidated grant"
        );
        assert_eq!(
            grant.while_current(|| panic!("revoked audio reached transmit")),
            None::<()>
        );
        shared.stamp_audio(active, 2, false, vec![2]);
        assert!(shared.take_audio().is_empty());
    }

    #[test]
    fn audio_with_non_native_capture_never_reports_enabled() {
        use crate::remote::desktop::{DesktopService, DesktopSettingsUpdate};
        let service = DesktopService::for_tests(true, true);
        service
            .update_settings(DesktopSettingsUpdate {
                allow_audio: Some(true),
                ..Default::default()
            })
            .unwrap();
        let (session, receiver) = StreamSession::start_with_capture(
            StreamConfig {
                display: "test".into(),
                ..Default::default()
            },
            |_, _| Ok(RgbaImage::from_pixel(32, 32, image::Rgba([1, 2, 3, 255]))),
        )
        .unwrap();
        session.set_audio_grant(service.audio_consent());
        let deadline = Instant::now() + Duration::from_secs(2);
        while session.audio_status().1 == AudioStatus::Pending && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(session.audio_status().1, AudioStatus::Unavailable);
        let epoch = session.audio_status().0;
        session.set_paused(true);
        session.set_paused(false);
        assert_ne!(session.audio_status().0, epoch);
        assert_ne!(session.audio_status().1, AudioStatus::Active);
        assert!(receiver.take_audio().is_empty());
    }

    #[test]
    fn pause_keeps_capture_generation_and_resume_publishes_keyframe() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        let (session, rx) = StreamSession::start_with_capture(
            StreamConfig {
                display: "1".into(),
                ..Default::default()
            },
            move |_, _| {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(RgbaImage::new(64, 64))
            },
        )
        .unwrap();
        assert_eq!(
            event_frame(rx.recv_timeout(Duration::from_secs(2)).unwrap())
                .header
                .r#type,
            FrameType::Key
        );
        let generation = session.shared.lock().generation;
        session.set_paused(true);
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(300)),
            Err(RecvTimeoutError::Timeout)
        ));
        let paused = calls.load(Ordering::SeqCst);
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(300)),
            Err(RecvTimeoutError::Timeout)
        ));
        assert_eq!(calls.load(Ordering::SeqCst), paused);
        session.set_paused(false);
        assert_eq!(
            event_frame(rx.recv_timeout(Duration::from_secs(2)).unwrap())
                .header
                .r#type,
            FrameType::Key
        );
        assert_eq!(session.shared.lock().generation, generation);
    }

    fn shared(capacity: usize) -> Shared {
        Shared {
            state: Mutex::new(State {
                queue: VecDeque::new(),
                display: "1".into(),
                generation: 0,
                display_epoch: 0,
                force_keyframe: false,
                paused: false,
                visibility_epoch: 0,
                stopped: false,
                closed: false,
                receiver_alive: true,
                coalesced_keyframes: 0,
                last_keyframe_request: None,
                last_keyframe_sent: None,
                fps: 3,
                max_width: 1920,
                quality: 75,
                bitrate_kbps: codec::DEFAULT_BITRATE_KBPS,
                pending_bitrate_cap: None,
                pending_stats: None,
                queue_drops: 0,
                loss_permille: 0,
                force_ltr_refresh: false,
                ltr_issued: VecDeque::new(),
                ltr_acked: Vec::new(),
                client_ltr: false,
                client_delay_abr: false,
                encoder_ltr_enabled: false,
                audio_grant: None,
                audio_status: AudioStatus::Off,
                audio_epoch: 0,
                audio_seq: 0,
                audio_queue: VecDeque::new(),
                audio_dropped: 0,
            }),
            changed: Condvar::new(),
            ready: Arc::new(tokio::sync::Notify::new()),
            capacity,
            keyframe_coalesce_window: Duration::from_millis(250),
        }
    }

    fn session_over(shared: Arc<Shared>) -> StreamSession {
        session_over_codec(shared, StreamCodec::Jpeg)
    }

    fn session_over_codec(shared: Arc<Shared>, codec: StreamCodec) -> StreamSession {
        StreamSession {
            shared,
            worker: None,
            codec,
            cursor_hidden: false,
        }
    }

    #[test]
    fn reconfigure_clamps_settings_and_forces_an_idr_on_geometry_change() {
        let state = Arc::new(shared(2));
        let session = session_over(state.clone());
        assert_eq!(
            session.settings(),
            StreamSettings {
                fps: 3,
                max_width: 1920,
                quality: 75,
                bitrate_kbps: codec::DEFAULT_BITRATE_KBPS,
            }
        );
        let updated = session
            .reconfigure(Some(99), Some(9_999), Some(100), Some(0))
            .unwrap();
        // JPEG is capped at 5 fps; width at 3840; bitrate at 500 kbps.
        assert_eq!(updated.fps, 5);
        assert_eq!(updated.max_width, 3840);
        assert_eq!(updated.bitrate_kbps, 500);
        assert_eq!(updated.quality, 1);
        let state = state.lock();
        assert!(
            !state.stopped && !state.closed,
            "reconfigure must stay live"
        );
        assert_eq!(state.fps, 5);
        assert_eq!(state.max_width, 3840);
        assert_eq!(state.bitrate_kbps, 500);
        assert_eq!(state.quality, 1);
        assert!(state.force_keyframe, "geometry changes must force an IDR");
    }

    #[test]
    fn reconfigure_uses_the_h264_ceiling_and_keeps_the_generation() {
        let state = Arc::new(shared(2));
        state.lock().generation = 7;
        let session = session_over_codec(state.clone(), StreamCodec::H264);
        let updated = session
            .reconfigure(Some(120), Some(320), Some(99_000), Some(101))
            .unwrap();
        assert_eq!(updated.fps, 120, "video codecs now allow up to 120 fps");
        assert_eq!(updated.max_width, 320);
        assert_eq!(updated.bitrate_kbps, 50_000);
        assert_eq!(updated.quality, 100);
        let state = state.lock();
        assert_eq!(state.generation, 7, "reconfigure must not switch displays");
        assert!(!state.stopped && !state.closed);
        assert!(state.force_keyframe);
    }

    #[test]
    fn reconfigure_without_changes_keeps_the_current_keyframe_policy() {
        let state = Arc::new(shared(2));
        let session = session_over(state.clone());
        let updated = session.reconfigure(None, None, None, None).unwrap();
        assert_eq!(updated, session.settings());
        assert!(
            !state.lock().force_keyframe,
            "an empty reconfigure must not force an extra IDR"
        );
    }

    #[test]
    fn reconfigure_rejects_a_stopped_stream() {
        let state = Arc::new(shared(2));
        state.lock().stopped = true;
        let session = session_over(state);
        assert!(session.reconfigure(Some(10), None, None, None).is_err());
    }

    #[test]
    fn stopped_stream_settings_remain_readable() {
        // Reporting state must never panic or block after shutdown.
        let state = Arc::new(shared(1));
        let session = session_over(state);
        assert_eq!(session.settings().fps, 3);
    }

    #[test]
    fn no_change_produces_no_delta() {
        let mut differ = FrameDiffer::default();
        let image = canvas();
        let first = differ.diff("1", 1, &image, false).unwrap().unwrap();
        assert_eq!(first.header.r#type, FrameType::Key);
        assert_eq!(first.header.tiles.len(), 1);
        assert!(differ.diff("1", 2, &image, false).unwrap().is_none());
    }

    #[test]
    fn one_pixel_change_sends_only_one_tile() {
        let mut differ = FrameDiffer::default();
        let mut image = canvas();
        differ.diff("1", 1, &image, false).unwrap();
        image.put_pixel(200, 100, Rgba([255, 0, 0, 255]));
        let frame = differ.diff("1", 2, &image, false).unwrap().unwrap();
        assert_eq!(frame.header.r#type, FrameType::Tiles);
        assert_eq!(frame.header.tiles.len(), 1);
        let tile = &frame.header.tiles[0];
        assert_eq!((tile.x, tile.y, tile.w, tile.h), (128, 0, 128, 128));
        assert_eq!(
            codec::decode_frame(&codec::encode_frame(&frame).unwrap()).unwrap(),
            frame
        );
    }

    #[test]
    fn full_change_resize_switch_and_request_send_keyframes() {
        let mut differ = FrameDiffer::default();
        differ.diff("1", 1, &canvas(), false).unwrap();
        let image = RgbaImage::from_pixel(256, 256, Rgba([255, 255, 255, 255]));
        let full = differ.diff("1", 2, &image, false).unwrap().unwrap();
        assert_eq!(full.header.r#type, FrameType::Key);
        assert_eq!(full.header.tiles.len(), 1);
        for (display, force) in [("1", true), ("2", false)] {
            assert_eq!(
                differ
                    .diff(display, 3, &image, force)
                    .unwrap()
                    .unwrap()
                    .header
                    .r#type,
                FrameType::Key
            );
        }
        let resized = RgbaImage::from_pixel(129, 17, Rgba([0, 0, 0, 255]));
        assert_eq!(
            differ
                .diff("2", 4, &resized, false)
                .unwrap()
                .unwrap()
                .header
                .r#type,
            FrameType::Key
        );
    }

    #[test]
    fn edge_tiles_have_actual_remaining_dimensions() {
        let mut differ = FrameDiffer::default();
        let mut image = RgbaImage::from_pixel(129, 131, Rgba([0, 0, 0, 255]));
        differ.diff("1", 0, &image, false).unwrap();
        image.put_pixel(128, 130, Rgba([255, 0, 0, 255]));
        let frame = differ.diff("1", 1, &image, false).unwrap().unwrap();
        let t = &frame.header.tiles[0];
        assert_eq!((t.x, t.y, t.w, t.h), (128, 128, 1, 3));
        codec::encode_frame(&frame).unwrap();
    }

    #[test]
    fn overflow_discards_dependency_chain_and_reconstructs_latest_canvas() {
        for capacity in [1, 2] {
            let shared = shared(capacity);
            let mut differ = FrameDiffer::default();
            let mut image = canvas();
            let first = differ.diff("1", 0, &image, false).unwrap().unwrap();
            publish_frame(&shared, (0, 0), first, &image, &mut differ).unwrap();
            paint(&mut image, 0, 0, [255, 0, 0, 255]);
            let delta = differ.diff("1", 1, &image, false).unwrap().unwrap();
            assert_eq!(delta.header.r#type, FrameType::Tiles);
            publish_frame(&shared, (0, 0), delta, &image, &mut differ).unwrap();
            paint(&mut image, 128, 128, [0, 0, 255, 255]);
            let delta = differ.diff("1", 2, &image, false).unwrap().unwrap();
            publish_frame(&shared, (0, 0), delta, &image, &mut differ).unwrap();
            let mut state = shared.lock();
            assert_eq!(state.queue.len(), 1);
            let recovered = event_frame(state.queue.pop_front().unwrap());
            assert_eq!(recovered.header.r#type, FrameType::Key);
            assert_eq!(recovered.header.seq, 2);
            let decoded = image::load_from_memory(&recovered.jpeg).unwrap().to_rgb8();
            assert!(decoded.get_pixel(64, 64)[0] > 240);
            assert!(decoded.get_pixel(192, 192)[2] > 240);
        }
    }

    #[test]
    fn stale_inflight_display_frame_is_discarded() {
        let shared = shared(1);
        shared.lock().generation = 1;
        let mut differ = FrameDiffer::default();
        let image = canvas();
        let frame = differ.diff("1", 0, &image, false).unwrap().unwrap();
        publish_frame(&shared, (0, 0), frame, &image, &mut differ).unwrap();
        assert!(shared.lock().queue.is_empty());
    }

    #[test]
    fn h264_overflow_drops_deltas_until_an_idr() {
        let stream = shared(1);
        assert_eq!(
            publish_h264_packet(&stream, (0, 0), true, vec![1]).unwrap(),
            H264Publish::Sent
        );
        // Queue full: the delta's baseline would be gone, so it is dropped and
        // the backlog cleared instead of forwarding later deltas.
        assert_eq!(
            publish_h264_packet(&stream, (0, 0), false, vec![2]).unwrap(),
            H264Publish::DroppedNeedsKeyframe
        );
        assert!(stream.lock().queue.is_empty());
        // An IDR is self-contained and always recoverable, even into a full queue.
        assert_eq!(
            publish_h264_packet(&stream, (0, 0), true, vec![3]).unwrap(),
            H264Publish::Sent
        );
        assert_eq!(
            publish_h264_packet(&stream, (0, 0), true, vec![4]).unwrap(),
            H264Publish::Sent
        );
        // Frames from a superseded display generation are never published.
        assert_eq!(
            publish_h264_packet(&stream, (7, 0), true, vec![5]).unwrap(),
            H264Publish::Stale
        );
    }

    #[test]
    fn h264_unchanged_frames_and_invalid_geometry_are_skipped() {
        let stream = shared(2);
        let mut state = H264State::default();
        let image = canvas();
        // A tiny canvas has no even dimensions to encode at.
        assert!(capture_video(
            &stream,
            (0, 0),
            "1",
            0,
            FrameInput::Rgba(&RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 255]))),
            true,
            false,
            &mut state,
            4000,
            30,
            VideoCodec::H264,
        )
        .is_err());
        // Pretend a frame was already encoded and is identical: no packet.
        state.last_frame = Some((256, 256, frame_fingerprint(256, 256, &image)));
        assert!(!capture_video(
            &stream,
            (0, 0),
            "1",
            0,
            FrameInput::Rgba(&image),
            false,
            false,
            &mut state,
            4000,
            30,
            VideoCodec::H264,
        )
        .unwrap());
        assert!(stream.lock().queue.is_empty());
        let unchanged_fingerprint = frame_fingerprint(256, 256, &image);
        let mut changed = image.clone();
        changed.put_pixel(0, 0, Rgba([1, 2, 3, 4]));
        assert_ne!(
            unchanged_fingerprint,
            frame_fingerprint(256, 256, &changed),
            "a changed canvas must never look unchanged"
        );
        // Odd geometry is cropped, and h264::even_dimension is the single rule.
        assert_eq!(h264::even_dimension(1919), 1918);
        assert_eq!(h264::even_dimension(1080), 1080);
    }

    /// RV-005: a pending IDR absorbs further requests without bumping the
    /// generation, so in-flight captures stay publishable.
    #[test]
    fn keyframe_requests_are_coalesced_into_a_pending_idr() {
        let shared_state = Arc::new(shared(2));
        shared_state.lock().force_keyframe = true;
        let session = session_over(shared_state.clone());
        session.request_keyframe();
        session.request_keyframe();
        session.request_keyframe();
        let state = shared_state.lock();
        assert_eq!(state.generation, 0, "pending IDR must not be superseded");
        assert_eq!(state.coalesced_keyframes, 3);
    }

    /// RV-005: repeated requests inside the coalesce window do not starve the
    /// capture loop, so frames keep arriving.
    #[test]
    fn twenty_back_to_back_keyframe_requests_still_publish_frames() {
        let tick = Arc::new(AtomicU64::new(0));
        let counter = tick.clone();
        let config = StreamConfig {
            display: "1".into(),
            fps: 30,
            max_width: 128,
            queue_capacity: 4,
            ..StreamConfig::default()
        };
        let (mut session, receiver) = StreamSession::start_with_capture(config, move |_, _| {
            let n = counter.fetch_add(1, Ordering::SeqCst) as u8;
            Ok(RgbaImage::from_fn(128, 128, |x, y| {
                Rgba([x as u8, y as u8, n, 255])
            }))
        })
        .unwrap();
        // Drain the start IDR so the window is tied to a real publication.
        receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut received = 0;
        for _ in 0..20 {
            session.request_keyframe();
            while let Ok(_) = receiver.try_recv() {
                received += 1;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while received == 0 && Instant::now() < deadline {
            if receiver.recv_timeout(Duration::from_millis(200)).is_ok() {
                received += 1;
            }
        }
        assert!(
            received > 0,
            "20 rapid keyframe requests must not starve the stream"
        );
        session.stop();
    }

    /// RV-003: an encode failure/oversize drops the session, forces an IDR on
    /// the next tick and halves the bitrate; three failures terminate.
    #[test]
    fn encode_failure_forces_an_idr_and_steps_the_bitrate_down() {
        let mut state = H264State::default();
        state.bitrate_kbps = Some(4_000);
        recover_from_encode_failure(&mut state, 4_000).unwrap();
        assert!(state.encoder.is_none());
        assert!(state.force_keyframe);
        assert_eq!(state.bitrate_kbps, Some(2_000));
        recover_from_encode_failure(&mut state, 4_000).unwrap();
        assert_eq!(state.bitrate_kbps, Some(1_000));
        assert!(recover_from_encode_failure(&mut state, 4_000).is_err());
        assert_eq!(state.encode_failures, 3);
    }

    /// RV-003: an unchanged canvas is still re-encoded when a keyframe is forced.
    #[test]
    fn forced_keyframe_reencodes_an_unchanged_canvas() {
        let _guard = h264::lock_test_encoder();
        if !h264::available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let shared = Arc::new(shared(2));
        let mut state = H264State::default();
        let image = canvas();
        state.last_frame = Some((256, 256, frame_fingerprint(256, 256, &image)));
        assert!(capture_video(
            &shared,
            (0, 0),
            "1",
            0,
            FrameInput::Rgba(&image),
            true,
            false,
            &mut state,
            4_000,
            30,
            VideoCodec::H264,
        )
        .unwrap());
        let packet = match shared.lock().queue.pop_front() {
            Some(StreamEvent::Frame(packet)) => packet,
            other => panic!("expected a published frame, got {other:?}"),
        };
        assert!(codec::decode_h264_frame(&packet).unwrap().header.key);
    }

    /// Full H.264 session over synthetic frames: negotiation, IDR first, then
    /// deltas, all through the frozen wire framing. Needs no screen permission.
    #[test]
    fn h264_session_emits_idr_then_deltas() {
        let _guard = h264::lock_test_encoder();
        if !h264::available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let tick = Arc::new(AtomicU64::new(0));
        let counter = tick.clone();
        let config = StreamConfig {
            display: "1".into(),
            fps: 30,
            max_width: 256,
            quality: 80,
            queue_capacity: 4,
            codec: StreamCodec::H264,
            bitrate_kbps: 4_000,
            initial_bitrate_kbps: None,
        };
        let (mut session, receiver) = StreamSession::start_with_capture(config, move |_, _| {
            let n = counter.fetch_add(1, Ordering::SeqCst) as u32;
            Ok(RgbaImage::from_fn(256, 256, |x, y| {
                Rgba([
                    (x as u8).wrapping_add(n as u8),
                    y as u8,
                    (n & 0xff) as u8,
                    255,
                ])
            }))
        })
        .unwrap();
        assert_eq!(session.codec(), StreamCodec::H264);
        let first = match receiver.recv_timeout(Duration::from_secs(5)).unwrap() {
            StreamEvent::Frame(packet) => codec::decode_h264_frame(&packet).unwrap(),
            StreamEvent::Error(error) => panic!("unexpected stream error: {error:?}"),
        };
        assert!(first.header.key, "the first frame must be an IDR");
        assert_eq!(first.header.ps.len(), 2);
        assert_eq!(first.sps()[0] & 0x1f, 7);
        assert_eq!(first.pps()[0] & 0x1f, 8);
        assert_eq!((first.header.w, first.header.h), (256, 256));
        let mut deltas = 0;
        for _ in 0..6 {
            let frame = match receiver.recv_timeout(Duration::from_secs(5)) {
                Ok(StreamEvent::Frame(packet)) => codec::decode_h264_frame(&packet).unwrap(),
                Ok(StreamEvent::Error(error)) => panic!("unexpected stream error: {error:?}"),
                Err(error) => panic!("missing frame: {error:?}"),
            };
            if !frame.header.key {
                deltas += 1;
                assert!(frame.header.ps.is_empty());
            }
        }
        assert!(deltas > 0, "later frames must be deltas");
        session.stop();
    }

    #[test]
    fn thread_keyframe_switch_rate_limit_and_stop() {
        let starts = Arc::new(Mutex::new(Vec::new()));
        let capture_starts = starts.clone();
        let config = StreamConfig {
            display: "1".into(),
            fps: 99,
            max_width: 9999,
            ..StreamConfig::default()
        };
        let (mut session, receiver) = StreamSession::start_with_capture(config, move |_, width| {
            assert_eq!(width, 3840);
            capture_starts.lock().unwrap().push(Instant::now());
            Ok(canvas())
        })
        .unwrap();
        let first = event_frame(receiver.recv_timeout(Duration::from_secs(2)).unwrap());
        assert_eq!(first.header.r#type, FrameType::Key);
        assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));
        session.request_keyframe();
        let second = event_frame(receiver.recv_timeout(Duration::from_secs(2)).unwrap());
        assert_eq!(second.header.r#type, FrameType::Key);
        session.switch_display("2").unwrap();
        let switched = event_frame(receiver.recv_timeout(Duration::from_secs(2)).unwrap());
        assert_eq!(switched.header.display, "2");
        assert_eq!(switched.header.r#type, FrameType::Key);
        let starts = starts.lock().unwrap();
        for pair in starts.windows(2) {
            assert!(pair[1].duration_since(pair[0]) >= Duration::from_millis(190));
        }
        drop(starts);
        session.stop();
        assert!(matches!(
            receiver.try_recv(),
            Err(TryRecvError::Disconnected)
        ));
        assert!(session.worker.is_none());
    }

    #[test]
    fn idle_receiver_times_out_and_capture_errors_disconnect() {
        let (session, receiver) = StreamSession::start_with_capture(
            StreamConfig {
                display: "1".into(),
                ..StreamConfig::default()
            },
            |_, _| Ok(canvas()),
        )
        .unwrap();
        receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(
            receiver.recv_timeout(Duration::from_millis(30)),
            Err(RecvTimeoutError::Timeout)
        ));
        drop(session);
        assert!(matches!(
            receiver.try_recv(),
            Err(TryRecvError::Disconnected)
        ));

        let (_session, receiver) = StreamSession::start_with_capture(
            StreamConfig {
                display: "1".into(),
                ..StreamConfig::default()
            },
            |_, _| Err(ScreenError::ScreenPermissionRequired),
        )
        .unwrap();
        assert!(matches!(
            receiver.recv_timeout(Duration::from_secs(2)).unwrap(),
            StreamEvent::Error(ScreenError::ScreenPermissionRequired)
        ));
        assert!(matches!(
            receiver.try_recv(),
            Err(TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn drop_joins_worker_and_receiver_drop_stops_capture() {
        struct Dropped(Arc<AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let guard = Dropped(dropped.clone());
        let (session, receiver) = StreamSession::start_with_capture(
            StreamConfig {
                display: "1".into(),
                ..StreamConfig::default()
            },
            move |_, _| {
                let _ = &guard;
                Ok(canvas())
            },
        )
        .unwrap();
        receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(receiver);
        drop(session);
        assert!(dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn worker_panics_are_reported_as_terminal_errors() {
        let (_session, receiver) = StreamSession::start_with_capture(
            StreamConfig {
                display: "1".into(),
                ..StreamConfig::default()
            },
            |_, _| panic!("mock capture panic"),
        )
        .unwrap();
        assert!(matches!(
            receiver.recv_timeout(Duration::from_secs(2)).unwrap(),
            StreamEvent::Error(ScreenError::CaptureFailed(_))
        ));
        assert!(matches!(
            receiver.try_recv(),
            Err(TryRecvError::Disconnected)
        ));
    }

    // -- Closed-loop ABR ----------------------------------------------------

    fn loss_report(lost: u32, received: u32) -> ClientStats {
        ClientStats {
            lost_frames: lost,
            received_frames: received,
            ..ClientStats::default()
        }
    }

    #[test]
    fn client_stats_loss_permille_is_bounded_and_handles_idle_reports() {
        assert_eq!(loss_report(0, 0).loss_permille(), 0);
        assert_eq!(loss_report(0, 100).loss_permille(), 0);
        assert_eq!(loss_report(5, 95).loss_permille(), 50);
        assert_eq!(loss_report(10, 90).loss_permille(), 100);
        assert_eq!(loss_report(100, 0).loss_permille(), 1000);
        // Saturates rather than overflowing on hostile counters.
        assert_eq!(
            ClientStats {
                lost_frames: u32::MAX,
                received_frames: u32::MAX,
                ..ClientStats::default()
            }
            .loss_permille(),
            500
        );
    }

    #[test]
    fn abr_steps_bitrate_down_on_loss_and_rtt_with_a_floor() {
        let mut abr = AbrController::new(4_000, 60, 15);
        abr.on_stats(loss_report(5, 95)); // 5% loss -> step down
        assert_eq!(abr.effective_bitrate_kbps(), 3_000);
        abr.on_stats(ClientStats {
            rtt_ms: 250,
            ..ClientStats::default()
        });
        assert_eq!(abr.effective_bitrate_kbps(), 2_250);
        // Repeated congestion never crosses the 500 kbps floor.
        for _ in 0..40 {
            abr.on_stats(loss_report(90, 10));
        }
        assert_eq!(abr.effective_bitrate_kbps(), codec::MIN_BITRATE_KBPS);
        assert_eq!(
            abr.effective_fps(),
            15,
            "severe loss near the floor drops FPS"
        );
    }

    #[test]
    fn abr_steps_fps_down_the_ladder_only_near_the_floor() {
        let mut abr = AbrController::new(4_000, 60, 15);
        // High loss while still far above the floor only reduces bitrate.
        abr.on_stats(loss_report(90, 10));
        assert!(abr.effective_bitrate_kbps() > codec::MIN_BITRATE_KBPS * 2);
        assert_eq!(abr.effective_fps(), 60);
        // Drain the bitrate; the FPS ladder engages only near the floor.
        let mut guard = 0;
        while abr.effective_fps() == 60 && guard < 100 {
            abr.on_stats(loss_report(90, 10));
            guard += 1;
        }
        assert!(
            abr.effective_bitrate_kbps() <= FPS_DROP_BITRATE_KBPS,
            "FPS yields only at the frame-rate-first floor"
        );
        assert_eq!(abr.effective_fps(), 45);
        abr.on_stats(loss_report(90, 10));
        assert_eq!(abr.effective_fps(), 30);
        abr.on_stats(loss_report(90, 10));
        assert_eq!(abr.effective_fps(), 15);
        abr.on_stats(loss_report(90, 10));
        assert_eq!(abr.effective_fps(), 15, "never below the 15 fps floor");
    }

    #[test]
    fn abr_recovers_bitrate_and_fps_on_a_clean_link() {
        let mut abr = AbrController::new(4_000, 60, 15);
        for _ in 0..20 {
            abr.on_stats(loss_report(90, 10));
        }
        assert_eq!(abr.effective_bitrate_kbps(), codec::MIN_BITRATE_KBPS);
        assert_eq!(abr.effective_fps(), 15);
        // Clean reports ramp bitrate by >=300 kbps; FPS recovers one ladder
        // step at a time once the bitrate is healthy again (>= 650 kbps), so
        // the first clean report (500 -> 800 kbps) already lifts 15 -> 30.
        abr.on_stats(ClientStats::default());
        assert_eq!(abr.effective_bitrate_kbps(), 800);
        assert_eq!(abr.effective_fps(), 30, "800 kbps clears the 650 kbps gate");
        abr.on_stats(ClientStats::default());
        assert_eq!(abr.effective_fps(), 45);
        abr.on_stats(ClientStats::default());
        assert_eq!(abr.effective_fps(), 60);
        for _ in 0..40 {
            abr.on_stats(ClientStats::default());
        }
        assert_eq!(
            abr.effective_bitrate_kbps(),
            4_000,
            "never above the ceiling"
        );
        assert_eq!(abr.effective_fps(), 60);
    }

    #[test]
    fn abr_holds_steady_for_mild_congestion() {
        let mut abr = AbrController::new(4_000, 60, 15);
        abr.on_stats(ClientStats {
            lost_frames: 1,
            received_frames: 200, // 0.5% loss: not > 2%
            rtt_ms: 150,
            jitter_ms: 60,
            ..ClientStats::default()
        });
        assert_eq!(abr.effective_bitrate_kbps(), 4_000);
        assert_eq!(abr.effective_fps(), 60);
    }

    #[test]
    fn abr_queue_drops_trigger_a_step_down() {
        let mut abr = AbrController::new(4_000, 60, 15);
        abr.on_queue_drop();
        assert_eq!(abr.effective_bitrate_kbps(), 3_000);
        let mut abr = AbrController::new(600, 30, 15);
        abr.on_queue_drop();
        assert_eq!(abr.effective_bitrate_kbps(), codec::MIN_BITRATE_KBPS);
        assert_eq!(abr.effective_fps(), 15);
    }

    #[test]
    fn abr_target_changes_are_respected_without_free_upgrades() {
        let mut abr = AbrController::new(4_000, 60, 15);
        abr.on_stats(loss_report(90, 10));
        let low = abr.effective_bitrate_kbps();
        assert!(low < 4_000);
        // A lower ceiling caps immediately.
        abr.set_targets(1_000, 30);
        assert_eq!(abr.target_bitrate_kbps(), 1_000);
        assert!(abr.effective_bitrate_kbps() <= 1_000);
        assert!(abr.effective_fps() <= 30);
        // A raised ceiling does not teleport the effective bitrate.
        abr.set_targets(20_000, 60);
        assert!(abr.effective_bitrate_kbps() <= low.max(1_000));
    }

    #[test]
    fn abr_lowers_fps_to_6_on_weak_link_and_recovers_ladder() {
        let mut abr = AbrController::new(4_000, 30, 6);
        for _ in 0..25 {
            abr.on_stats(ClientStats {
                queue_ms: Some(550),
                trend_ms: Some(25),
                ..ClientStats::default()
            });
        }
        assert_eq!(abr.effective_bitrate_kbps(), codec::MIN_BITRATE_KBPS);
        assert_eq!(
            abr.effective_fps(),
            6,
            "weak-network video steps down to 6 fps"
        );
        // Clean delay reports climb 6 -> 10 -> 15 -> 30 once bitrate recovers
        // past the clarity-protection threshold.
        let mut seen = vec![abr.effective_fps()];
        for _ in 0..25 {
            abr.on_stats(ClientStats {
                queue_ms: Some(0),
                trend_ms: Some(0),
                ..ClientStats::default()
            });
            if *seen.last().unwrap() != abr.effective_fps() {
                seen.push(abr.effective_fps());
            }
        }
        assert_eq!(seen, vec![6, 10, 15, 30]);
    }

    #[test]
    fn still_refinement_triggers_once_after_low_bitrate_motion() {
        let t0 = Instant::now();
        // High-bitrate frame does not need refinement.
        assert!(!should_refine_still(
            Some(t0),
            STILL_REFINE_TRIGGER_KBPS,
            false,
            t0 + STILL_REFINE_DELAY
        ));
        // Too soon after motion: wait for settle.
        assert!(!should_refine_still(
            Some(t0),
            500,
            false,
            t0 + Duration::from_millis(200)
        ));
        // Settled after low-bitrate motion: refine once.
        assert!(should_refine_still(
            Some(t0),
            500,
            false,
            t0 + STILL_REFINE_DELAY
        ));
        // Already refined: never repeat.
        assert!(!should_refine_still(
            Some(t0),
            500,
            true,
            t0 + Duration::from_secs(5)
        ));
    }

    /// Session-level wiring: a stats report is visible to the transport and the
    /// capture thread consumes it exactly once.
    #[test]
    fn session_reports_loss_and_drains_abr_inputs() {
        let shared_state = Arc::new(shared(2));
        let session = session_over(shared_state.clone());
        assert_eq!(session.loss_permille(), 0);
        let permille = session.report_stats(loss_report(5, 95));
        assert_eq!(permille, 50);
        assert_eq!(session.loss_permille(), 50);
        let (stats, drops) = shared_state.take_abr_inputs();
        assert_eq!(stats.map(|stats| stats.lost_frames), Some(5));
        assert_eq!(drops, 0);
        assert!(shared_state.take_abr_inputs().0.is_none());
        session.note_host_queue_drop();
        let (_, drops) = shared_state.take_abr_inputs();
        assert_eq!(drops, 1);
        assert!(session.loss_permille() >= 20);
    }

    // -- LTR tokens and recovery requests --------------------------------------

    fn ltr_session(capacity: usize) -> (Arc<Shared>, StreamSession) {
        let shared = Arc::new(shared(capacity));
        shared.set_client_features(true, true);
        let session = session_over_codec(shared.clone(), StreamCodec::H264);
        (shared, session)
    }

    #[test]
    fn ltr_tokens_are_only_accepted_after_issue_and_are_bounded() {
        let (shared, _session) = ltr_session(2);
        // A token the encoder never issued is ignored.
        assert_eq!(shared.acknowledge_ltr(&[7, 9]), 0);
        assert!(!shared.ltr_refresh_available());
        shared.note_ltr_issued(7);
        shared.note_ltr_issued(9);
        assert_eq!(shared.acknowledge_ltr(&[7, 9, 11]), 2);
        assert!(shared.ltr_refresh_available());
        assert_eq!(shared.acked_ltr_tokens(), vec![7, 9]);
        // Re-acking adds nothing.
        assert_eq!(shared.acknowledge_ltr(&[7]), 0);
        // The issued set is bounded to the newest 8 tokens; an evicted token's
        // acknowledgement is dropped with it.
        for token in 10..=17u64 {
            shared.note_ltr_issued(token);
        }
        assert_eq!(shared.lock().ltr_issued.len(), 8);
        assert_eq!(shared.lock().ltr_issued.front(), Some(&10));
        assert_eq!(shared.acked_ltr_tokens(), Vec::<u64>::new());
        shared.acknowledge_ltr(&[10, 17]);
        assert_eq!(shared.acked_ltr_tokens(), vec![10, 17]);
        // Without the negotiated `ltr` feature no refresh is available.
        shared.set_client_features(false, true);
        assert!(!shared.ltr_refresh_available());
    }

    #[test]
    fn ltr_tokens_are_cleared_on_idr_request_switch_and_recreate() {
        let (shared, session) = ltr_session(2);
        shared.note_ltr_issued(1);
        shared.acknowledge_ltr(&[1]);
        assert!(shared.ltr_refresh_available());
        // A keyframe request (IDR wins) clears the acknowledged set.
        session.request_keyframe();
        assert!(shared.lock().force_keyframe);
        assert!(shared.acked_ltr_tokens().is_empty());
        assert!(shared.lock().ltr_issued.is_empty());
        // Issued tokens survive a plain ack, but a display switch retires them.
        shared.note_ltr_issued(2);
        shared.acknowledge_ltr(&[2]);
        session.switch_display("2").unwrap();
        assert!(shared.lock().ltr_issued.is_empty());
        assert!(shared.lock().ltr_acked.is_empty());
        assert!(!shared.ltr_refresh_available());
        // The explicit clear helper logs and empties both sets.
        shared.note_ltr_issued(3);
        shared.acknowledge_ltr(&[3]);
        shared.clear_ltr("test");
        assert!(shared.lock().ltr_acked.is_empty());
    }

    #[test]
    fn recovery_request_falls_back_to_keyframe_without_ltr_and_coalesces_with_it() {
        // No negotiated `ltr`: recover is exactly a keyframe request.
        let shared = Arc::new(shared(2));
        let session = session_over_codec(shared.clone(), StreamCodec::H264);
        session.request_recovery();
        let state = shared.lock();
        assert!(state.force_keyframe);
        assert!(!state.force_ltr_refresh);
        drop(state);
        // With `ltr` negotiated but no acknowledged token: still a keyframe.
        let (shared, session) = ltr_session(2);
        session.request_recovery();
        let state = shared.lock();
        assert!(state.force_keyframe, "no acked token -> keyframe");
        assert!(!state.force_ltr_refresh);
        drop(state);
        // With an acknowledged token the request is a refresh, and a second
        // request inside the window is coalesced, not stacked.
        let (shared, session) = ltr_session(2);
        shared.note_ltr_issued(5);
        shared.acknowledge_ltr(&[5]);
        session.request_recovery();
        session.request_recovery();
        let state = shared.lock();
        assert!(!state.force_keyframe);
        assert!(state.force_ltr_refresh);
        assert_eq!(state.coalesced_keyframes, 1);
        drop(state);
        // An IDR pending on the same tick wins over the refresh and clears the
        // acknowledged set (RV-014).
        session.request_keyframe();
        let state = shared.lock();
        assert!(state.force_keyframe);
        assert!(!state.force_ltr_refresh);
        assert!(state.ltr_acked.is_empty());
    }

    #[test]
    fn unanswered_repair_is_rearmed_for_the_same_generation_only() {
        let live = Arc::new(shared(2));
        let generation = live.lock().generation;
        // Static desktop: the refresh taken this tick produced no frame.
        rearm_repair(&live, (generation, 0), false, true);
        assert!(live.lock().force_ltr_refresh);
        // A keyframe re-armed on top wins over the refresh.
        rearm_repair(&live, (generation, 0), true, false);
        let state = live.lock();
        assert!(state.force_keyframe);
        assert!(!state.force_ltr_refresh);
        drop(state);
        // A request from an older generation is never resurrected.
        let fresh = Arc::new(shared(2));
        let stale = fresh.lock().generation.wrapping_add(1);
        rearm_repair(&fresh, (stale, 0), true, true);
        let state = fresh.lock();
        assert!(!state.force_keyframe);
        assert!(!state.force_ltr_refresh);
    }

    #[test]
    fn recovery_now_bypasses_the_coalesce_window() {
        let (shared, session) = ltr_session(2);
        shared.note_ltr_issued(5);
        shared.acknowledge_ltr(&[5]);
        // Make the window look "recently sent/requested" so a normal request
        // would be coalesced away.
        {
            let mut state = shared.lock();
            state.last_keyframe_sent = Some(Instant::now());
            state.last_keyframe_request = Some(Instant::now());
        }
        session.request_recovery();
        assert!(
            !shared.lock().force_ltr_refresh,
            "window still blocks a normal request"
        );
        // The host dropped the repair frame itself: it must not wait.
        session.request_recovery_now();
        let state = shared.lock();
        assert!(state.force_ltr_refresh, "bypass must accept the request");
    }

    /// RV-007: a pending refresh re-encodes an unchanged canvas; otherwise a
    /// static desktop could never answer a `recover`.
    #[test]
    fn forced_ltr_refresh_reencodes_an_unchanged_canvas() {
        let _guard = h264::lock_test_encoder();
        if !h264::available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let (stream, _session) = ltr_session(2);
        let mut state = H264State::default();
        let image = canvas();
        // Publish the first IDR so the encoder exists and the canvas is known.
        assert!(capture_video(
            &stream,
            (0, 0),
            "1",
            0,
            FrameInput::Rgba(&image),
            true,
            false,
            &mut state,
            4_000,
            30,
            VideoCodec::H264,
        )
        .unwrap());
        stream.lock().queue.clear();
        // Same canvas, no request: nothing is encoded.
        assert!(!capture_video(
            &stream,
            (0, 0),
            "1",
            1,
            FrameInput::Rgba(&image),
            false,
            false,
            &mut state,
            4_000,
            30,
            VideoCodec::H264,
        )
        .unwrap());
        assert!(stream.lock().queue.is_empty());
        // Same canvas with a pending refresh: a frame is produced.
        assert!(capture_video(
            &stream,
            (0, 0),
            "1",
            2,
            FrameInput::Rgba(&image),
            false,
            true,
            &mut state,
            4_000,
            30,
            VideoCodec::H264,
        )
        .unwrap());
        let packet = match stream.lock().queue.pop_front() {
            Some(StreamEvent::Frame(packet)) => packet,
            other => panic!("expected a published frame, got {other:?}"),
        };
        let frame = codec::decode_h264_frame(&packet).unwrap();
        assert!(
            frame.header.ts.is_some(),
            "every video frame carries a publish ts"
        );
    }

    // -- Delay-driven ABR (RV-010) ---------------------------------------------

    fn delay_report(queue_ms: u32, trend_ms: i32) -> ClientStats {
        ClientStats {
            queue_ms: Some(queue_ms),
            trend_ms: Some(trend_ms),
            ..ClientStats::default()
        }
    }

    #[test]
    fn delay_abr_steps_down_only_after_two_overuse_reports() {
        let mut abr = AbrController::new(4_000, 60, 15);
        abr.on_stats(delay_report(200, 20));
        assert_eq!(
            abr.effective_bitrate_kbps(),
            4_000,
            "one report is not enough"
        );
        abr.on_stats(delay_report(200, 20));
        assert_eq!(abr.effective_bitrate_kbps(), 3_400, "two reports: x0.85");
        assert_eq!(abr.effective_fps(), 60);
        assert_eq!(abr.last_report().0, "delay");
    }

    #[test]
    fn delay_abr_severe_overload_acts_immediately() {
        let mut abr = AbrController::new(4_000, 60, 15);
        // A single 450 ms jitter spike stays below DELAY_QUEUE_SEVERE_MS (500 ms)
        // and only counts as one overuse report without cutting immediately.
        abr.on_stats(delay_report(450, 0));
        assert_eq!(
            abr.effective_bitrate_kbps(),
            4_000,
            "single 450 ms spike is not severe"
        );
        abr.on_stats(delay_report(550, 0));
        assert_eq!(
            abr.effective_bitrate_kbps(),
            3_120,
            "severe (> 500 ms): x0.78 on the first report"
        );
    }

    #[test]
    fn delay_abr_holds_after_backoff_then_ramps_after_two_normal_reports() {
        let mut abr = AbrController::new(4_000, 60, 15);
        abr.on_stats(delay_report(200, 20));
        abr.on_stats(delay_report(200, 20));
        let backed_off = abr.effective_bitrate_kbps();
        assert_eq!(backed_off, 3_400);
        // One normal report is consumed by the post-backoff hold.
        abr.on_stats(delay_report(10, 0));
        assert_eq!(
            abr.effective_bitrate_kbps(),
            backed_off,
            "hold after backoff"
        );
        // Two more normal reports are needed before the first ramp step.
        abr.on_stats(delay_report(10, 0));
        assert_eq!(
            abr.effective_bitrate_kbps(),
            backed_off,
            "no ramp before 2 normal reports"
        );
        abr.on_stats(delay_report(10, 0));
        assert_eq!(abr.effective_bitrate_kbps(), 3_808, "ramp is +12%");
        // Further normal reports keep ramping (already past the gate), never above ceiling.
        for _ in 0..20 {
            abr.on_stats(delay_report(10, 0));
        }
        assert_eq!(abr.effective_bitrate_kbps(), 4_000, "capped at the target");
    }

    #[test]
    fn delay_abr_does_not_cut_again_while_the_queue_drains() {
        let mut abr = AbrController::new(4_000, 60, 15);
        abr.on_stats(delay_report(900, 0));
        assert_eq!(abr.effective_bitrate_kbps(), 3_120);
        for queue_ms in [750, 600, 480, 360, 240, 190] {
            abr.on_stats(delay_report(queue_ms, -10));
            assert_eq!(abr.effective_bitrate_kbps(), 3_120, "queue {queue_ms} ms");
        }
        // The queue stopped shrinking: congestion persists, cut again.
        abr.on_stats(delay_report(190, 0));
        assert!(abr.effective_bitrate_kbps() < 3_120);
    }

    #[test]
    fn delay_abr_single_severe_report_never_lowers_fps() {
        let mut abr = AbrController::new_with_initial_bitrate(4_000, 600, 60, 15);
        abr.on_stats(delay_report(550, 0));
        assert_eq!(abr.effective_bitrate_kbps(), codec::MIN_BITRATE_KBPS);
        assert_eq!(abr.effective_fps(), 60, "one report is not confirmed");
        abr.on_stats(delay_report(550, 0));
        assert_eq!(abr.effective_fps(), 45);
    }

    /// Drives the controller over a bottleneck of `capacity_kbps`: the queue
    /// grows by the excess sent in each 500 ms report and drains by the spare.
    fn bottleneck_run(capacity_kbps: f64, reports: usize) -> Vec<(u32, u32)> {
        let mut abr = AbrController::new_with_initial_bitrate(5_000, 1_500, 60, 6);
        let (mut queue_ms, mut samples) = (0.0_f64, Vec::new());
        for _ in 0..reports {
            let excess = f64::from(abr.effective_bitrate_kbps()) / capacity_kbps - 1.0;
            let next = (queue_ms + excess * 500.0).max(0.0);
            // 60 fps: 30 frames per report, trend is per 4 frames.
            let trend = ((next - queue_ms) / 7.5) as i32;
            queue_ms = next;
            abr.on_stats(delay_report(queue_ms as u32, trend));
            samples.push((abr.effective_bitrate_kbps(), abr.effective_fps()));
        }
        samples
    }

    #[test]
    fn delay_abr_settles_near_a_bottleneck_instead_of_swinging() {
        for capacity in [1_500.0, 2_500.0, 3_500.0] {
            let run = bottleneck_run(capacity, 240);
            let settled = &run[60..];
            let low = settled.iter().map(|sample| sample.0).min().unwrap();
            let high = settled.iter().map(|sample| sample.0).max().unwrap();
            println!("capacity={capacity} low={low} high={high}");
            assert!(f64::from(low) >= capacity * 0.5, "{capacity}: low {low}");
            assert!(f64::from(high) <= capacity * 1.5, "{capacity}: high {high}");
            assert!(run.iter().all(|sample| sample.1 == 60), "{capacity}: fps");
        }
    }

    #[test]
    fn delay_abr_loss_backstop_still_applies() {
        let mut abr = AbrController::new(4_000, 60, 15);
        abr.on_stats(ClientStats {
            lost_frames: 20,
            received_frames: 80, // 20% loss
            queue_ms: Some(10),
            trend_ms: Some(0),
            ..ClientStats::default()
        });
        assert_eq!(
            abr.effective_bitrate_kbps(),
            3_400,
            "heavy loss costs bitrate at once"
        );
    }

    #[test]
    fn delay_abr_without_delay_fields_takes_the_legacy_path() {
        let mut abr = AbrController::new(4_000, 60, 15);
        abr.on_stats(loss_report(5, 95)); // 5% loss -> legacy x0.75
        assert_eq!(abr.effective_bitrate_kbps(), 3_000);
        assert_eq!(abr.last_report().0, "legacy");
    }

    #[test]
    fn session_gates_delay_stats_and_acks_on_negotiated_features() {
        let (shared, session) = ltr_session(2);
        assert!(session.client_delay_abr());
        let _ = session.report_stats(delay_report(200, 20));
        let (stats, _) = shared.take_abr_inputs();
        assert_eq!(
            stats.unwrap().queue_ms,
            Some(200),
            "delayAbr negotiated: fields kept"
        );
        // Without `delayAbr` the delay fields are stripped before the ABR sees them.
        session.set_client_features(true, false);
        let _ = session.report_stats(delay_report(200, 20));
        let (stats, _) = shared.take_abr_inputs();
        let stats = stats.unwrap();
        assert_eq!((stats.queue_ms, stats.trend_ms), (None, None));
    }

    #[test]
    fn abr_initial_bitrate_starts_capped_and_ramps_to_target() {
        let mut abr = AbrController::new_with_initial_bitrate(4_000, 1_500, 30, 6);
        assert_eq!(abr.target_bitrate_kbps(), 4_000);
        assert_eq!(abr.effective_bitrate_kbps(), 1_500);

        // No-op per-tick set_targets must not wipe delay-ABR ramp counters.
        abr.set_targets(4_000, 30);
        abr.on_stats(delay_report(10, 0));
        assert_eq!(
            abr.effective_bitrate_kbps(),
            1_500,
            "first clean report warms the ramp counter"
        );
        abr.set_targets(4_000, 30);
        abr.on_stats(delay_report(10, 0));
        assert_eq!(
            abr.effective_bitrate_kbps(),
            1_800,
            "2nd clean report ramps +max(18%, 300) on an excellent link below 2 Mbps"
        );
        abr.set_targets(4_000, 30);
        abr.on_stats(delay_report(10, 0));
        assert_eq!(
            abr.effective_bitrate_kbps(),
            2_124,
            "3rd clean report continues fast low-bitrate recovery"
        );

        // Clean link climbs all the way up to the user ceiling quickly.
        for _ in 0..20 {
            abr.set_targets(4_000, 30);
            abr.on_stats(delay_report(10, 0));
        }
        assert_eq!(abr.effective_bitrate_kbps(), 4_000);

        // cap_initial_bitrate caps effective bitrate while preserving target.
        abr.cap_initial_bitrate(1_500);
        assert_eq!(abr.effective_bitrate_kbps(), 1_500);
        assert_eq!(abr.target_bitrate_kbps(), 4_000);
    }

    #[test]
    fn abr_queue_only_reliable_delay_stats_back_off_with_zero_loss_and_recover() {
        let mut abr = AbrController::new_with_initial_bitrate(4_000, 1_500, 30, 6);
        // Reliable QUIC stream hides packet loss (loss = 0), but host-measured
        // queuing delay above DELAY_QUEUE_SEVERE_MS (> 500 ms) must still back off.
        abr.on_stats(ClientStats {
            acked_seq: 10,
            lost_frames: 0,
            received_frames: 30,
            jitter_ms: 5,
            rtt_ms: 120,
            queue_ms: Some(550),
            trend_ms: None,
        });
        assert_eq!(abr.last_report().0, "delay");
        assert_eq!(
            abr.effective_bitrate_kbps(),
            1_170,
            "severe reliable queue delay cuts bitrate x0.78 even with zero loss"
        );
        assert_eq!(
            abr.effective_fps(),
            30,
            "frame-rate-first keeps FPS while bitrate is above the 550 kbps floor"
        );

        // Two overuse reports (> 180 ms) with no-op set_targets in between also cut.
        abr.on_stats(ClientStats {
            acked_seq: 11,
            lost_frames: 0,
            received_frames: 30,
            queue_ms: Some(220),
            trend_ms: None,
            ..ClientStats::default()
        });
        abr.set_targets(4_000, 30);
        abr.on_stats(ClientStats {
            acked_seq: 12,
            lost_frames: 0,
            received_frames: 30,
            queue_ms: Some(220),
            trend_ms: None,
            ..ClientStats::default()
        });
        assert_eq!(abr.effective_bitrate_kbps(), 994);
        assert_eq!(
            abr.effective_fps(),
            30,
            "sustained congestion above the floor lowers bitrate, not FPS"
        );

        // Once queue clears (< 80 ms), queue-only delay reports recover after
        // hold (1) + normal (2) reports.
        let low = abr.effective_bitrate_kbps();
        for _ in 0..3 {
            abr.on_stats(ClientStats {
                acked_seq: 20,
                lost_frames: 0,
                received_frames: 30,
                queue_ms: Some(15),
                trend_ms: None,
                ..ClientStats::default()
            });
        }
        assert!(
            abr.effective_bitrate_kbps() > low,
            "queue-only healthy reports recover bitrate"
        );
    }

    #[test]
    fn abr_burst_queue_drops_coalesce_within_cooldown() {
        let mut abr = AbrController::new(4_000, 30, 6);
        let t0 = Instant::now();
        // A burst of 3 dropped frames in a single 33 ms tick must trigger at most
        // one step-down (4000 -> 3000), never 0.75^3 = 1687 kbps.
        assert!(abr.on_queue_drops_at(3, t0));
        assert_eq!(abr.effective_bitrate_kbps(), 3_000);
        // Additional drops inside the 500 ms cooldown window are throttled.
        assert!(!abr.on_queue_drops_at(2, t0 + Duration::from_millis(100)));
        assert!(!abr.on_queue_drops_at(5, t0 + Duration::from_millis(499)));
        assert_eq!(abr.effective_bitrate_kbps(), 3_000);
        // Once cooldown elapses, the next drop applies one more step-down.
        assert!(abr.on_queue_drops_at(2, t0 + QUEUE_DROP_COOLDOWN));
        assert_eq!(abr.effective_bitrate_kbps(), 2_250);
        // Zero drops never step down.
        assert!(!abr.on_queue_drops_at(0, t0 + Duration::from_secs(2)));
        assert_eq!(abr.effective_bitrate_kbps(), 2_250);
        // Calling public `on_queue_drop()` twice back-to-back also coalesces.
        let mut abr2 = AbrController::new(4_000, 30, 6);
        abr2.on_queue_drop();
        abr2.on_queue_drop();
        assert_eq!(abr2.effective_bitrate_kbps(), 3_000);
    }

    #[test]
    fn abr_fast_recovery_from_trough_under_relay_queue() {
        let mut abr = AbrController::new(4_000, 30, 6);
        for _ in 0..15 {
            abr.on_stats(delay_report(550, 25));
        }
        assert_eq!(abr.effective_bitrate_kbps(), codec::MIN_BITRATE_KBPS);
        assert_eq!(abr.effective_fps(), 6);

        // Under typical 5G + relay jitter (55 ms queue, +2 ms trend), bitrate must
        // climb smoothly from 500 kbps to >= 2000 kbps within 10 reports (5 s).
        for _ in 0..10 {
            abr.on_stats(delay_report(55, 2));
        }
        assert!(
            abr.effective_bitrate_kbps() >= 2_000,
            "expected >= 2000 kbps within 10 relay reports, got {}",
            abr.effective_bitrate_kbps()
        );

        // Under an excellent link (< 40 ms queue, 0 loss), recovery from 500 kbps
        // is even faster: reaches >= 2500 kbps within 9 reports (4.5 s).
        let mut fast = AbrController::new(4_000, 30, 6);
        for _ in 0..15 {
            fast.on_stats(delay_report(550, 25));
        }
        assert_eq!(fast.effective_bitrate_kbps(), codec::MIN_BITRATE_KBPS);
        for _ in 0..9 {
            fast.on_stats(delay_report(15, 0));
        }
        assert!(
            fast.effective_bitrate_kbps() >= 2_500,
            "expected >= 2500 kbps within 9 excellent reports, got {}",
            fast.effective_bitrate_kbps()
        );
    }

    #[test]
    fn clarity_refresh_triggers_after_trough_recovery_and_respects_cooldown() {
        let t0 = Instant::now();
        // No low-bitrate trough recorded -> never trigger.
        assert!(!should_trigger_clarity_refresh(None, 3_000, None, t0));
        // Still below minimum recovered bitrate (1500 kbps) -> wait.
        assert!(!should_trigger_clarity_refresh(Some(500), 1_400, None, t0));
        // Gain above trough below +500 kbps -> wait.
        assert!(!should_trigger_clarity_refresh(
            Some(1_200),
            1_600,
            None,
            t0
        ));
        // Recovered past both thresholds -> trigger.
        assert!(should_trigger_clarity_refresh(Some(500), 1_500, None, t0));
        assert!(should_trigger_clarity_refresh(Some(1_200), 1_700, None, t0));
        // Inside 2 s cooldown -> suppress repeat trigger.
        assert!(!should_trigger_clarity_refresh(
            Some(500),
            2_500,
            Some(t0),
            t0 + Duration::from_millis(1_999)
        ));
        // At/after 2 s cooldown -> allow next refresh if a new trough occurs.
        assert!(should_trigger_clarity_refresh(
            Some(500),
            2_500,
            Some(t0),
            t0 + CLARITY_REFRESH_COOLDOWN
        ));
    }

    #[test]
    fn abr_keeps_fps_above_the_floor_and_recovers_the_ladder() {
        // Frame-rate-first: a weak relay link lowers the bitrate, not the FPS,
        // while the bitrate stays above the floor.
        let mut abr = AbrController::new_with_initial_bitrate(4_000, 2_200, 30, 6);
        abr.on_stats(delay_report(550, 0));
        assert_eq!(abr.effective_bitrate_kbps(), 1_716);
        assert_eq!(
            abr.effective_fps(),
            30,
            "1716 kbps keeps 30 fps; only near the 550 kbps floor does FPS yield"
        );

        // Drive to the 500 kbps / 6 fps floor, then recover under 55 ms relay queue.
        for _ in 0..12 {
            abr.on_stats(delay_report(550, 20));
        }
        assert_eq!(abr.effective_bitrate_kbps(), codec::MIN_BITRATE_KBPS);
        assert_eq!(abr.effective_fps(), 6);

        // Recovery climbs back through the ladder once bitrate reaches the
        // 650 kbps recovery gate.
        let mut seen = vec![abr.effective_fps()];
        for _ in 0..40 {
            abr.on_stats(delay_report(55, 0));
            if *seen.last().unwrap() != abr.effective_fps() {
                seen.push(abr.effective_fps());
            }
        }
        assert_eq!(seen, vec![6, 10, 15, 30]);

        // A user-configured 1200 kbps ceiling still recovers the ladder to
        // 30 fps (every step clears the 650 kbps gate).
        let mut low_ceiling = AbrController::new(1_200, 30, 6);
        for _ in 0..10 {
            low_ceiling.on_stats(delay_report(550, 20));
        }
        assert_eq!(low_ceiling.effective_fps(), 6);
        for _ in 0..15 {
            low_ceiling.on_stats(delay_report(15, 0));
        }
        assert_eq!(low_ceiling.effective_bitrate_kbps(), 1_200);
        assert_eq!(low_ceiling.effective_fps(), 30);
    }

    #[test]
    fn abr_keeps_60fps_under_mild_relay_congestion() {
        // Regression: relay start is capped at 1500 kbps; mild congestion must
        // reduce the bitrate while keeping 60 fps smooth.
        let mut abr = AbrController::new_with_initial_bitrate(4_000, 1_500, 60, 6);
        abr.on_stats(delay_report(200, 20));
        assert_eq!(
            abr.effective_bitrate_kbps(),
            1_500,
            "one overuse report only arms the backoff"
        );
        assert_eq!(abr.effective_fps(), 60);
        abr.on_stats(delay_report(200, 20));
        assert_eq!(abr.effective_bitrate_kbps(), 1_275);
        assert_eq!(abr.effective_fps(), 60, "1275 kbps keeps 60 fps");
        abr.on_stats(delay_report(200, 20));
        abr.on_stats(delay_report(200, 20));
        assert_eq!(abr.effective_bitrate_kbps(), 1_083);
        assert_eq!(
            abr.effective_fps(),
            60,
            "mild congestion at 1500 kbps relay start must never drop 60 fps"
        );
        // A severe spike to 844 kbps keeps 60 fps (frame-rate-first: above the
        // 550 kbps floor HEVC desktop still fits 60 fps), and so does a second
        // one to 658 kbps; only the third (513 kbps) yields to 45 fps.
        abr.on_stats(delay_report(550, 0));
        assert_eq!(abr.effective_bitrate_kbps(), 844);
        assert_eq!(abr.effective_fps(), 60, "844 kbps keeps 60 fps");
        abr.on_stats(delay_report(550, 0));
        assert_eq!(abr.effective_bitrate_kbps(), 658);
        assert_eq!(abr.effective_fps(), 60, "658 kbps keeps 60 fps");
        abr.on_stats(delay_report(550, 0));
        assert!(abr.effective_bitrate_kbps() <= FPS_DROP_BITRATE_KBPS);
        assert_eq!(abr.effective_fps(), 45);
    }

    /// Regression (v0.19.22 relay logs): a relay link at 554–981 kbps with
    /// 7–11% loss sank to `fps=15` and then sat there at `bitrate=981 fps=15
    /// queue_ms=23 loss=0` because FPS could only recover above 1000 kbps.
    /// With the 650 kbps recovery gate and the 10 kbps/frame budget, clean
    /// relay windows (0 loss, 20 ms queue) climb 15 -> 30 -> 45 -> 60 fps
    /// while the bitrate is still in the 750–1400 kbps band.
    #[test]
    fn abr_relay_clean_windows_lift_fps_from_15_to_60_below_1000_kbps() {
        // Delay-driven (delayAbr) relay reports, relay start capped at 1500.
        let mut abr = AbrController::new_with_initial_bitrate(4_000, 1_500, 60, 15);
        // A loss storm like the field log (> 10% windows): every report cuts
        // the bitrate (the loss backstop) and FPS steps down the ladder only
        // once the bitrate is at or under the 550 kbps floor.
        for _ in 0..10 {
            abr.on_stats(ClientStats {
                lost_frames: 12,
                received_frames: 88,
                queue_ms: Some(60),
                trend_ms: Some(4),
                ..ClientStats::default()
            });
        }
        assert_eq!(abr.effective_bitrate_kbps(), codec::MIN_BITRATE_KBPS);
        assert_eq!(abr.effective_fps(), 15);
        // Clean relay windows (20 ms queue, 0 loss): the +300 kbps ramp from
        // the floor crosses the 650 kbps gate on the first step, so FPS climbs
        // one ladder step per report after the post-backoff hold.
        let mut seen = Vec::new();
        for _ in 0..12 {
            abr.on_stats(delay_report(20, 0));
            let step = (abr.effective_bitrate_kbps(), abr.effective_fps());
            if seen.last() != Some(&step) {
                seen.push(step);
            }
        }
        assert_eq!(
            &seen[..4],
            &[(500, 15), (800, 30), (1_100, 45), (1_400, 60)],
            "FPS leaves 15 at 800 kbps and reaches 60 at 1400 kbps"
        );
        assert_eq!(
            abr.effective_fps(),
            60,
            "never stuck at 15 fps, saw {seen:?}"
        );
        assert!(
            seen.iter()
                .any(|&(bitrate, fps)| bitrate < 1_000 && fps == 30),
            "30 fps must be reached below the old 1000 kbps gate"
        );

        // Legacy (no delay fields) reports behave the same way.
        let mut legacy = AbrController::new(4_000, 60, 15);
        for _ in 0..10 {
            legacy.on_stats(loss_report(12, 88));
        }
        assert_eq!(legacy.effective_fps(), 15);
        assert_eq!(legacy.effective_bitrate_kbps(), codec::MIN_BITRATE_KBPS);
        let mut legacy_seen = Vec::new();
        for _ in 0..8 {
            legacy.on_stats(ClientStats {
                rtt_ms: 50,
                jitter_ms: 5,
                ..ClientStats::default()
            });
            legacy_seen.push((legacy.effective_bitrate_kbps(), legacy.effective_fps()));
        }
        assert_eq!(
            &legacy_seen[..3],
            &[(800, 30), (1_100, 45), (1_400, 60)],
            "legacy path climbs the ladder below 1000 kbps too"
        );
        assert_eq!(legacy.effective_fps(), 60);
    }

    #[test]
    fn abr_fps_ladder_supports_120_fps() {
        let mut abr = AbrController::new(20_000, 120, 15);
        // Drive the bitrate to the floor; the ladder steps 120 -> 90 -> 60 -> 45 -> 30 -> 15.
        let mut down = vec![abr.effective_fps()];
        for _ in 0..60 {
            abr.on_stats(delay_report(550, 20));
            if *down.last().unwrap() != abr.effective_fps() {
                down.push(abr.effective_fps());
            }
        }
        assert_eq!(down, vec![120, 90, 60, 45, 30, 15]);
        assert_eq!(abr.effective_bitrate_kbps(), codec::MIN_BITRATE_KBPS);
        // Clean reports climb back through the same ladder to 120 fps.
        let mut up = vec![abr.effective_fps()];
        for _ in 0..120 {
            abr.on_stats(delay_report(15, 0));
            if *up.last().unwrap() != abr.effective_fps() {
                up.push(abr.effective_fps());
            }
        }
        assert_eq!(up, vec![15, 30, 45, 60, 90, 120]);
        assert_eq!(abr.effective_bitrate_kbps(), 20_000);
    }

    #[test]
    fn request_keyframe_preserves_display_epoch_while_switch_display_bumps_it() {
        let shared = Arc::new(shared(2));
        let session = session_over_codec(Arc::clone(&shared), StreamCodec::H264);
        assert_eq!(shared.lock().generation, 0);
        assert_eq!(shared.lock().display_epoch, 0);

        // Keyframe requests bump generation to drop queued deltas, never display_epoch
        // (retiring/recreating the VideoToolbox encoder on every keyframe caused flicker).
        session.request_keyframe_now();
        assert_eq!(shared.lock().generation, 1);
        assert_eq!(shared.lock().display_epoch, 0);

        // Only a real display switch bumps display_epoch so the encoder is retired.
        session.switch_display("2").expect("switch display");
        assert_eq!(shared.lock().generation, 2);
        assert_eq!(shared.lock().display_epoch, 1);
    }

    // -- Stream time base, feedback defense, clarity budget, static refresh ----

    /// Field (long pause): `queue_ms=532812` / `127993` with `loss=0` drove a
    /// healthy 5000 kbps / 60 fps stream to 500 / 6. The samples are isolated;
    /// every real counter still drives the controller and real overload still cuts.
    #[test]
    fn implausible_delay_reports_are_isolated_but_real_congestion_still_cuts() {
        let suspended = ClientStats {
            lost_frames: 0,
            received_frames: 30,
            rtt_ms: 30,
            jitter_ms: 5,
            queue_ms: Some(532_812),
            trend_ms: Some(0),
            ..ClientStats::default()
        };
        let isolated = suspended.with_plausible_delay();
        assert_eq!((isolated.queue_ms, isolated.trend_ms), (None, None));
        assert_eq!(
            (
                isolated.received_frames,
                isolated.rtt_ms,
                isolated.jitter_ms
            ),
            (30, 30, 5),
            "real counters survive isolation"
        );
        let mut abr = AbrController::new(5_000, 60, 6);
        for queue_ms in [532_812u32, 127_993, 600_000] {
            abr.on_stats(ClientStats {
                queue_ms: Some(queue_ms),
                trend_ms: Some(9_000),
                ..suspended
            });
            assert_eq!(
                abr.effective_bitrate_kbps(),
                5_000,
                "queue {queue_ms} ms is a suspended-clock backlog, not congestion"
            );
            assert_eq!(abr.effective_fps(), 60);
            assert_eq!(
                abr.last_report().0,
                "legacy",
                "implausible delay fields never switch to the delay path"
            );
        }
        // A plausible severe queue still cuts at once: real overload is kept.
        abr.on_stats(delay_report(550, 0));
        assert_eq!(abr.effective_bitrate_kbps(), 3_900, "5000 x 0.78");
        // Heavy loss costs bitrate even when the delay sample is implausible.
        let mut lossy = AbrController::new(5_000, 60, 6);
        lossy.on_stats(ClientStats {
            lost_frames: 20,
            received_frames: 80,
            queue_ms: Some(532_812),
            ..ClientStats::default()
        });
        assert_eq!(
            lossy.effective_bitrate_kbps(),
            3_750,
            "20% loss still costs x0.75 through the legacy path"
        );
    }

    #[test]
    fn empty_capture_ticks_preserve_the_only_picture_until_refine() {
        let mut state = H264State {
            still_frame: Some(CapturedFrame::Rgba(RgbaImage::new(32, 16))),
            ..H264State::default()
        };
        for _ in 0..24 {
            assert!(state.take_static_frame(None).is_none());
        }
        let (_, picture) = state
            .take_static_frame(Some(StaticRefresh::Refine))
            .expect("settled picture");
        assert_eq!(captured_dimensions(&picture), (32, 16));
    }

    #[test]
    fn fresh_queue_drops_do_not_extend_the_grace_of_old_gaps() {
        let start = Instant::now();
        let mut ledger = HostDropLedger::default();
        ledger.record(5, start);
        ledger.record(1, start + Duration::from_secs(2));
        let report = ledger.excuse(loss_report(4, 20), start + Duration::from_secs(4));
        assert_eq!(report.lost_frames, 3);
    }

    /// Regression (field, low-latency link): queue 2-6 ms and loss 0 with
    /// intermittent BACKPRESSURE of 1-2 frames per 10 s ratcheted the stream
    /// 5000 -> 3750 -> 3221 -> 2175 -> 1102 -> 500/15 because every sparse drop
    /// cost 25% and reset the ramp. Through the gate, sparse drops never reach
    /// the controller while continuous activity (a transport stall) still does.
    #[test]
    fn sparse_host_drops_never_step_down_while_sustained_overload_still_does() {
        let t0 = Instant::now();
        let frame = Duration::from_millis(16);
        let mut now = t0;
        let mut gate = QueueDropGate::default();
        let mut abr = AbrController::new_with_initial_bitrate(5_000, 5_000, 60, 6);
        let mut admitted = 0u32;
        // 60 s of continuous activity at 60 fps, 2 dropped frames every 10 s,
        // clean delay feedback every 500 ms.
        for tick in 0..60 * 60 {
            now += frame;
            let drops = if tick % 600 == 0 { 2 } else { 0 };
            let sustained = gate.admit(drops, now);
            admitted += sustained;
            if sustained > 0 {
                abr.on_queue_drops_at(sustained, now);
            }
            if tick % 30 == 0 {
                abr.on_stats(delay_report(5, 0));
            }
        }
        assert_eq!(admitted, 0, "2 frames per 10 s is sparse backpressure");
        assert_eq!(abr.effective_bitrate_kbps(), 5_000, "never ratcheted down");
        assert_eq!(abr.effective_fps(), 60, "frame rate never sacrificed");
        // Continuous overload: one dropped frame per tick for 300 ms is
        // sustained, admitted, and the controller steps down exactly as before.
        let mut gate = QueueDropGate::default();
        let mut abr = AbrController::new(5_000, 60, 6);
        let mut cuts = 0;
        for _ in 0..18 {
            now += frame;
            let sustained = gate.admit(1, now);
            if sustained > 0 {
                cuts += 1;
                abr.on_queue_drops_at(sustained, now);
            }
        }
        assert!(cuts >= 1, "a 300 ms stall at 60 fps is real overload");
        assert_eq!(
            abr.effective_bitrate_kbps(),
            3_750,
            "x0.75 kept for real overload"
        );
        // Every step-down needs fresh evidence: the window restarts after admission.
        let mut gate = QueueDropGate::default();
        assert_eq!(
            gate.admit(SUSTAINED_QUEUE_DROPS as u32, now),
            SUSTAINED_QUEUE_DROPS as u32
        );
        assert_eq!(gate.admit(1, now + Duration::from_millis(1)), 0);
        // Drops spaced beyond the window never accumulate into a cut.
        let mut gate = QueueDropGate::default();
        for _ in 0..SUSTAINED_QUEUE_DROPS {
            assert_eq!(gate.admit(1, now), 0);
            now += QUEUE_DROP_WINDOW + Duration::from_millis(1);
        }
        assert_eq!(gate.admit(SUSTAINED_QUEUE_DROPS as u32 - 1, now), 0);
    }

    /// One backpressure event must not be punished twice: the host already
    /// stepped down (when sustained), and the client's `seq`-gap report for the
    /// very frames the host dropped is not network loss.
    #[test]
    fn host_dropped_frames_are_excused_from_the_next_gap_report_once() {
        let t0 = Instant::now();
        let mut ledger = HostDropLedger::default();
        // An overflow cleared 2 frames; the client reports their gaps plus one
        // real loss.
        ledger.record(2, t0);
        let stats = ledger.excuse(loss_report(3, 27), t0 + Duration::from_millis(600));
        assert_eq!(
            (stats.lost_frames, stats.received_frames),
            (1, 27),
            "two host-dropped gaps excused, the real loss kept"
        );
        // Spent: a later real loss is never masked.
        assert_eq!(
            ledger
                .excuse(loss_report(2, 28), t0 + Duration::from_secs(1))
                .lost_frames,
            2
        );
        // A ledger whose report never came expires instead of masking later loss.
        ledger.record(3, t0 + Duration::from_secs(2));
        assert_eq!(
            ledger
                .excuse(
                    loss_report(3, 27),
                    t0 + Duration::from_secs(2) + HOST_DROP_LOSS_GRACE + Duration::from_millis(1)
                )
                .lost_frames,
            3
        );
        // A partial excuse keeps the remainder for the next report in the grace.
        ledger.record(4, t0 + Duration::from_secs(10));
        assert_eq!(
            ledger
                .excuse(
                    loss_report(1, 29),
                    t0 + Duration::from_secs(10) + Duration::from_millis(500)
                )
                .lost_frames,
            0
        );
        assert_eq!(
            ledger
                .excuse(
                    loss_report(5, 25),
                    t0 + Duration::from_secs(10) + Duration::from_millis(900)
                )
                .lost_frames,
            2,
            "3 remaining frames excuse 3 of 5 losses"
        );
        // A report without loss leaves the ledger intact for the next one.
        ledger.record(2, t0 + Duration::from_secs(20));
        assert_eq!(
            ledger
                .excuse(
                    loss_report(0, 30),
                    t0 + Duration::from_secs(20) + Duration::from_millis(100)
                )
                .lost_frames,
            0
        );
        assert_eq!(
            ledger
                .excuse(
                    loss_report(2, 28),
                    t0 + Duration::from_secs(20) + Duration::from_millis(600)
                )
                .lost_frames,
            0
        );
        // Controller level: the legacy path would cut on a 2/30 gap report; the
        // excused report does not, while the same report unexcused still cuts.
        let mut ledger = HostDropLedger::default();
        ledger.record(2, t0);
        let mut abr = AbrController::new(5_000, 60, 6);
        abr.on_stats(ledger.excuse(loss_report(2, 28), t0 + Duration::from_millis(600)));
        assert_eq!(abr.effective_bitrate_kbps(), 5_000);
        let mut abr = AbrController::new(5_000, 60, 6);
        abr.on_stats(loss_report(2, 28));
        assert_eq!(abr.effective_bitrate_kbps(), 3_750);
    }

    #[test]
    fn queue_overflow_counts_cleared_frames_for_density_and_loss_excuse() {
        let stream = shared(2);
        publish_h264_packet(&stream, (0, 0), true, vec![1]).unwrap();
        publish_h264_packet(&stream, (0, 0), false, vec![2]).unwrap();
        assert_eq!(stream.lock().queue_drops, 0);
        // Full queue of 2: the delta is dropped and both queued frames (whose
        // seq the client will report as gaps) are counted, not one "event".
        assert_eq!(
            publish_h264_packet(&stream, (0, 0), false, vec![3]).unwrap(),
            H264Publish::DroppedNeedsKeyframe
        );
        let state = stream.lock();
        assert_eq!(state.queue_drops, 2);
        assert_eq!(state.loss_permille, 20);
    }

    /// The clarity budget only stops absurd starvation at wide resolutions; the
    /// legacy 1920 tier and the designed 2560/3456/3840 tiers never lose frame
    /// rate, and the budget recovers upward with the bitrate.
    #[test]
    fn clarity_fps_budget_preserves_the_legacy_tier_and_only_caps_starved_wide_pictures() {
        assert_eq!(fps_ladder_floor(240), 120);
        assert_eq!(fps_ladder_floor(119), 90);
        assert_eq!(fps_ladder_floor(7), 6);
        assert_eq!(fps_ladder_floor(3), 1);
        // Legacy 1920 tier: never engages, not even at the 500 kbps floor.
        assert_eq!(clarity_fps_budget(1920, 1080, 500, 60), 60);
        assert_eq!(clarity_fps_budget(1920, 1080, 550, 60), 60);
        assert_eq!(clarity_fps_budget(1920, 1080, 4_000, 30), 30);
        // New tiers at their design bitrates keep 60 fps: frame rate is never
        // traded for sharpness on a healthy link.
        assert_eq!(clarity_fps_budget(2560, 1440, 10_000, 60), 60);
        assert_eq!(clarity_fps_budget(3456, 1944, 18_000, 60), 60);
        assert_eq!(clarity_fps_budget(3840, 2160, 28_000, 60), 60);
        // Only a starved wide picture is capped, on the ABR ladder ...
        assert_eq!(clarity_fps_budget(3840, 2160, 1_000, 60), 30);
        assert_eq!(clarity_fps_budget(3840, 2160, 1_500, 60), 45);
        assert_eq!(clarity_fps_budget(2560, 1440, 500, 60), 30);
        // ... and it follows the bitrate back up (upward recovery).
        let mut seen = Vec::new();
        for kbps in [500u32, 1_000, 1_500, 2_000, 3_000, 8_000] {
            let fps = clarity_fps_budget(3840, 2160, kbps, 60);
            if seen.last() != Some(&fps) {
                seen.push(fps);
            }
        }
        assert_eq!(seen, vec![15, 30, 45, 60]);
        // Never above the ABR's frame rate; a non-ladder configured rate is kept
        // whenever the budget is high; an unknown size imposes no cap.
        assert_eq!(clarity_fps_budget(3840, 2160, 28_000, 15), 15);
        assert_eq!(clarity_fps_budget(3840, 2160, 28_000, 24), 24);
        assert_eq!(clarity_fps_budget(0, 0, 1_000, 60), 60);
        for (w, h, kbps) in [(3840u32, 2160u32, 1_000u32), (1920, 1080, 500)] {
            assert!(
                clarity_fps_budget(w, h, kbps, 60) <= clarity_fps_budget(w, h, kbps + 1_000, 60),
                "monotonic in bitrate at {w}x{h}"
            );
        }
    }

    /// Static desktop: a pending repair is served from the retained picture at
    /// once; a refine needs settle and spacing (no sharp/blurry pumping); a
    /// recovered bitrate re-encodes at the recovered rate; boost frames never
    /// exceed the link's headroom.
    #[test]
    fn static_refresh_repairs_first_then_rate_limits_refine_and_follows_recovery() {
        let t0 = Instant::now();
        let settled = t0 + STILL_REFINE_DELAY;
        let trigger = still_refine_trigger_kbps(1920, 1080);
        assert_eq!(
            trigger, STILL_REFINE_TRIGGER_KBPS,
            "legacy tier keeps the fixed trigger"
        );
        assert_eq!(
            still_refine_trigger_kbps(3840, 2160),
            9_953,
            "4K needs ~10 Mbps to be sharp"
        );
        assert_eq!(still_refine_trigger_kbps(2560, 1440), 4_423);
        // Repair first: no settle, no spacing.
        assert_eq!(
            static_refresh(0, false, None, Some(settled), 500, trigger, true, t0),
            Some(StaticRefresh::Repair)
        );
        // Nothing encoded yet, or not settled: nothing.
        assert_eq!(
            static_refresh(0, false, Some(t0), None, 500, trigger, false, t0),
            None
        );
        assert_eq!(
            static_refresh(
                800,
                false,
                Some(t0),
                None,
                500,
                trigger,
                false,
                t0 + Duration::from_millis(399)
            ),
            None
        );
        // Settled after low-bitrate motion: one boosted refine.
        assert_eq!(
            static_refresh(800, false, Some(t0), None, 500, trigger, false, settled),
            Some(StaticRefresh::Refine)
        );
        // Already refined since the last motion: never again ...
        assert_eq!(
            static_refresh(800, true, Some(t0), None, 500, trigger, false, settled),
            None
        );
        // ... unless the bitrate recovered well past the picture.
        assert_eq!(
            static_refresh(800, true, Some(t0), None, 2_000, trigger, false, settled),
            Some(StaticRefresh::Recovered)
        );
        // Spacing: an intermittently updating screen gets one refresh per interval.
        assert_eq!(
            static_refresh(
                800,
                false,
                Some(t0),
                Some(settled),
                500,
                trigger,
                false,
                settled + STATIC_REFRESH_MIN_INTERVAL - Duration::from_millis(1)
            ),
            None
        );
        assert_eq!(
            static_refresh(
                800,
                false,
                Some(t0),
                Some(settled),
                500,
                trigger,
                false,
                settled + STATIC_REFRESH_MIN_INTERVAL
            ),
            Some(StaticRefresh::Refine)
        );
        // A recovered refresh must exceed the picture's bitrate: a capped boost
        // is never undone by a lower "recovered" rate.
        let boost = still_refine_boost_kbps(5_000, 2_000, 1920, 1080);
        assert_eq!(boost, 4_000, "capped at 2x the effective bitrate");
        assert_eq!(
            static_refresh(boost, true, Some(t0), None, 2_500, trigger, false, settled),
            None
        );
        // Boost: legacy tier unchanged, wide pictures scale with resolution,
        // weak links keep headroom, never below the effective bitrate.
        assert_eq!(
            still_refine_boost_kbps(5_000, 5_000, 1920, 1080),
            STILL_REFINE_BOOST_KBPS
        );
        assert_eq!(still_refine_boost_kbps(28_000, 28_000, 3840, 2160), 28_000);
        assert_eq!(still_refine_boost_kbps(28_000, 3_000, 3840, 2160), 6_000);
        assert_eq!(still_refine_boost_kbps(500, 500, 3840, 2160), 1_000);
    }

    /// `ts` is milliseconds since the stream start and must stay on one timeline
    /// across display switches, hide/show and encoder recreation.
    #[test]
    fn video_state_resets_keep_the_stream_publish_clock() {
        let stream = shared(2);
        let mut state = H264State::default();
        assert!(state.started.is_none());
        state.started = Some(Instant::now());
        let started = state.started;
        reset_video_state(&stream, &mut state);
        assert_eq!(
            state.started, started,
            "ts must stay continuous across a reset"
        );
        assert!(state.encoder.is_none());
        assert!(
            state.still_frame.is_none(),
            "a superseded picture is never reused"
        );
        assert_eq!(state.applied_fps, None);
        recover_from_encode_failure(&mut state, 4_000).unwrap();
        assert_eq!(state.started, started);
    }

    /// A frame completed by the async encoder is only published while the stream
    /// still admits the stamp it was submitted under: content from an older
    /// generation / visibility epoch never rides out under the new stamp.
    #[test]
    fn completed_frames_from_an_older_stamp_are_discarded_not_republished() {
        let _guard = h264::lock_test_encoder();
        if !h264::available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let stream = Arc::new(shared(2));
        let mut state = H264State::default();
        let image = canvas();
        assert!(submit_video(
            &stream,
            "1",
            (0, 0),
            FrameInput::Rgba(&image),
            true,
            false,
            &mut state,
            4_000,
            30,
            VideoCodec::H264,
            false,
            None,
            None,
        )
        .unwrap());
        // Meanwhile the client asks for a keyframe: the generation moves on.
        let generation = stream.lock().generation.wrapping_add(1);
        stream.lock().generation = generation;
        let mut seq = 0u64;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !state
            .encoder
            .as_ref()
            .is_some_and(H264Encoder::has_encoded_ready)
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            collect_video(&stream, (generation, 0), "1", &mut seq, &mut state, 4_000).unwrap(),
            0,
            "a frame submitted under generation 0 is stale under generation 1"
        );
        assert!(stream.lock().queue.is_empty());
        assert!(
            state.pending_video.is_empty(),
            "its bookkeeping is consumed"
        );
        // The re-armed repair publishes a fresh IDR under the new stamp.
        assert!(submit_video(
            &stream,
            "1",
            (generation, 0),
            FrameInput::Rgba(&image),
            true,
            false,
            &mut state,
            4_000,
            30,
            VideoCodec::H264,
            false,
            None,
            None,
        )
        .unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !state
            .encoder
            .as_ref()
            .is_some_and(H264Encoder::has_encoded_ready)
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            collect_video(&stream, (generation, 0), "1", &mut seq, &mut state, 4_000).unwrap(),
            1
        );
        assert_eq!(seq, 1);
        retire_encoder(&stream, &mut state);
    }

    #[test]
    fn pending_video_publishes_only_under_its_submission_stamp() {
        let meta = PendingVideo {
            is_still_refine: false,
            clarity_refresh_trough: None,
            encode_bitrate: 4_000,
            previous_bitrate_kbps: 0,
            encode_force_keyframe: true,
            encode_force_ltr_refresh: false,
            now: Instant::now(),
            stamp: (3, 1),
        };
        assert!(meta.admits((3, 1)));
        // A keyframe request (generation), a hide/show (visibility epoch) or a
        // display switch (both) retires the in-flight frame.
        assert!(!meta.admits((4, 1)));
        assert!(!meta.admits((3, 2)));
        assert!(!meta.admits((4, 2)));
    }

    /// Dynamic frame rate wiring: the clarity budget reaches the live encoder
    /// session in place (idempotent), a new session carries it, and a retired
    /// session applies nothing.
    #[test]
    fn submit_video_tracks_the_applied_frame_rate_and_updates_it_in_place() {
        let _guard = h264::lock_test_encoder();
        if !h264::available() {
            eprintln!("skipping: VideoToolbox unavailable on this host");
            return;
        }
        let stream = Arc::new(shared(2));
        let mut state = H264State::default();
        let image = canvas();
        assert!(submit_video(
            &stream,
            "1",
            (0, 0),
            FrameInput::Rgba(&image),
            true,
            false,
            &mut state,
            4_000,
            30,
            VideoCodec::H264,
            false,
            None,
            None,
        )
        .unwrap());
        assert_eq!(
            state.applied_fps,
            Some(30),
            "a new session carries its frame rate"
        );
        let session = state.session_id;
        // Same rate: tracked, nothing to reapply.
        assert!(submit_video(
            &stream,
            "1",
            (0, 0),
            FrameInput::Rgba(&image),
            true,
            false,
            &mut state,
            4_000,
            30,
            VideoCodec::H264,
            false,
            None,
            None,
        )
        .unwrap());
        assert_eq!(state.applied_fps, Some(30));
        // The clarity budget lowers the rate: applied in place, session intact.
        assert!(submit_video(
            &stream,
            "1",
            (0, 0),
            FrameInput::Rgba(&image),
            true,
            false,
            &mut state,
            4_000,
            15,
            VideoCodec::H264,
            false,
            None,
            None,
        )
        .unwrap());
        assert_eq!(state.applied_fps, Some(15));
        assert_eq!(
            state.session_id, session,
            "no recreate for a frame-rate change"
        );
        assert!(state.encoder.is_some());
        retire_encoder(&stream, &mut state);
        assert_eq!(state.applied_fps, None);
    }
}
