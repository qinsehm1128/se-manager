//! Bounded, generation-scoped desktop input. The host must explicitly `rearm`
//! after consent, then create a fresh controller. Success means queue admission,
//! not delivery; asynchronous failures revoke the entire input generation.
//! No input (including Enigo's automatic key cleanup) is emitted after disarm.

use super::{list_displays, supported, DisplayInfo, ScreenError};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const QUEUE_CAPACITY: usize = 64;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_NATIVE_EVENTS: usize = 120;
const RATE_WINDOW: Duration = Duration::from_secs(1);
const INPUT_LEASE: Duration = Duration::from_secs(10);
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(500);
// V2 click coordinates are normalized display coordinates, so 1% is a small
// native double-click tolerance without making every point on the display equal.
const DOUBLE_CLICK_DISTANCE: f64 = 0.01;

fn input_lease_expired(last_activity: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last_activity) >= INPUT_LEASE
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReleaseKind {
    Modifier,
    Button,
    Key,
}

fn release_order(
    modifiers: Modifiers,
    button_count: usize,
    key_count: usize,
    modifiers_only: bool,
) -> Vec<ReleaseKind> {
    let modifier_count = [
        modifiers.ctrl,
        modifiers.alt,
        modifiers.shift,
        modifiers.meta,
    ]
    .into_iter()
    .filter(|held| *held)
    .count();
    let mut order = vec![ReleaseKind::Modifier; modifier_count];
    if !modifiers_only {
        order.extend(std::iter::repeat_n(ReleaseKind::Button, button_count));
        order.extend(std::iter::repeat_n(ReleaseKind::Key, key_count));
    }
    order
}

#[derive(Default)]
struct HeldState {
    modifiers: Modifiers,
    buttons: HashSet<MouseButton>,
    keys: HashSet<String>,
    temporary_modifiers: HashMap<String, Modifiers>,
    last_click: Option<ClickState>,
}

#[derive(Clone, Copy)]
struct ClickState {
    button: MouseButton,
    coordinate: Option<(f64, f64)>,
    at: Instant,
    count: u8,
}

impl HeldState {
    fn merge(&self, modifiers: Modifiers) -> Modifiers {
        Modifiers {
            ctrl: modifiers.ctrl || self.modifiers.ctrl,
            alt: modifiers.alt || self.modifiers.alt,
            shift: modifiers.shift || self.modifiers.shift,
            meta: modifiers.meta || self.modifiers.meta,
        }
    }

    fn click_count(
        &mut self,
        button: MouseButton,
        coordinate: Option<(f64, f64)>,
        requested: u8,
        at: Instant,
    ) -> u8 {
        let count = if requested > 1 {
            requested
        } else if let Some(previous) = self.last_click {
            let same_position = match (previous.coordinate, coordinate) {
                (Some((x, y)), Some((u, v))) => {
                    (x - u).abs() <= DOUBLE_CLICK_DISTANCE && (y - v).abs() <= DOUBLE_CLICK_DISTANCE
                }
                (None, None) => true,
                _ => false,
            };
            if previous.button == button
                && at.saturating_duration_since(previous.at) <= DOUBLE_CLICK_INTERVAL
                && same_position
            {
                (previous.count % 3) + 1
            } else {
                1
            }
        } else {
            1
        };
        self.last_click = Some(ClickState {
            button,
            coordinate,
            at,
            count,
        });
        count
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MouseEventSpec {
    event_type: u32,
    button: u32,
    click_count: u8,
    flags: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScrollEventSpec {
    units: u32,
    wheel1: i32,
    wheel2: i32,
    wheel3: i32,
    flags: u64,
}

fn mouse_event_spec(
    button: MouseButton,
    down: bool,
    click_count: u8,
    modifiers: Modifiers,
) -> MouseEventSpec {
    MouseEventSpec {
        event_type: match (button, down) {
            (MouseButton::Left, true) => 1,
            (MouseButton::Left, false) => 2,
            (MouseButton::Right, true) => 3,
            (MouseButton::Right, false) => 4,
            (MouseButton::Middle, true) => 25,
            (MouseButton::Middle, false) => 26,
        },
        button: match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            MouseButton::Middle => 2,
        },
        click_count,
        flags: modifier_flags(modifiers),
    }
}

fn scroll_event_spec(dx: i32, dy: i32, pixel: bool, modifiers: Modifiers) -> ScrollEventSpec {
    ScrollEventSpec {
        units: if pixel { 0 } else { 1 },
        wheel1: -dy,
        wheel2: -dx,
        wheel3: 0,
        flags: modifier_flags(modifiers),
    }
}

fn modifier_flags(modifiers: Modifiers) -> u64 {
    (modifiers.ctrl as u64) << 18
        | (modifiers.shift as u64) << 17
        | (modifiers.alt as u64) << 19
        | (modifiers.meta as u64) << 20
}

fn click_sequence(count: u8) -> Result<Vec<(bool, u8)>, ScreenError> {
    if !(1..=3).contains(&count) {
        return Err(failed("click count must be between 1 and 3"));
    }
    Ok((0..usize::from(count) * 2)
        .map(|event| (event % 2 == 0, (event / 2 + 1) as u8))
        .collect())
}

fn merge_modifiers(message: Modifiers, held: Modifiers) -> Modifiers {
    Modifiers {
        ctrl: message.ctrl || held.ctrl,
        alt: message.alt || held.alt,
        shift: message.shift || held.shift,
        meta: message.meta || held.meta,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Modifiers {
    #[serde(alias = "control")]
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    #[serde(alias = "command")]
    pub meta: bool,
}

#[derive(Default)]
struct Limiter {
    events: VecDeque<Instant>,
}

impl Limiter {
    fn delay(&mut self, now: Instant, cost: usize) -> Duration {
        while self
            .events
            .front()
            .is_some_and(|at| now.duration_since(*at) >= RATE_WINDOW)
        {
            self.events.pop_front();
        }
        if self.events.len() + cost <= MAX_NATIVE_EVENTS {
            Duration::ZERO
        } else {
            RATE_WINDOW.saturating_sub(
                now.duration_since(self.events[self.events.len() + cost - MAX_NATIVE_EVENTS - 1]),
            )
        }
    }

    fn record(&mut self, now: Instant, cost: usize) {
        self.events.extend(std::iter::repeat_n(now, cost));
    }
}

#[derive(Default)]
struct Gate {
    armed: bool,
    revoking: bool,
    generation: u64,
    limiter: Limiter,
    queues: Vec<Weak<Queue>>,
}

impl Gate {
    fn check(&self, generation: u64) -> Result<(), ScreenError> {
        if self.armed && !self.revoking && self.generation == generation {
            Ok(())
        } else {
            Err(failed(
                "desktop input is disarmed; rearm and create a new controller",
            ))
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
        self.revoking = false;
        self.generation = self.generation.wrapping_add(1);
        for queue in self.queues.drain(..).filter_map(|q| q.upgrade()) {
            queue.stop();
        }
        // Do not reset the limiter: kill/rearm cannot bypass the global budget.
    }

    fn begin_revoke(&mut self) -> Vec<Arc<Queue>> {
        self.revoking = true;
        self.queues.drain(..).filter_map(|q| q.upgrade()).collect()
    }

    fn finish_revoke(&mut self) {
        self.armed = false;
        self.revoking = false;
        self.generation = self.generation.wrapping_add(1);
    }
}

fn global() -> &'static Mutex<Gate> {
    static GATE: OnceLock<Mutex<Gate>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(Gate::default()))
}

fn revoke_generation(generation: u64, queue: &Queue) {
    let mut gate = global().lock().unwrap_or_else(|e| e.into_inner());
    let stopped = queue
        .pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .stopped;
    if gate.generation == generation && !stopped {
        let queues = gate.begin_revoke();
        drop(gate);
        for other_queue in queues {
            // The failing worker has already released its own held state on
            // this stack. Waiting on this queue would wait for itself forever.
            if !std::ptr::eq(other_queue.as_ref(), queue) {
                other_queue.release(true, false);
            }
        }
        queue.stop();
        global()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .finish_revoke();
    }
}

fn failed(reason: &str) -> ScreenError {
    ScreenError::InputFailed(reason.to_owned())
}

fn audit(operation: &'static str, start: Instant, result: &Result<(), ScreenError>) {
    let code = result.as_ref().err().map_or("OK", ScreenError::code);
    log::info!(
        "operation={operation} stable_code={code} duration_ms={}",
        start.elapsed().as_millis()
    );
}

/// Synchronous revocation barrier. Once this returns, no old-generation native
/// call can start. Queued work is discarded and waiting workers are awakened.
/// Cleanup releases only state owned by the controller while the gate is held,
/// then invalidates the generation. Every revocation path releases only keys and
/// buttons owned by this controller, including `kill_switch`; physical input
/// held by the user is never touched.
pub fn kill_switch() {
    let start = Instant::now();
    let queues = {
        let mut gate = global().lock().unwrap_or_else(|e| e.into_inner());
        gate.begin_revoke()
    };
    for queue in queues {
        queue.release(true, false);
    }
    global()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .finish_revoke();
    audit("desktop_input_kill_switch", start, &Ok(()));
}

/// Only a trusted host-side consent action may call this. Old controllers stay
/// invalid after a kill; remote messages must never automatically rearm input.
pub fn rearm() -> Result<(), ScreenError> {
    let start = Instant::now();
    let result = (|| {
        access()?;
        let mut gate = global().lock().map_err(|_| failed("input gate poisoned"))?;
        gate.armed = true;
        Ok(())
    })();
    audit("desktop_input_rearm", start, &result);
    result
}

fn click_directions(count: u8) -> Result<impl Iterator<Item = bool>, ScreenError> {
    if !(1..=3).contains(&count) {
        return Err(failed("click count must be between 1 and 3"));
    }
    Ok((0..usize::from(count) * 2).map(|event| event % 2 == 0))
}

// Enigo 0.6.1 aliases macos/mod.rs and win/mod.rs as `platform`; the
// implementation module names, not their source directory names, are the log
// targets. keycodes also logs Unicode key values at TRACE (covered by DEBUG).
const ENIGO_LOG_TARGETS: &[&str] = &[
    "enigo",
    "enigo::platform",
    "enigo::keycodes",
    #[cfg(target_os = "macos")]
    "enigo::platform::macos_impl",
    #[cfg(target_os = "windows")]
    "enigo::platform::win_impl",
];

fn private_logging(enabled: impl Fn(&str) -> bool) -> Result<(), ScreenError> {
    if ENIGO_LOG_TARGETS.iter().any(|target| enabled(target)) {
        return Err(failed(
            "disable enigo debug logging before enabling desktop input",
        ));
    }
    Ok(())
}

fn access() -> Result<(), ScreenError> {
    // Fail closed for all input, including Unicode key events, before Enigo can
    // log its arguments. Rechecked immediately before every native emission.
    private_logging(|target| log::log_enabled!(target: target, log::Level::Debug))?;
    // supported() also rejects a locked macOS session; check the session first
    // so input revocation reports INPUT_FAILED rather than SCREEN_UNSUPPORTED.
    #[cfg(target_os = "macos")]
    if !crate::macos_permissions::desktop_session_active() {
        return Err(failed("desktop session is locked or unavailable"));
    }
    if !supported() {
        return Err(ScreenError::Unsupported);
    }
    #[cfg(target_os = "macos")]
    if !crate::macos_permissions::ensure_desktop_input_access() {
        return Err(ScreenError::InputPermissionRequired);
    }
    Ok(())
}

enum Action {
    Pointer(f64, f64),
    Button(MouseButton, bool),
    Click(MouseButton, u8),
    Scroll(i32, i32),
    ButtonV2(MouseButton, bool, Option<(f64, f64)>, Modifiers),
    ClickV2(MouseButton, u8, Option<(f64, f64)>, Modifiers),
    ScrollV2(i32, i32, bool, Modifiers),
    Key(String, bool, Modifiers, bool),
    Modifiers {
        target: Modifiers,
    },
    ReleaseHeld {
        modifiers_only: bool,
    },
    Text(String),
    #[cfg(target_os = "macos")]
    SystemKey(super::macos_actions::SystemKey),
    #[cfg(target_os = "macos")]
    Dictation(String, super::macos_actions::Focus),
}

/// Per-controller revocation barrier, independent of the host consent generation.
/// The optional principal check runs at the last possible point before every
/// native call (including each character of a queued Text request).
struct ControllerToken {
    valid: Mutex<bool>,
    authorized: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}
impl ControllerToken {
    fn new(authorized: Option<Arc<dyn Fn() -> bool + Send + Sync>>) -> Self {
        Self {
            valid: Mutex::new(true),
            authorized,
        }
    }

    fn emit<T>(&self, call: impl FnOnce() -> T) -> Result<T, ScreenError> {
        let mut valid = self
            .valid
            .lock()
            .map_err(|_| failed("controller token poisoned"))?;
        if !*valid || self.authorized.as_ref().is_some_and(|check| !check()) {
            *valid = false;
            return Err(failed("desktop controller revoked"));
        }
        Ok(call())
    }

    fn invalidate(&self) {
        *self.valid.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }
}

struct Request {
    display: String,
    action: Action,
    start: Instant,
    token: Arc<ControllerToken>,
    reply: Option<tokio::sync::oneshot::Sender<Result<(), ScreenError>>>,
}

impl Request {
    fn operation(&self) -> &'static str {
        match self.action {
            Action::Pointer(..) => "desktop_input_pointer",
            Action::Button(..) => "desktop_input_button",
            Action::Click(..) => "desktop_input_click",
            Action::Scroll(..) => "desktop_input_scroll",
            Action::ButtonV2(..) => "desktop_input_button",
            Action::ClickV2(..) => "desktop_input_click",
            Action::ScrollV2(..) => "desktop_input_scroll",
            Action::Key(..) => "desktop_input_key",
            Action::Modifiers { .. } => "desktop_input_modifiers",
            Action::ReleaseHeld { .. } => "desktop_input_release",
            Action::Text(..) => "desktop_input_text",
            #[cfg(target_os = "macos")]
            Action::SystemKey(..) => "desktop_system_key",
            #[cfg(target_os = "macos")]
            Action::Dictation(..) => "desktop_dictation_text",
        }
    }
}

#[derive(Default)]
struct Pending {
    stopped: bool,
    requests: VecDeque<Request>,
    release_requested: bool,
    release_stop: bool,
    release_modifiers_only: bool,
    release_completed: bool,
    worker_alive: bool,
}

#[derive(Default)]
struct Queue {
    pending: Mutex<Pending>,
    wake: Condvar,
    input_v2: std::sync::atomic::AtomicBool,
}

impl Queue {
    fn set_input_v2(&self, enabled: bool) {
        self.input_v2
            .store(enabled, std::sync::atomic::Ordering::Release);
    }

    fn stop(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.stopped = true;
        pending.requests.clear();
        self.wake.notify_all();
    }

    /// Ask the native worker to release its owned state without passing through
    /// access checks, the display lookup, or the rate limiter. `stop` makes the
    /// release a synchronous revocation barrier; a flush keeps the controller
    /// alive and only discards queued work.
    fn release(&self, stop: bool, modifiers_only: bool) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if !pending.worker_alive {
            if stop {
                pending.stopped = true;
                pending.requests.clear();
            }
            return;
        }
        if !pending.release_requested {
            pending.release_modifiers_only = modifiers_only;
        } else {
            pending.release_modifiers_only &= modifiers_only;
        }
        pending.release_requested = true;
        pending.release_stop |= stop;
        pending.release_completed = false;
        self.wake.notify_all();
        while pending.worker_alive && !pending.release_completed {
            pending = self.wake.wait(pending).unwrap_or_else(|e| e.into_inner());
        }
        if stop {
            pending.stopped = true;
            pending.requests.clear();
            self.wake.notify_all();
        }
    }

    fn next_interruptible(&self) -> QueueWait {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if pending.stopped {
                return QueueWait::Stopped;
            }
            if pending.release_requested {
                let request = (pending.release_stop, pending.release_modifiers_only);
                pending.release_requested = false;
                pending.release_stop = false;
                pending.release_modifiers_only = false;
                return QueueWait::Release(request.0, request.1);
            }
            if let Some(request) = pending.requests.pop_front() {
                return QueueWait::Request(request);
            }
            pending = self.wake.wait(pending).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn pending_release(&self) -> Option<(bool, bool)> {
        let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending
            .release_requested
            .then_some((pending.release_stop, pending.release_modifiers_only))
    }

    fn complete_release(&self, stop: bool) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.release_completed = true;
        if stop {
            pending.stopped = true;
            pending.requests.clear();
        }
        self.wake.notify_all();
    }

    fn worker_started(&self) -> bool {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.stopped {
            return false;
        }
        pending.worker_alive = true;
        true
    }

    fn worker_finished(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.worker_alive = false;
        self.wake.notify_all();
    }

    /// Drops queued requests while keeping the worker and controller token
    /// alive. Used when the live display changes: old-display input must not
    /// execute against the new stream, but control consent stays active.
    fn flush(&self) {
        self.release(false, false);
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.requests.clear();
    }

    fn push(&self, request: Request) -> Result<(), ScreenError> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| failed("input queue poisoned"))?;
        if pending.stopped {
            return Err(failed("input worker stopped"));
        }
        // Only adjacent moves coalesce. Never move a pointer across a button,
        // key, display switch, or scroll barrier (drag ordering must survive).
        if matches!(request.action, Action::Pointer(..)) {
            if let Some(last) = pending.requests.back_mut() {
                if last.display == request.display && matches!(last.action, Action::Pointer(..)) {
                    *last = request;
                    self.wake.notify_one();
                    return Ok(());
                }
            }
        }
        if let Action::ScrollV2(dx, dy, pixel, modifiers) = request.action {
            if let Some(last) = pending.requests.back_mut() {
                if last.display == request.display {
                    if let Action::ScrollV2(last_dx, last_dy, last_pixel, last_modifiers) =
                        &mut last.action
                    {
                        if *last_pixel == pixel && *last_modifiers == modifiers {
                            let next_dx = i64::from(*last_dx) + i64::from(dx);
                            let next_dy = i64::from(*last_dy) + i64::from(dy);
                            if next_dx.unsigned_abs() <= 4000 && next_dy.unsigned_abs() <= 4000 {
                                *last_dx = next_dx as i32;
                                *last_dy = next_dy as i32;
                                self.wake.notify_one();
                                return Ok(());
                            }
                        }
                    }
                }
            }
        }
        if pending.requests.len() >= QUEUE_CAPACITY {
            return Err(failed("desktop input queue full"));
        }
        pending.requests.push_back(request);
        self.wake.notify_one();
        Ok(())
    }

    fn next(&self) -> Option<Request> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if pending.stopped {
                return None;
            }
            if let Some(request) = pending.requests.pop_front() {
                return Some(request);
            }
            pending = self.wake.wait(pending).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn next_timeout(&self, timeout: Duration) -> QueueWait {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if pending.stopped {
                return QueueWait::Stopped;
            }
            if pending.release_requested {
                let request = (pending.release_stop, pending.release_modifiers_only);
                pending.release_requested = false;
                pending.release_stop = false;
                pending.release_modifiers_only = false;
                return QueueWait::Release(request.0, request.1);
            }
            if let Some(request) = pending.requests.pop_front() {
                return QueueWait::Request(request);
            }
            let (next, result) = self
                .wake
                .wait_timeout(pending, timeout)
                .unwrap_or_else(|e| e.into_inner());
            pending = next;
            if result.timed_out() {
                return QueueWait::Timeout;
            }
        }
    }
}

enum QueueWait {
    Request(Request),
    Release(bool, bool),
    Timeout,
    Stopped,
}

impl QueueWait {
    fn from_queue(queue: &Queue, timeout: Duration) -> Self {
        queue.next_timeout(timeout)
    }
}

pub struct InputController {
    queue: Arc<Queue>,
    /// Shared with the native worker so a topology refresh is visible to both
    /// request admission and the last pre-emit validation.
    snapshot: Arc<Mutex<Vec<DisplayInfo>>>,
    generation: u64,
    worker: Option<JoinHandle<()>>,
    token: Arc<ControllerToken>,
    last_pointer: Mutex<Option<(String, f64, f64)>>,
}

impl InputController {
    pub fn new() -> Result<Self, ScreenError> {
        Self::with_authorization(None)
    }

    pub fn with_authorization(
        authorized: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<Self, ScreenError> {
        access()?;
        let token = Arc::new(ControllerToken::new(authorized));
        let snapshot = Arc::new(Mutex::new(list_displays()?));
        let queue = Arc::new(Queue::default());
        let generation = {
            let mut gate = global().lock().map_err(|_| failed("input gate poisoned"))?;
            gate.check(gate.generation)?;
            gate.queues.retain(|q| q.strong_count() != 0);
            gate.queues.push(Arc::downgrade(&queue));
            gate.generation
        };
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            let worker_queue = Arc::clone(&queue);
            let displays = Arc::clone(&snapshot);
            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
            let worker = std::thread::Builder::new()
                .name("desktop-input".into())
                .spawn(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        native::run(Arc::clone(&worker_queue), displays, generation, ready_tx);
                    }));
                    if result.is_err() {
                        revoke_generation(generation, &worker_queue);
                    }
                })
                .map_err(|_| failed("could not start desktop input worker"))?;
            let ready = ready_rx
                .recv()
                .map_err(|_| failed("desktop input worker startup failed"));
            if let Err(error) = ready.and_then(|result| result) {
                queue.stop();
                let _ = worker.join();
                return Err(error);
            }
            Ok(Self {
                queue,
                snapshot,
                generation,
                worker: Some(worker),
                token,
                last_pointer: Mutex::new(None),
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = (queue, snapshot, generation, token);
            Err(ScreenError::Unsupported)
        }
    }

    fn enqueue(&self, display: &str, action: Action) -> Result<(), ScreenError> {
        self.enqueue_with_reply(display, action, None)
    }

    fn enqueue_with_reply(
        &self,
        display: &str,
        action: Action,
        reply: Option<tokio::sync::oneshot::Sender<Result<(), ScreenError>>>,
    ) -> Result<(), ScreenError> {
        let request = Request {
            display: display.to_owned(),
            action,
            start: Instant::now(),
            token: Arc::clone(&self.token),
            reply,
        };
        let operation = request.operation();
        let start = request.start;
        let result = (|| {
            access()?;
            resolve_display(&self.snapshot, display)?;
            let gate = global().lock().map_err(|_| failed("input gate poisoned"))?;
            gate.check(self.generation)?;
            self.token.emit(|| self.queue.push(request))?
        })();
        if result.is_err() {
            audit(operation, start, &result);
        }
        result
    }

    pub fn pointer_move(&self, display: &str, u: f64, v: f64) -> Result<(), ScreenError> {
        let info = resolve_display(&self.snapshot, display)?;
        coordinates(&info, u, v)?;
        let result = self.enqueue(display, Action::Pointer(u, v));
        if result.is_ok() {
            *self.last_pointer.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((display.to_owned(), u, v));
        }
        result
    }

    pub fn button(
        &self,
        display: &str,
        button: MouseButton,
        down: bool,
    ) -> Result<(), ScreenError> {
        self.enqueue(display, Action::Button(button, down))
    }

    pub fn click(&self, display: &str, button: &MouseButton, count: u8) -> Result<(), ScreenError> {
        let _ = click_directions(count)?;
        self.enqueue(display, Action::Click(*button, count))
    }

    /// Wheel units, positive right/down. Large deltas are rejected, not expanded
    /// into an unbounded sequence of native events.
    pub fn scroll(&self, display: &str, dx: i32, dy: i32) -> Result<(), ScreenError> {
        if dx.unsigned_abs() > 120 || dy.unsigned_abs() > 120 {
            return Err(failed("scroll delta out of range"));
        }
        self.enqueue(display, Action::Scroll(dx, dy))
    }

    pub fn key(
        &self,
        display: &str,
        key: &str,
        down: bool,
        modifiers: Modifiers,
    ) -> Result<(), ScreenError> {
        self.key_with_physical(display, key, down, modifiers, false)
    }

    pub fn key_with_physical(
        &self,
        display: &str,
        key: &str,
        down: bool,
        modifiers: Modifiers,
        physical: bool,
    ) -> Result<(), ScreenError> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        native::parse_key(key)?;
        if key.len() > 32 || key.is_empty() {
            return Err(failed("unknown key"));
        }
        self.enqueue(
            display,
            Action::Key(key.to_owned(), down, modifiers, physical),
        )
    }

    pub fn set_modifiers(&self, display: &str, modifiers: Modifiers) -> Result<(), ScreenError> {
        self.enqueue(display, Action::Modifiers { target: modifiers })
    }

    pub fn release_held(&self, display: &str, modifiers_only: bool) -> Result<(), ScreenError> {
        self.enqueue(display, Action::ReleaseHeld { modifiers_only })
    }

    pub(crate) fn enable_input_v2(&self) {
        self.queue.set_input_v2(true);
    }

    pub fn button_v2(
        &self,
        display: &str,
        button: MouseButton,
        down: bool,
        coordinate: Option<(f64, f64)>,
        modifiers: Modifiers,
    ) -> Result<(), ScreenError> {
        let coordinate = self.recent_pointer(display, coordinate)?;
        self.enqueue(
            display,
            Action::ButtonV2(button, down, coordinate, modifiers),
        )
    }

    pub fn click_v2(
        &self,
        display: &str,
        button: MouseButton,
        count: u8,
        coordinate: Option<(f64, f64)>,
        modifiers: Modifiers,
    ) -> Result<(), ScreenError> {
        let _ = click_directions(count)?;
        let coordinate = self.recent_pointer(display, coordinate)?;
        self.enqueue(
            display,
            Action::ClickV2(button, count, coordinate, modifiers),
        )
    }

    pub fn scroll_v2(
        &self,
        display: &str,
        dx: i32,
        dy: i32,
        pixel: bool,
        modifiers: Modifiers,
    ) -> Result<(), ScreenError> {
        if dx.unsigned_abs() > 4000 || dy.unsigned_abs() > 4000 {
            return Err(failed("scroll delta out of range"));
        }
        self.enqueue(display, Action::ScrollV2(dx, dy, pixel, modifiers))
    }

    fn recent_pointer(
        &self,
        display: &str,
        coordinate: Option<(f64, f64)>,
    ) -> Result<Option<(f64, f64)>, ScreenError> {
        let coordinate = coordinate.or_else(|| {
            self.last_pointer.lock().ok().and_then(|last| {
                last.as_ref()
                    .filter(|(id, _, _)| id == display)
                    .map(|(_, u, v)| (*u, *v))
            })
        });
        if let Some((u, v)) = coordinate {
            coordinates(&resolve_display(&self.snapshot, display)?, u, v)?;
        }
        Ok(coordinate)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn macos_action(
        &self,
        display: &str,
        key: Option<super::macos_actions::SystemKey>,
        text: String,
        reply: tokio::sync::oneshot::Sender<Result<(), ScreenError>>,
    ) -> Result<(), &'static str> {
        let action = if let Some(key) = key {
            Action::SystemKey(key)
        } else {
            let focus = super::macos_actions::Focus::current().ok_or("SYSTEM_ACTION_DENIED")?;
            Action::Dictation(text, focus)
        };
        self.enqueue_with_reply(display, action, Some(reply))
            .map_err(|e| e.code())
    }

    pub fn text(&self, display: &str, text: &str) -> Result<(), ScreenError> {
        if text.len() > MAX_TEXT_BYTES || text.contains('\0') {
            return Err(failed("text exceeds input limit or contains NUL"));
        }
        self.enqueue(display, Action::Text(text.to_owned()))
    }
}

impl InputController {
    /// Synchronous, controller-local barrier: flush queued work without revoking
    /// other devices or the host's consent generation.
    pub fn invalidate(&self) {
        self.queue.release(true, false);
        self.token.invalidate();
    }

    /// Drops queued input without revoking control. The live display switch
    /// uses this so old-display work cannot leak onto the new stream while the
    /// controller token and generation stay valid.
    pub fn flush_pending(&self) {
        self.queue.flush();
    }

    /// Re-enumerates displays and replaces the cached snapshot. Existing
    /// queued requests keep their generation and token; the worker revalidates
    /// their display id against the refreshed topology.
    pub fn refresh_displays(&self) -> Result<(), ScreenError> {
        let current = list_displays()?;
        let mut snapshot = self
            .snapshot
            .lock()
            .map_err(|_| failed("display snapshot poisoned"))?;
        *snapshot = current;
        Ok(())
    }
}

impl Drop for InputController {
    fn drop(&mut self) {
        self.invalidate();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
pub(crate) struct InputTestProbe {
    queue: Arc<Queue>,
    token: Arc<ControllerToken>,
}
#[cfg(test)]
impl InputTestProbe {
    pub(crate) fn queued(&self) -> usize {
        self.queue.pending.lock().unwrap().requests.len()
    }
    pub(crate) fn emit(&self) -> bool {
        self.token.emit(|| ()).is_ok()
    }
}
#[cfg(test)]
impl InputController {
    /// Exercise the real queue and native-call barrier without injecting OS input.
    pub(crate) fn for_tests(
        authorized: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> (Self, InputTestProbe) {
        let queue = Arc::new(Queue::default());
        let token = Arc::new(ControllerToken::new(authorized));
        queue
            .push(Request {
                display: "old-display".into(),
                action: Action::Text("queued text".repeat(100)),
                start: Instant::now(),
                reply: None,
                token: token.clone(),
            })
            .unwrap();
        let controller = Self {
            queue: queue.clone(),
            snapshot: Arc::new(Mutex::new(vec![])),
            generation: 0,
            worker: None,
            token: token.clone(),
            last_pointer: Mutex::new(None),
        };
        (controller, InputTestProbe { queue, token })
    }
}

fn same_display(a: &DisplayInfo, b: &DisplayInfo) -> bool {
    a.id == b.id
        && a.name == b.name
        && a.pixel_width == b.pixel_width
        && a.pixel_height == b.pixel_height
        && a.scale == b.scale
        && a.origin_x == b.origin_x
        && a.origin_y == b.origin_y
        && a.is_primary == b.is_primary
}

fn same_topology(left: &[DisplayInfo], right: &[DisplayInfo]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .all(|a| right.iter().any(|b| same_display(a, b)))
}

/// Resolve `id` against the cached snapshot. A topology change (monitor
/// plugged/unplugged/rearranged) refreshes the cache from `current` and keeps
/// going when the target itself still exists; only a vanished target fails.
fn select_display(
    cached: &mut Vec<DisplayInfo>,
    current: Vec<DisplayInfo>,
    id: &str,
) -> Result<(DisplayInfo, bool), ScreenError> {
    if same_topology(cached, &current) {
        return cached
            .iter()
            .find(|display| display.id == id)
            .cloned()
            .map(|display| (display, false))
            .ok_or(ScreenError::DisplayNotFound);
    }
    let found = current
        .iter()
        .find(|display| display.id == id)
        .cloned()
        .ok_or(ScreenError::DisplayNotFound)?;
    *cached = current;
    Ok((found, true))
}

fn resolve_display(
    snapshot: &Mutex<Vec<DisplayInfo>>,
    id: &str,
) -> Result<DisplayInfo, ScreenError> {
    let current = list_displays()?;
    let mut cached = snapshot
        .lock()
        .map_err(|_| failed("display snapshot poisoned"))?;
    let (display, refreshed) = select_display(&mut cached, current, id)?;
    if refreshed {
        log::info!(
            "operation=desktop_display_topology_refreshed display={} displays={}",
            id,
            cached.len()
        );
    }
    Ok(display)
}

fn cached_display(
    snapshot: &Mutex<Vec<DisplayInfo>>,
    id: &str,
) -> Result<DisplayInfo, ScreenError> {
    snapshot
        .lock()
        .map_err(|_| failed("display snapshot poisoned"))?
        .iter()
        .find(|display| display.id == id)
        .cloned()
        .ok_or(ScreenError::DisplayNotFound)
}

/// Native macOS points; origin is already global points, never divide it again.
fn coordinates(display: &DisplayInfo, u: f64, v: f64) -> Result<(i32, i32), ScreenError> {
    map_coordinates(display, u, v, display.scale)
}

fn map_coordinates(
    display: &DisplayInfo,
    u: f64,
    v: f64,
    scale: f64,
) -> Result<(i32, i32), ScreenError> {
    if !u.is_finite()
        || !v.is_finite()
        || !(0.0..=1.0).contains(&u)
        || !(0.0..=1.0).contains(&v)
        || !scale.is_finite()
        || scale <= 0.0
        || display.pixel_width == 0
        || display.pixel_height == 0
    {
        return Err(failed("invalid pointer coordinates or display geometry"));
    }
    let x = (u * f64::from(display.pixel_width))
        .round()
        .min(f64::from(display.pixel_width - 1))
        / scale
        + f64::from(display.origin_x);
    let y = (v * f64::from(display.pixel_height))
        .round()
        .min(f64::from(display.pixel_height - 1))
        / scale
        + f64::from(display.origin_y);
    // Floor keeps a fractional last pixel within the display's logical extent.
    if x < f64::from(i32::MIN)
        || x > f64::from(i32::MAX)
        || y < f64::from(i32::MIN)
        || y > f64::from(i32::MAX)
    {
        return Err(failed("pointer coordinate overflow"));
    }
    Ok((x.floor() as i32, y.floor() as i32))
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native {
    use super::*;
    use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};

    #[cfg(target_os = "macos")]
    mod macos_events {
        use super::{failed, mouse_event_spec, scroll_event_spec, Modifiers, MouseButton};
        use crate::screen::ScreenError;
        use std::ffi::c_void;

        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGEventCreateMouseEvent(
                source: *const c_void,
                event_type: u32,
                x: f64,
                y: f64,
                button: u32,
            ) -> *const c_void;
            fn CGEventCreateScrollWheelEvent2(
                source: *const c_void,
                units: u32,
                wheel_count: u32,
                dy: i32,
                dx: i32,
                dz: i32,
            ) -> *const c_void;
            fn CGEventSetFlags(event: *const c_void, flags: u64);
            fn CGEventSetIntegerValueField(event: *const c_void, field: u32, value: i64);
            fn CGEventPost(tap: u32, event: *const c_void);
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFRelease(value: *const c_void);
        }

        pub(super) fn mouse(
            button: MouseButton,
            down: bool,
            x: i32,
            y: i32,
            click_count: u8,
            modifiers: Modifiers,
        ) -> Result<(), ScreenError> {
            // SAFETY: CoreGraphics owns the event until CFRelease; all arguments
            // are plain validated coordinates and enum-derived constants.
            unsafe {
                let event = CGEventCreateMouseEvent(
                    std::ptr::null(),
                    mouse_event_spec(button, down, click_count, modifiers).event_type,
                    f64::from(x),
                    f64::from(y),
                    mouse_event_spec(button, down, click_count, modifiers).button,
                );
                if event.is_null() {
                    return Err(failed("native desktop input failed"));
                }
                CGEventSetFlags(
                    event,
                    mouse_event_spec(button, down, click_count, modifiers).flags,
                );
                CGEventSetIntegerValueField(
                    event,
                    1,
                    i64::from(mouse_event_spec(button, down, click_count, modifiers).click_count),
                );
                CGEventPost(0, event);
                CFRelease(event);
            }
            Ok(())
        }

        pub(super) fn scroll(
            dx: i32,
            dy: i32,
            pixel: bool,
            modifiers: Modifiers,
        ) -> Result<(), ScreenError> {
            // SAFETY: CoreGraphics owns the event until CFRelease; deltas are
            // bounded before reaching this helper.
            unsafe {
                let spec = scroll_event_spec(dx, dy, pixel, modifiers);
                let event = CGEventCreateScrollWheelEvent2(
                    std::ptr::null(),
                    spec.units,
                    3,
                    spec.wheel1,
                    spec.wheel2,
                    spec.wheel3,
                );
                if event.is_null() {
                    return Err(failed("native desktop input failed"));
                }
                CGEventSetFlags(event, spec.flags);
                CGEventPost(0, event);
                CFRelease(event);
            }
            Ok(())
        }
    }

    pub(super) fn parse_key(value: &str) -> Result<Key, ScreenError> {
        let key = match value {
            "Enter" | "Return" => Key::Return,
            "Escape" | "Esc" => Key::Escape,
            "Tab" => Key::Tab,
            "Backspace" => Key::Backspace,
            "Delete" => Key::Delete,
            "Space" => Key::Space,
            "ArrowLeft" | "Left" => Key::LeftArrow,
            "ArrowRight" | "Right" => Key::RightArrow,
            "ArrowUp" | "Up" => Key::UpArrow,
            "ArrowDown" | "Down" => Key::DownArrow,
            "Home" => Key::Home,
            "End" => Key::End,
            "PageUp" => Key::PageUp,
            "PageDown" => Key::PageDown,
            "Shift" => Key::Shift,
            "Control" | "Ctrl" => Key::Control,
            "Alt" | "Option" => Key::Alt,
            "Meta" | "Command" | "Cmd" => Key::Meta,
            "F1" => Key::F1,
            "F2" => Key::F2,
            "F3" => Key::F3,
            "F4" => Key::F4,
            "F5" => Key::F5,
            "F6" => Key::F6,
            "F7" => Key::F7,
            "F8" => Key::F8,
            "F9" => Key::F9,
            "F10" => Key::F10,
            "F11" => Key::F11,
            "F12" => Key::F12,
            _ => {
                let mut chars = value.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if !c.is_control() => Key::Unicode(c),
                    _ => return Err(failed("unknown key")),
                }
            }
        };
        Ok(key)
    }

    /// How a parsed key is injected on macOS without touching TIS/TSM.
    #[cfg(target_os = "macos")]
    #[derive(Debug, PartialEq)]
    pub(super) enum MacKeyPlan {
        Key(Key),
        Text(char),
        Unsupported,
    }

    /// `Key::Unicode` would make enigo query the keyboard layout (main-thread
    /// only). Chords map to fixed ANSI virtual keycodes; plain characters
    /// (optionally already shifted) are typed as Unicode text.
    #[cfg(target_os = "macos")]
    pub(super) fn macos_key_plan(key: Key, shift: bool, chord: bool) -> MacKeyPlan {
        let Key::Unicode(c) = key else {
            return MacKeyPlan::Key(key);
        };
        if !chord && !shift {
            return MacKeyPlan::Text(c);
        }
        if !chord && c.is_alphabetic() {
            // Shift+letter is just the uppercase character; layout-independent.
            return match c.to_uppercase().next() {
                Some(upper) => MacKeyPlan::Text(upper),
                None => MacKeyPlan::Unsupported,
            };
        }
        match ansi_keycode(c) {
            Some(code) => MacKeyPlan::Key(Key::Other(u32::from(code))),
            None => MacKeyPlan::Unsupported,
        }
    }

    /// US-ANSI virtual keycodes (Carbon `kVK_ANSI_*`), shifted glyphs included.
    #[cfg(target_os = "macos")]
    fn ansi_keycode(c: char) -> Option<u16> {
        let code = match c.to_ascii_lowercase() {
            'a' => 0,
            's' => 1,
            'd' => 2,
            'f' => 3,
            'h' => 4,
            'g' => 5,
            'z' => 6,
            'x' => 7,
            'c' => 8,
            'v' => 9,
            'b' => 11,
            'q' => 12,
            'w' => 13,
            'e' => 14,
            'r' => 15,
            'y' => 16,
            't' => 17,
            '1' | '!' => 18,
            '2' | '@' => 19,
            '3' | '#' => 20,
            '4' | '$' => 21,
            '6' | '^' => 22,
            '5' | '%' => 23,
            '=' | '+' => 24,
            '9' | '(' => 25,
            '7' | '&' => 26,
            '-' | '_' => 27,
            '8' | '*' => 28,
            '0' | ')' => 29,
            ']' | '}' => 30,
            'o' => 31,
            'u' => 32,
            '[' | '{' => 33,
            'i' => 34,
            'p' => 35,
            'l' => 37,
            'j' => 38,
            '\'' | '"' => 39,
            'k' => 40,
            ';' | ':' => 41,
            '\\' | '|' => 42,
            ',' | '<' => 43,
            '/' | '?' => 44,
            'n' => 45,
            'm' => 46,
            '.' | '>' => 47,
            ' ' => 49,
            '`' | '~' => 50,
            _ => return None,
        };
        Some(code)
    }

    fn button(value: MouseButton) -> Button {
        match value {
            MouseButton::Left => Button::Left,
            MouseButton::Right => Button::Right,
            MouseButton::Middle => Button::Middle,
        }
    }

    fn direction(down: bool) -> Direction {
        if down {
            Direction::Press
        } else {
            Direction::Release
        }
    }

    fn emit_with_temporary_modifiers(
        enigo: &mut Enigo,
        queue: &Queue,
        snapshot: &Mutex<Vec<DisplayInfo>>,
        generation: u64,
        request: &Request,
        held: &HeldState,
        modifiers: Modifiers,
        action: impl FnOnce(&mut Enigo) -> Result<(), ScreenError>,
    ) -> Result<(), ScreenError> {
        let temporary = Modifiers {
            ctrl: modifiers.ctrl && !held.modifiers.ctrl,
            alt: modifiers.alt && !held.modifiers.alt,
            shift: modifiers.shift && !held.modifiers.shift,
            meta: modifiers.meta && !held.modifiers.meta,
        };
        let keys = [
            (temporary.ctrl, Key::Control),
            (temporary.alt, Key::Alt),
            (temporary.shift, Key::Shift),
            (temporary.meta, Key::Meta),
        ];
        for (enabled, key) in keys {
            if enabled {
                emit(queue, snapshot, generation, request, 1, || {
                    enigo
                        .key(key, Direction::Press)
                        .map_err(|_| failed("native desktop input failed"))
                })?;
            }
        }
        let result = action(enigo);
        let mut release_error = None;
        for (enabled, key) in keys.into_iter().rev() {
            if enabled {
                let release = emit(queue, snapshot, generation, request, 1, || {
                    enigo
                        .key(key, Direction::Release)
                        .map_err(|_| failed("native desktop input failed"))
                });
                if let Err(error) = release {
                    release_error.get_or_insert(error);
                }
            }
        }
        result.and_then(|()| release_error.map_or(Ok(()), Err))
    }

    /// Releases only keys/buttons tracked in `held`. This deliberately bypasses
    /// Gate, access, display validation, and the event limiter: revocation must
    /// finish cleanup before the gate is made invalid, even when permissions or
    /// the display have already disappeared.
    fn release_owned(
        enigo: &mut Enigo,
        held: &mut HeldState,
        modifiers_only: bool,
    ) -> Result<(), ScreenError> {
        let mut first_error = None;
        let temporary = held.temporary_modifiers.values().fold(
            Modifiers::default(),
            |mut merged, modifiers| {
                merged.ctrl |= modifiers.ctrl;
                merged.alt |= modifiers.alt;
                merged.shift |= modifiers.shift;
                merged.meta |= modifiers.meta;
                merged
            },
        );
        let modifiers = [
            (held.modifiers.ctrl || temporary.ctrl, Key::Control),
            (held.modifiers.alt || temporary.alt, Key::Alt),
            (held.modifiers.shift || temporary.shift, Key::Shift),
            (held.modifiers.meta || temporary.meta, Key::Meta),
        ];
        for (enabled, modifier) in modifiers.into_iter().rev() {
            if enabled {
                if enigo.key(modifier, Direction::Release).is_ok() {
                    match modifier {
                        Key::Control => held.modifiers.ctrl = false,
                        Key::Alt => held.modifiers.alt = false,
                        Key::Shift => held.modifiers.shift = false,
                        Key::Meta => held.modifiers.meta = false,
                        _ => {}
                    }
                } else if first_error.is_none() {
                    first_error = Some(failed("native desktop input failed"));
                }
            }
        }
        held.modifiers = Modifiers::default();
        held.temporary_modifiers.clear();
        if !modifiers_only {
            let buttons: Vec<_> = held.buttons.iter().copied().collect();
            for value in buttons {
                if enigo.button(button(value), Direction::Release).is_ok() {
                    held.buttons.remove(&value);
                } else if first_error.is_none() {
                    first_error = Some(failed("native desktop input failed"));
                }
            }
            let keys: Vec<_> = held.keys.iter().cloned().collect();
            for value in keys {
                match parse_key(&value) {
                    Ok(key) if enigo.key(key, Direction::Release).is_ok() => {
                        held.keys.remove(&value);
                    }
                    _ if first_error.is_none() => {
                        first_error = Some(failed("native desktop input failed"));
                    }
                    _ => {}
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    // Reserve a conservative upper bound per Enigo call, including Unicode's
    // two UTF-16 down/up pairs on Windows. Clicks are explicitly split instead
    // of using native click batching. The budget is shared by ALL controllers.
    fn emit(
        queue: &Queue,
        snapshot: &Mutex<Vec<DisplayInfo>>,
        generation: u64,
        request: &Request,
        cost: usize,
        call: impl FnOnce() -> Result<(), ScreenError>,
    ) -> Result<(), ScreenError> {
        loop {
            let mut gate = global().lock().map_err(|_| failed("input gate poisoned"))?;
            gate.check(generation)?;
            if queue
                .pending
                .lock()
                .map_err(|_| failed("input queue poisoned"))?
                .stopped
            {
                return Err(failed("input worker stopped"));
            }
            access()?;
            resolve_display(snapshot, &request.display)?;
            let delay = gate.limiter.delay(Instant::now(), cost);
            if delay.is_zero() {
                let result = match request.token.emit(call) {
                    Ok(result) => result,
                    Err(error) => {
                        // Principal revocation is controller-local, not a reason
                        // for the worker to disarm every other controller.
                        queue.stop();
                        Err(error)
                    }
                };
                // Timestamp after return: even a slow OS call cannot weaken the
                // rolling-window guarantee. Failed/partial calls consume budget.
                gate.limiter.record(Instant::now(), cost);
                return result;
            }
            drop(gate);
            let pending = queue
                .pending
                .lock()
                .map_err(|_| failed("input queue poisoned"))?;
            if pending.stopped {
                return Err(failed("input worker stopped"));
            }
            if pending.release_requested {
                return Err(failed("desktop input release requested"));
            }
            let _ = queue
                .wake
                .wait_timeout(pending, delay)
                .map_err(|_| failed("input queue poisoned"))?;
        }
    }

    fn execute(
        enigo: &mut Enigo,
        queue: &Queue,
        snapshot: &Mutex<Vec<DisplayInfo>>,
        generation: u64,
        request: &Request,
        held: &mut HeldState,
    ) -> Result<(), ScreenError> {
        let mut send = |cost, call: &mut dyn FnMut(&mut Enigo) -> enigo::InputResult<()>| {
            emit(queue, snapshot, generation, request, cost, || {
                call(enigo).map_err(|_| failed("native desktop input failed"))
            })
        };
        match &request.action {
            Action::Pointer(u, v) => {
                let display = cached_display(snapshot, &request.display)?;
                #[cfg(target_os = "macos")]
                let (x, y) = coordinates(&display, *u, *v)?;
                // Windows xcap origins and SendInput coordinates are physical
                // pixels. Do not apply macOS's point conversion on this path.
                #[cfg(target_os = "windows")]
                let (x, y) = map_coordinates(&display, *u, *v, 1.0)?;
                send(1, &mut |e| e.move_mouse(x, y, Coordinate::Abs))
            }
            Action::Button(value, down) => {
                send(1, &mut |e| e.button(button(*value), direction(*down)))
            }
            Action::ButtonV2(value, down, coordinate, modifiers) => {
                let merged = held.merge(*modifiers);
                #[cfg(target_os = "macos")]
                if let Some((u, v)) = coordinate {
                    let display = cached_display(snapshot, &request.display)?;
                    let (x, y) = coordinates(&display, *u, *v)?;
                    let result = emit(queue, snapshot, generation, request, 1, || {
                        macos_events::mouse(*value, *down, x, y, 1, merged)
                    });
                    if result.is_ok() {
                        if *down {
                            held.buttons.insert(*value);
                        } else {
                            held.buttons.remove(value);
                        }
                    }
                    return result;
                }
                let result = emit_with_temporary_modifiers(
                    enigo,
                    queue,
                    snapshot,
                    generation,
                    request,
                    held,
                    merged,
                    |e| {
                        emit(queue, snapshot, generation, request, 1, || {
                            e.button(button(*value), direction(*down))
                                .map_err(|_| failed("native desktop input failed"))
                        })
                    },
                );
                if result.is_ok() {
                    if *down {
                        held.buttons.insert(*value);
                    } else {
                        held.buttons.remove(value);
                    }
                }
                result
            }
            Action::Click(value, count) => {
                for down in click_directions(*count)? {
                    send(1, &mut |e| e.button(button(*value), direction(down)))?;
                }
                Ok(())
            }
            Action::ClickV2(value, count, coordinate, modifiers) => {
                let merged = held.merge(*modifiers);
                let effective_count = held.click_count(*value, *coordinate, *count, request.start);
                #[cfg(target_os = "macos")]
                if let Some((u, v)) = coordinate {
                    let display = cached_display(snapshot, &request.display)?;
                    let (x, y) = coordinates(&display, *u, *v)?;
                    for (down, click_count) in click_sequence(effective_count)? {
                        emit(queue, snapshot, generation, request, 1, || {
                            macos_events::mouse(*value, down, x, y, click_count, merged)
                        })?;
                    }
                    return Ok(());
                }
                emit_with_temporary_modifiers(
                    enigo,
                    queue,
                    snapshot,
                    generation,
                    request,
                    held,
                    merged,
                    |e| {
                        for (down, _) in click_sequence(effective_count)? {
                            emit(queue, snapshot, generation, request, 1, || {
                                e.button(button(*value), direction(down))
                                    .map_err(|_| failed("native desktop input failed"))
                            })?;
                        }
                        Ok(())
                    },
                )
            }
            Action::Scroll(dx, dy) => {
                if *dx != 0 {
                    send(1, &mut |e| e.scroll(*dx, Axis::Horizontal))?;
                }
                if *dy != 0 {
                    send(1, &mut |e| e.scroll(*dy, Axis::Vertical))?;
                }
                Ok(())
            }
            Action::ScrollV2(dx, dy, pixel, modifiers) => {
                let merged = held.merge(*modifiers);
                #[cfg(target_os = "macos")]
                {
                    return emit(queue, snapshot, generation, request, 1, || {
                        macos_events::scroll(*dx, *dy, *pixel, merged)
                    });
                }
                #[cfg(not(target_os = "macos"))]
                {
                    if *dx != 0 {
                        send(1, &mut |e| e.scroll(*dx, Axis::Horizontal))?;
                    }
                    if *dy != 0 {
                        send(1, &mut |e| e.scroll(*dy, Axis::Vertical))?;
                    }
                    Ok(())
                }
            }
            Action::Modifiers { target } => {
                let previous = held.modifiers;
                let transitions = [
                    (Key::Control, previous.ctrl, target.ctrl),
                    (Key::Alt, previous.alt, target.alt),
                    (Key::Shift, previous.shift, target.shift),
                    (Key::Meta, previous.meta, target.meta),
                ];
                for (modifier, was_down, should_down) in transitions {
                    if !was_down && should_down {
                        send(1, &mut |e| e.key(modifier, Direction::Press))?;
                        match modifier {
                            Key::Control => held.modifiers.ctrl = true,
                            Key::Alt => held.modifiers.alt = true,
                            Key::Shift => held.modifiers.shift = true,
                            Key::Meta => held.modifiers.meta = true,
                            _ => {}
                        }
                    }
                }
                for (modifier, was_down, should_down) in transitions.into_iter().rev() {
                    if was_down && !should_down {
                        send(1, &mut |e| e.key(modifier, Direction::Release))?;
                        match modifier {
                            Key::Control => held.modifiers.ctrl = false,
                            Key::Alt => held.modifiers.alt = false,
                            Key::Shift => held.modifiers.shift = false,
                            Key::Meta => held.modifiers.meta = false,
                            _ => {}
                        }
                    }
                }
                Ok(())
            }
            Action::ReleaseHeld { modifiers_only } => {
                let modifiers = held.modifiers;
                let modifier_keys = [
                    (modifiers.ctrl, Key::Control),
                    (modifiers.alt, Key::Alt),
                    (modifiers.shift, Key::Shift),
                    (modifiers.meta, Key::Meta),
                ];
                for (enabled, modifier) in modifier_keys.into_iter().rev() {
                    if enabled {
                        send(1, &mut |e| e.key(modifier, Direction::Release))?;
                    }
                }
                held.modifiers = Modifiers::default();
                if !*modifiers_only {
                    let buttons: Vec<_> = held.buttons.iter().copied().collect();
                    for button_value in buttons {
                        send(1, &mut |e| {
                            e.button(button(button_value), Direction::Release)
                        })?;
                        held.buttons.remove(&button_value);
                    }
                    let keys: Vec<_> = held.keys.iter().cloned().collect();
                    for value in keys {
                        let key = parse_key(&value)?;
                        send(1, &mut |e| e.key(key, Direction::Release))?;
                        held.keys.remove(&value);
                    }
                }
                Ok(())
            }
            Action::Key(value, down, modifiers, physical) => {
                let key = parse_key(value)?;
                // macOS: enigo resolves `Key::Unicode` through TIS/TSM keyboard
                // layout APIs, which assert the main dispatch queue (SIGTRAP on
                // macOS 27 from this worker thread). Never hand it a Unicode key.
                let merged = held.merge(*modifiers);
                #[cfg(target_os = "macos")]
                let key = match macos_key_plan(
                    key,
                    merged.shift,
                    *physical || merged.ctrl || merged.alt || merged.meta,
                ) {
                    MacKeyPlan::Key(key) => key,
                    MacKeyPlan::Text(c) => {
                        // Plain character: CGEvent Unicode string, layout-independent.
                        // Only the press types; the release has nothing to undo.
                        if !*down {
                            return Ok(());
                        }
                        let mut buffer = [0; 4];
                        let character = c.encode_utf8(&mut buffer);
                        return send(4, &mut |e| e.text(character));
                    }
                    MacKeyPlan::Unsupported => return Err(failed("unsupported shortcut key")),
                };
                let temporary = if *down && !*physical {
                    Modifiers {
                        ctrl: modifiers.ctrl && !held.modifiers.ctrl,
                        alt: modifiers.alt && !held.modifiers.alt,
                        shift: modifiers.shift && !held.modifiers.shift,
                        meta: modifiers.meta && !held.modifiers.meta,
                    }
                } else if !*down && !*physical {
                    held.temporary_modifiers
                        .get(value)
                        .copied()
                        .unwrap_or(Modifiers::default())
                } else {
                    Modifiers::default()
                };
                let modifier_keys = [
                    (temporary.ctrl, Key::Control),
                    (temporary.alt, Key::Alt),
                    (temporary.shift, Key::Shift),
                    (temporary.meta, Key::Meta),
                ];
                if *down && !*physical {
                    // Keep temporary modifiers held between the key edges. The
                    // release edge emits the main key first, then releases only
                    // these temporary modifiers (never the session-held ones).
                    for (enabled, modifier) in modifier_keys {
                        if enabled && modifier != key {
                            send(1, &mut |e| e.key(modifier, Direction::Press))?;
                        }
                    }
                    held.temporary_modifiers.insert(value.clone(), temporary);
                }
                send(
                    if matches!(key, Key::Unicode(_)) { 4 } else { 1 },
                    &mut |e| e.key(key, direction(*down)),
                )?;
                if *physical {
                    if *down {
                        held.keys.insert(value.clone());
                    } else {
                        held.keys.remove(value);
                    }
                }
                if !*down && !*physical {
                    for (enabled, modifier) in modifier_keys.into_iter().rev() {
                        if enabled && modifier != key {
                            send(1, &mut |e| e.key(modifier, Direction::Release))?;
                        }
                    }
                    held.temporary_modifiers.remove(value);
                }
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Action::SystemKey(key) => emit(queue, snapshot, generation, request, 2, || {
                super::super::macos_actions::perform(*key)
                    .then_some(())
                    .ok_or_else(|| failed("system action refused"))
            }),
            #[cfg(target_os = "macos")]
            Action::Dictation(text, focus) => {
                // Enigo uses one Unicode event per short batch on macOS. Keep
                // batches below its 20-character native limit (max 16 UTF-16
                // units here) and recheck focus before each actual emission.
                let mut start = 0;
                for end in text
                    .char_indices()
                    .map(|(i, _)| i)
                    .skip(8)
                    .step_by(8)
                    .chain(std::iter::once(text.len()))
                {
                    emit(queue, snapshot, generation, request, 4, || {
                        if !focus.still_current() {
                            return Err(failed("dictation focus changed"));
                        }
                        enigo
                            .text(&text[start..end])
                            .map_err(|_| failed("native desktop input failed"))
                    })?;
                    start = end;
                }
                Ok(())
            }
            Action::Text(text) => {
                for c in text.chars() {
                    let mut buffer = [0; 4];
                    let character = c.encode_utf8(&mut buffer);
                    send(4, &mut |e| e.text(character))?;
                }
                Ok(())
            }
        }
    }

    pub(super) fn run(
        queue: Arc<Queue>,
        snapshot: Arc<Mutex<Vec<DisplayInfo>>>,
        generation: u64,
        ready: std::sync::mpsc::SyncSender<Result<(), ScreenError>>,
    ) {
        // Enigo must be constructed AND dropped on this thread. Its normal Drop
        // injects releases; explicitly disable that to preserve kill semantics.
        let settings = Settings {
            release_keys_when_dropped: false,
            open_prompt_to_get_permissions: false,
            ..Settings::default()
        };
        let mut enigo = match Enigo::new(&settings) {
            Ok(enigo) => enigo,
            Err(_) => {
                let _ = ready.send(Err(failed("native desktop input unavailable")));
                queue.stop();
                return;
            }
        };
        if !queue.worker_started() {
            let _ = ready.send(Err(failed("desktop input worker stopped")));
            return;
        }
        if ready.send(Ok(())).is_err() {
            queue.stop();
            queue.worker_finished();
            return;
        }
        let mut held = HeldState::default();
        let mut last_activity = Instant::now();
        loop {
            let next = if queue.input_v2.load(std::sync::atomic::Ordering::Acquire)
                && (!held.modifiers.eq(&Modifiers::default())
                    || !held.buttons.is_empty()
                    || !held.keys.is_empty()
                    || !held.temporary_modifiers.is_empty())
            {
                QueueWait::from_queue(&queue, INPUT_LEASE.saturating_sub(last_activity.elapsed()))
            } else {
                queue.next_interruptible()
            };
            let mut request = match next {
                QueueWait::Request(request) => request,
                QueueWait::Release(stop, modifiers_only) => {
                    let result = release_owned(&mut enigo, &mut held, modifiers_only);
                    audit("desktop_input_release", Instant::now(), &result);
                    queue.complete_release(stop);
                    if stop {
                        queue.worker_finished();
                        return;
                    }
                    if result.is_err() {
                        revoke_generation(generation, &queue);
                        queue.worker_finished();
                        return;
                    }
                    last_activity = Instant::now();
                    continue;
                }
                QueueWait::Timeout => {
                    let result = release_owned(&mut enigo, &mut held, false);
                    audit("desktop_input_release", Instant::now(), &result);
                    if result.is_err() {
                        log::warn!("operation=desktop_input_release stable_code=INPUT_FAILED");
                    }
                    last_activity = Instant::now();
                    continue;
                }
                QueueWait::Stopped => break,
            };
            last_activity = Instant::now();
            let result = execute(
                &mut enigo, &queue, &snapshot, generation, &request, &mut held,
            );
            audit(request.operation(), request.start, &result);
            if let Some(reply) = request.reply.take() {
                // Expected OS/focus denial is an action result, not a global
                // kill switch. The next action still runs all admission checks.
                let _ = reply.send(result);
            } else if result.is_err() {
                let release_result = release_owned(&mut enigo, &mut held, false);
                if let Some((stop, modifiers_only)) = queue.pending_release() {
                    let pending_result = release_owned(&mut enigo, &mut held, modifiers_only);
                    queue.complete_release(stop);
                    if pending_result.is_err() {
                        log::warn!("operation=desktop_input_release stable_code=INPUT_FAILED");
                    }
                    if stop {
                        request.token.invalidate();
                        queue.worker_finished();
                        return;
                    }
                }
                request.token.invalidate();
                revoke_generation(generation, &queue);
                if release_result.is_err() {
                    log::warn!("operation=desktop_input_release stable_code=INPUT_FAILED");
                }
                queue.worker_finished();
                return;
            }
        }
        queue.worker_finished();
    }
}

#[cfg(test)]
mod v2_tests {
    use super::*;

    fn display() -> DisplayInfo {
        DisplayInfo {
            id: "retina".into(),
            name: "Retina".into(),
            pixel_width: 2880,
            pixel_height: 1800,
            scale: 2.0,
            origin_x: 0,
            origin_y: 0,
            is_primary: true,
        }
    }

    #[test]
    fn v2_mouse_event_specs_preserve_buttons_counts_and_modifiers() {
        let modifiers = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        assert_eq!(
            mouse_event_spec(MouseButton::Right, true, 1, modifiers),
            MouseEventSpec {
                event_type: 3,
                button: 1,
                click_count: 1,
                flags: 1 << 19
            }
        );
        assert_eq!(
            mouse_event_spec(MouseButton::Right, false, 1, modifiers).event_type,
            4
        );
        assert_eq!(
            mouse_event_spec(MouseButton::Middle, true, 2, modifiers).button,
            2
        );
    }

    #[test]
    fn v2_scroll_event_specs_use_event2_axes_units_and_direction() {
        let spec = scroll_event_spec(
            7,
            30,
            true,
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        );
        assert_eq!(spec.units, 0);
        assert_eq!((spec.wheel1, spec.wheel2, spec.wheel3), (-30, -7, 0));
        assert_eq!(spec.flags, 1 << 17);
        assert_eq!(
            scroll_event_spec(7, 30, false, Modifiers::default()).units,
            1
        );
    }

    #[test]
    fn v2_click_sequence_increments_click_count_per_press_release_pair() {
        assert_eq!(
            click_sequence(2).unwrap(),
            vec![(true, 1), (false, 1), (true, 2), (false, 2)]
        );
    }

    #[test]
    fn v2_click_count_uses_button_time_and_distance() {
        let start = Instant::now();
        let mut held = HeldState::default();
        assert_eq!(
            held.click_count(MouseButton::Left, Some((0.5, 0.5)), 1, start),
            1
        );
        assert_eq!(
            held.click_count(
                MouseButton::Left,
                Some((0.505, 0.505)),
                1,
                start + Duration::from_millis(400)
            ),
            2
        );
        assert_eq!(
            held.click_count(
                MouseButton::Right,
                Some((0.505, 0.505)),
                1,
                start + Duration::from_millis(450)
            ),
            1
        );
        assert_eq!(
            held.click_count(
                MouseButton::Left,
                Some((0.505, 0.505)),
                1,
                start + Duration::from_millis(950)
            ),
            1
        );
    }

    #[test]
    fn v2_lease_clock_and_release_recorder_are_deterministic() {
        let start = Instant::now();
        assert!(!input_lease_expired(
            start,
            start + INPUT_LEASE - Duration::from_nanos(1)
        ));
        assert!(input_lease_expired(start, start + INPUT_LEASE));
        assert_eq!(
            release_order(
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::default()
                },
                2,
                1,
                false
            ),
            vec![
                ReleaseKind::Modifier,
                ReleaseKind::Modifier,
                ReleaseKind::Button,
                ReleaseKind::Button,
                ReleaseKind::Key
            ]
        );
        assert_eq!(
            release_order(
                Modifiers {
                    ctrl: true,
                    ..Modifiers::default()
                },
                2,
                1,
                true
            ),
            vec![ReleaseKind::Modifier]
        );
    }

    #[test]
    fn v2_modifier_flags_are_union_of_message_and_held_state() {
        let merged = merge_modifiers(
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        );
        assert_eq!(
            merged,
            Modifiers {
                alt: true,
                shift: true,
                ..Modifiers::default()
            }
        );
    }

    // Regression: enigo's `Key::Unicode` path calls TIS/TSM off the main
    // thread and SIGTRAPs the whole app on macOS. No plan may contain it.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_key_plan_never_hands_enigo_a_unicode_key() {
        use enigo::Key;
        use native::{macos_key_plan, parse_key, MacKeyPlan};
        let plan = |code: &str, shift: bool, chord: bool| {
            macos_key_plan(parse_key(code).unwrap(), shift, chord)
        };
        assert_eq!(plan("a", false, false), MacKeyPlan::Text('a'));
        assert_eq!(plan("中", false, false), MacKeyPlan::Text('中'));
        assert_eq!(plan("a", true, false), MacKeyPlan::Text('A'));
        assert_eq!(plan("c", false, true), MacKeyPlan::Key(Key::Other(8)));
        assert_eq!(plan("C", true, true), MacKeyPlan::Key(Key::Other(8)));
        assert_eq!(plan("/", true, false), MacKeyPlan::Key(Key::Other(44)));
        assert_eq!(plan("中", false, true), MacKeyPlan::Unsupported);
        assert_eq!(plan("Enter", false, true), MacKeyPlan::Key(Key::Return));
        for c in (0x20u8..0x7f).map(char::from) {
            for (shift, chord) in [(false, false), (true, false), (false, true), (true, true)] {
                let result = macos_key_plan(Key::Unicode(c), shift, chord);
                assert!(
                    !matches!(result, MacKeyPlan::Key(Key::Unicode(_))),
                    "{c:?} shift={shift} chord={chord} reached enigo as Unicode"
                );
                if chord {
                    assert!(matches!(result, MacKeyPlan::Key(Key::Other(_))), "{c:?}");
                }
            }
        }
    }

    #[test]
    fn retina_pixels_become_points_and_edges_stay_inside() {
        let d = display();
        assert_eq!(coordinates(&d, 0.5, 0.5).unwrap(), (720, 450));
        assert_eq!(coordinates(&d, 1.0, 1.0).unwrap(), (1439, 899));
    }

    #[test]
    fn negative_origin_is_already_global_points() {
        let mut d = display();
        d.origin_x = -1440;
        d.origin_y = -900;
        assert_eq!(coordinates(&d, 0.5, 0.5).unwrap(), (-720, -450));
        assert_eq!(coordinates(&d, 0.0, 0.0).unwrap(), (-1440, -900));
    }

    #[test]
    fn invalid_coordinates_are_rejected_not_clamped() {
        let mut d = display();
        for (u, v) in [
            (-0.01, 0.5),
            (1.01, 0.5),
            (f64::NAN, 0.0),
            (0.0, f64::INFINITY),
        ] {
            assert!(coordinates(&d, u, v).is_err());
        }
        d.scale = 0.0;
        assert!(coordinates(&d, 0.5, 0.5).is_err());
    }

    #[test]
    fn topology_change_refreshes_cache_and_keeps_the_requested_display() {
        let retina = display();
        let mut cached = vec![retina.clone()];
        let (found, refreshed) =
            select_display(&mut cached, vec![retina.clone()], "retina").unwrap();
        assert_eq!(found, retina);
        assert!(!refreshed, "an unchanged topology must not re-enumerate");

        // A monitor was plugged in: the target survives and the cache refreshes.
        let mut second = display();
        second.id = "second".into();
        second.name = "Second".into();
        second.is_primary = false;
        second.origin_x = 2880;
        let (found, refreshed) =
            select_display(&mut cached, vec![retina.clone(), second.clone()], "retina").unwrap();
        assert_eq!(found, retina);
        assert!(refreshed);
        assert_eq!(cached.len(), 2);

        // Monitors were rearranged: the target keeps working with its new origin.
        let mut moved = retina.clone();
        moved.origin_x = -2880;
        let (found, refreshed) =
            select_display(&mut cached, vec![moved.clone(), second.clone()], "retina").unwrap();
        assert_eq!(found, moved);
        assert!(refreshed);
        assert_eq!(cached[0].origin_x, -2880);
    }

    #[test]
    fn only_a_vanished_target_or_unknown_id_is_display_not_found() {
        let retina = display();
        let mut cached = vec![retina.clone()];
        let mut second = display();
        second.id = "second".into();
        second.name = "Second".into();
        second.is_primary = false;
        second.origin_x = 2880;
        assert_eq!(
            select_display(&mut cached, vec![second], "retina").unwrap_err(),
            ScreenError::DisplayNotFound
        );
        assert_eq!(
            select_display(&mut cached, vec![retina], "missing").unwrap_err(),
            ScreenError::DisplayNotFound
        );
    }

    #[test]
    fn flush_pending_discards_queue_but_keeps_the_controller_token() {
        let (controller, probe) = InputController::for_tests(None);
        assert_eq!(probe.queued(), 1);
        controller.flush_pending();
        assert_eq!(probe.queued(), 0);
        assert!(
            probe.emit(),
            "flushing a display switch must not revoke control"
        );
    }

    #[test]
    fn clicks_validate_count_and_budget_each_native_transition() {
        let controller = InputController {
            queue: Arc::new(Queue::default()),
            snapshot: Arc::new(Mutex::new(vec![display()])),
            generation: 0,
            worker: None,
            token: Arc::new(ControllerToken::new(None)),
            last_pointer: Mutex::new(None),
        };
        for count in [0, 4, u8::MAX] {
            assert!(controller
                .click("retina", &MouseButton::Left, count)
                .is_err());
            assert!(click_directions(count).is_err());
        }
        for count in 1..=3 {
            let directions: Vec<_> = click_directions(count).unwrap().collect();
            assert_eq!(directions.len(), usize::from(count) * 2);
            for (index, down) in directions.iter().enumerate() {
                assert_eq!(*down, index % 2 == 0);
            }
        }
        let mut limiter = Limiter::default();
        let now = Instant::now();
        for _ in 0..20 {
            for _ in click_directions(3).unwrap() {
                assert_eq!(limiter.delay(now, 1), Duration::ZERO);
                limiter.record(now, 1);
            }
        }
        assert_eq!(limiter.events.len(), 120);
        assert_eq!(limiter.delay(now, 1), RATE_WINDOW);
    }

    #[test]
    fn enigo_debug_logging_fails_closed_for_every_actual_target() {
        assert!(private_logging(|_| false).is_ok());
        assert!(private_logging(|target| target == "unrelated_application").is_ok());
        for blocked_target in ENIGO_LOG_TARGETS {
            let error = private_logging(|target| target == *blocked_target).unwrap_err();
            assert!(matches!(error, ScreenError::InputFailed(_)));
            if let ScreenError::InputFailed(message) = error {
                assert_eq!(
                    message,
                    "disable enigo debug logging before enabling desktop input"
                );
            }
        }
        #[cfg(target_os = "macos")]
        assert!(ENIGO_LOG_TARGETS.contains(&"enigo::platform::macos_impl"));
        #[cfg(target_os = "windows")]
        assert!(ENIGO_LOG_TARGETS.contains(&"enigo::platform::win_impl"));
    }

    #[test]
    fn rolling_limiter_counts_native_events_not_requests() {
        let mut limiter = Limiter::default();
        let now = Instant::now();
        for _ in 0..30 {
            assert_eq!(limiter.delay(now, 4), Duration::ZERO);
            limiter.record(now, 4);
        }
        assert_eq!(limiter.delay(now, 1), RATE_WINDOW);
        assert_eq!(
            limiter.delay(now + Duration::from_millis(999), 4),
            Duration::from_millis(1)
        );
        assert_eq!(limiter.delay(now + RATE_WINDOW, 4), Duration::ZERO);
        assert!(limiter.events.is_empty());
    }

    #[test]
    fn kill_cancels_queue_and_old_generation_without_native_input() {
        let queue = Arc::new(Queue::default());
        let mut gate = Gate::default();
        assert!(gate.check(0).is_err());
        gate.armed = true;
        let generation = gate.generation;
        gate.queues.push(Arc::downgrade(&queue));
        queue
            .push(Request {
                display: "retina".into(),
                action: Action::Pointer(0.5, 0.5),
                start: Instant::now(),
                reply: None,
                token: Arc::new(ControllerToken::new(None)),
            })
            .unwrap();
        gate.disarm();
        assert!(queue.next().is_none());
        assert!(gate.check(generation).is_err());
        gate.armed = true;
        assert!(gate.check(generation).is_err());
        assert!(gate.check(gate.generation).is_ok());
        assert!(queue
            .push(Request {
                display: "retina".into(),
                action: Action::Click(MouseButton::Left, 1),
                start: Instant::now(),
                reply: None,
                token: Arc::new(ControllerToken::new(None)),
            })
            .is_err());
    }

    #[test]
    fn public_kill_waits_for_inflight_call_and_stale_worker_cannot_revoke_rearm() {
        use std::sync::mpsc;
        let queue = Arc::new(Queue::default());
        let generation = {
            let mut gate = global().lock().unwrap();
            gate.armed = true;
            gate.queues.push(Arc::downgrade(&queue));
            gate.generation
        };
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let in_flight = std::thread::spawn(move || {
            let gate = global().lock().unwrap();
            gate.check(generation).unwrap();
            // Stand in for a native call, without creating Enigo or an event.
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        entered_rx.recv().unwrap();
        let (requested_tx, requested_rx) = mpsc::channel();
        let (stopped_tx, stopped_rx) = mpsc::channel();
        let stop = std::thread::spawn(move || {
            requested_tx.send(()).unwrap();
            kill_switch();
            stopped_tx.send(()).unwrap();
        });
        requested_rx.recv().unwrap();
        assert!(stopped_rx.try_recv().is_err());
        release_tx.send(()).unwrap();
        stopped_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        in_flight.join().unwrap();
        stop.join().unwrap();
        {
            let mut gate = global().lock().unwrap();
            assert!(!gate.armed);
            assert!(gate.check(generation).is_err());
            assert!(queue.pending.lock().unwrap().stopped);
            // Emulate a fresh trusted consent without invoking native permission
            // helpers; this is only state-machine verification.
            gate.armed = true;
        }
        revoke_generation(generation, &queue);
        let mut gate = global().lock().unwrap();
        assert!(gate.armed, "old worker must not revoke the new generation");
        assert!(gate.check(generation).is_err());
        gate.disarm();
    }

    #[test]
    fn invalidated_controller_token_blocks_dequeued_work() {
        let (controller, probe) = InputController::for_tests(None);
        let request = controller.queue.next().unwrap();
        assert!(probe.emit());
        controller.invalidate();
        assert_eq!(probe.queued(), 0);
        let emitted = std::sync::atomic::AtomicBool::new(false);
        assert!(request
            .token
            .emit(|| emitted.store(true, std::sync::atomic::Ordering::SeqCst))
            .is_err());
        assert!(!emitted.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn principal_guard_stops_long_text_before_next_native_emit() {
        let authorized = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let check = authorized.clone();
        let (controller, probe) = InputController::for_tests(Some(Arc::new(move || {
            check.load(std::sync::atomic::Ordering::SeqCst)
        })));
        assert!(probe.emit());
        authorized.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(!probe.emit());
        authorized.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!probe.emit(), "scope regrant cannot revive the old token");
        drop(controller);
        assert_eq!(probe.queued(), 0);
    }

    #[test]
    fn pointer_coalescing_preserves_button_barriers_and_bounds() {
        let queue = Queue::default();
        let push = |action| {
            queue.push(Request {
                display: "retina".into(),
                action,
                start: Instant::now(),
                reply: None,
                token: Arc::new(ControllerToken::new(None)),
            })
        };
        push(Action::Pointer(0.1, 0.1)).unwrap();
        push(Action::Pointer(0.2, 0.2)).unwrap();
        push(Action::Button(MouseButton::Left, true)).unwrap();
        push(Action::Pointer(0.3, 0.3)).unwrap();
        assert_eq!(queue.pending.lock().unwrap().requests.len(), 3);
        assert!(matches!(
            queue.next().unwrap().action,
            Action::Pointer(0.2, 0.2)
        ));
        for _ in 0..QUEUE_CAPACITY - 2 {
            push(Action::Click(MouseButton::Left, 1)).unwrap();
        }
        assert!(push(Action::Click(MouseButton::Left, 1)).is_err());
        queue.stop();
    }
}
