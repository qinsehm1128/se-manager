//! Bounded, generation-scoped desktop input. The host must explicitly `rearm`
//! after consent, then create a fresh controller. Success means queue admission,
//! not delivery; asynchronous failures revoke the entire input generation.
//!
//! A controller releases the modifiers, keys and buttons it pressed when it
//! ends, loses permission or, once `inputV2` is negotiated, stays silent for
//! `INPUT_LEASE`. Revocation returns only after that release, and no native
//! call follows it. The kill switch leaves mouse buttons down, because
//! releasing one would drop whatever is being dragged.

use super::{list_displays, supported, DisplayInfo, ScreenError};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod worker;

const QUEUE_CAPACITY: usize = 64;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_NATIVE_EVENTS: usize = 120;
const RATE_WINDOW: Duration = Duration::from_secs(1);
const INPUT_LEASE: Duration = Duration::from_secs(10);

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

impl Modifiers {
    fn union(self, other: Self) -> Self {
        Self {
            ctrl: self.ctrl || other.ctrl,
            alt: self.alt || other.alt,
            shift: self.shift || other.shift,
            meta: self.meta || other.meta,
        }
    }
}

/// Largest wheel step per axis, for one message and for merged ones.
fn scroll_limit(pixel: bool) -> u32 {
    if pixel {
        4000
    } else {
        120
    }
}

/// Input state stays consistent across a panic, so a poisoned lock must not
/// disable the kill switch or block a later `rearm`.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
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
    generation: u64,
    limiter: Limiter,
    /// Includes revoked controllers whose worker is still releasing input.
    queues: Vec<Weak<Queue>>,
}

impl Gate {
    fn check(&self, generation: u64) -> Result<(), ScreenError> {
        if self.armed && self.generation == generation {
            Ok(())
        } else {
            Err(failed(
                "desktop input is disarmed; rearm and create a new controller",
            ))
        }
    }

    fn disarm(&mut self) {
        self.close_all(true);
    }

    /// Ends the generation and closes every controller. Each worker then
    /// releases its own held input; `Queue::join` waits for that.
    fn close_all(&mut self, release_buttons: bool) -> Vec<Arc<Queue>> {
        self.armed = false;
        self.generation = self.generation.wrapping_add(1);
        // Do not reset the limiter: kill/rearm cannot bypass the global budget.
        let queues: Vec<_> = self.queues.iter().filter_map(Weak::upgrade).collect();
        for queue in &queues {
            queue.close(release_buttons);
        }
        queues
    }

    /// A worker that failed revokes its own generation only. One that was
    /// already closed, or outlived by a rearm, must not disarm its successor.
    fn revoke_generation(&mut self, generation: u64, queue: &Queue) {
        if self.generation == generation && !lock(&queue.pending).stopped {
            self.disarm();
        }
    }
}

fn global() -> &'static Mutex<Gate> {
    static GATE: OnceLock<Mutex<Gate>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(Gate::default()))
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

#[cfg(test)]
fn revoke_generation(generation: u64, queue: &Queue) {
    lock(global()).revoke_generation(generation, queue);
}

/// Synchronous revocation barrier. Queued work is discarded, each worker
/// releases the modifiers and keys it pressed, and once this returns no
/// old-generation native call can start. The gate is not held while waiting,
/// because a worker needs it to notice that its current request is over.
pub fn kill_switch() {
    let start = Instant::now();
    let queues = lock(global()).close_all(false);
    for queue in queues {
        queue.join();
    }
    audit("desktop_input_kill_switch", start, &Ok(()));
}

/// Only a trusted host-side consent action may call this. Old controllers stay
/// invalid after a kill; remote messages must never automatically rearm input.
pub fn rearm() -> Result<(), ScreenError> {
    let start = Instant::now();
    let result = access().map(|()| lock(global()).armed = true);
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
    /// Older phones: no position or modifiers, applied where the pointer is.
    Button(MouseButton, bool),
    Click(MouseButton, u8),
    ButtonV2(MouseButton, bool, Option<(f64, f64)>, Modifiers),
    ClickV2(MouseButton, u8, Option<(f64, f64)>, Modifiers),
    /// Both axes, whether they are pixels, and the message's modifiers.
    Scroll(i32, i32, bool, Modifiers),
    /// Wire code, press or release, modifiers, and whether to use key codes.
    Key(String, bool, Modifiers, bool),
    Modifiers(Modifiers),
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
            Action::Button(..) | Action::ButtonV2(..) => "desktop_input_button",
            Action::Click(..) | Action::ClickV2(..) => "desktop_input_click",
            Action::Scroll(..) => "desktop_input_scroll",
            Action::Key(..) => "desktop_input_key",
            Action::Modifiers(..) => "desktop_input_modifiers",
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
    requests: VecDeque<Request>,
    stopped: bool,
    /// Set by the kill switch. A later ordinary close cannot clear it.
    keep_buttons: bool,
    /// Queued work was discarded and held input still has to be released.
    flushing: bool,
    /// The native worker is serving this queue and may emit events.
    running: bool,
}

impl Pending {
    fn interrupted(&self) -> bool {
        self.stopped || self.flushing
    }
}

/// What the worker should do next.
enum Event {
    Request(Request),
    Flush,
    /// The input lease ran out while something was held.
    Idle,
    Closed,
}

#[derive(Default)]
struct Queue {
    pending: Mutex<Pending>,
    /// Shared by the worker and by callers waiting for it, so every change
    /// notifies all of them.
    wake: Condvar,
    input_v2: AtomicBool,
}

impl Queue {
    fn stop(&self) {
        self.close(true);
    }

    fn close(&self, release_buttons: bool) {
        let mut pending = lock(&self.pending);
        pending.stopped = true;
        pending.keep_buttons |= !release_buttons;
        pending.requests.clear();
        self.wake.notify_all();
    }

    /// Waits until the worker has released held input and will emit nothing more.
    fn join(&self) {
        let mut pending = lock(&self.pending);
        while pending.running {
            pending = self.wake.wait(pending).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Drops queued requests and releases held input while keeping the worker
    /// and controller token alive. Used when the live display changes:
    /// old-display input must not reach the new stream, but consent stays.
    fn flush(&self) {
        let mut pending = lock(&self.pending);
        pending.requests.clear();
        pending.flushing = pending.running;
        self.wake.notify_all();
        while pending.running && pending.flushing {
            pending = self.wake.wait(pending).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn flushed(&self) {
        lock(&self.pending).flushing = false;
        self.wake.notify_all();
    }

    fn begin(&self) {
        lock(&self.pending).running = true;
    }

    fn finish(&self) {
        let mut pending = lock(&self.pending);
        pending.running = false;
        pending.stopped = true;
        pending.requests.clear();
        self.wake.notify_all();
    }

    fn interrupted(&self) -> bool {
        lock(&self.pending).interrupted()
    }

    fn releases_buttons(&self) -> bool {
        !lock(&self.pending).keep_buttons
    }

    fn input_v2(&self) -> bool {
        self.input_v2.load(Ordering::Acquire)
    }

    /// Rate-limit pause that ends early when the queue closes or is flushed.
    fn pause(&self, delay: Duration) {
        let pending = lock(&self.pending);
        if !pending.interrupted() {
            drop(self.wake.wait_timeout(pending, delay));
        }
    }

    fn wait(&self, lease: Option<Duration>) -> Event {
        let deadline = lease.map(|lease| Instant::now() + lease);
        let mut pending = lock(&self.pending);
        loop {
            if pending.stopped {
                return Event::Closed;
            }
            if pending.flushing {
                return Event::Flush;
            }
            if let Some(request) = pending.requests.pop_front() {
                return Event::Request(request);
            }
            pending = if let Some(deadline) = deadline {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Event::Idle;
                }
                self.wake
                    .wait_timeout(pending, left)
                    .unwrap_or_else(|e| e.into_inner())
                    .0
            } else {
                self.wake.wait(pending).unwrap_or_else(|e| e.into_inner())
            };
        }
    }

    #[cfg(test)]
    fn next(&self) -> Option<Request> {
        match self.wait(None) {
            Event::Request(request) => Some(request),
            _ => None,
        }
    }

    fn push(&self, request: Request) -> Result<(), ScreenError> {
        let mut pending = lock(&self.pending);
        if pending.stopped {
            return Err(failed("input worker stopped"));
        }
        // Only adjacent moves coalesce. Never move a pointer across a button,
        // key, display switch, or scroll barrier (drag ordering must survive).
        if let Some(last) = pending
            .requests
            .back_mut()
            .filter(|last| last.display == request.display)
        {
            match (&mut last.action, &request.action) {
                (Action::Pointer(..), Action::Pointer(..)) => {
                    *last = request;
                    return Ok(());
                }
                (Action::Scroll(x, y, unit, held), Action::Scroll(dx, dy, pixel, modifiers))
                    if unit == pixel && held == modifiers =>
                {
                    let (next_x, next_y) = (*x + dx, *y + dy);
                    let limit = scroll_limit(*pixel);
                    if next_x.unsigned_abs() <= limit && next_y.unsigned_abs() <= limit {
                        (*x, *y) = (next_x, next_y);
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        if pending.requests.len() >= QUEUE_CAPACITY {
            return Err(failed("desktop input queue full"));
        }
        pending.requests.push_back(request);
        self.wake.notify_all();
        Ok(())
    }
}

fn join_worker(worker: JoinHandle<()>) {
    if worker.join().is_err() {
        log::warn!("operation=desktop_input_worker stable_code=INPUT_PANICKED");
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
    /// Where a negotiated click without coordinates happens.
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
            let mut gate = lock(global());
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
                .spawn(move || native::run(worker_queue, displays, generation, &ready_tx))
                .map_err(|_| failed("could not start desktop input worker"))?;
            let ready = ready_rx
                .recv()
                .map_err(|_| failed("desktop input worker startup failed"));
            if let Err(error) = ready.and_then(|result| result) {
                queue.stop();
                join_worker(worker);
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
            lock(global()).check(self.generation)?;
            match self.token.emit(|| self.queue.push(request)) {
                Ok(result) => result,
                Err(error) => {
                    // The principal lost its permission: release held input now
                    // rather than when the session notices.
                    self.queue.stop();
                    Err(error)
                }
            }
        })();
        if result.is_err() {
            audit(operation, start, &result);
        }
        result
    }

    pub fn pointer_move(&self, display: &str, u: f64, v: f64) -> Result<(), ScreenError> {
        let info = resolve_display(&self.snapshot, display)?;
        coordinates(&info, u, v)?;
        self.enqueue(display, Action::Pointer(u, v))?;
        *lock(&self.last_pointer) = Some((display.to_owned(), u, v));
        Ok(())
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
        self.scroll_v2(display, dx, dy, false, Modifiers::default())
    }

    /// `physical` types a printable character by its US ANSI key code, so that
    /// the host's input method can compose it.
    pub fn key(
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

    /// Sets the modifiers that are really held down; none releases them.
    pub fn set_modifiers(&self, display: &str, modifiers: Modifiers) -> Result<(), ScreenError> {
        self.enqueue(display, Action::Modifiers(modifiers))
    }

    /// From here on held input is released after `INPUT_LEASE` without messages.
    pub(crate) fn enable_input_v2(&self) {
        self.queue.input_v2.store(true, Ordering::Release);
    }

    pub fn button_v2(
        &self,
        display: &str,
        button: MouseButton,
        down: bool,
        at: Option<(f64, f64)>,
        modifiers: Modifiers,
    ) -> Result<(), ScreenError> {
        let at = self.position(display, at)?;
        self.enqueue(display, Action::ButtonV2(button, down, at, modifiers))
    }

    pub fn click_v2(
        &self,
        display: &str,
        button: MouseButton,
        count: u8,
        at: Option<(f64, f64)>,
        modifiers: Modifiers,
    ) -> Result<(), ScreenError> {
        let _ = click_directions(count)?;
        let at = self.position(display, at)?;
        self.enqueue(display, Action::ClickV2(button, count, at, modifiers))
    }

    pub fn scroll_v2(
        &self,
        display: &str,
        dx: i32,
        dy: i32,
        pixel: bool,
        modifiers: Modifiers,
    ) -> Result<(), ScreenError> {
        let limit = scroll_limit(pixel);
        if dx.unsigned_abs() > limit || dy.unsigned_abs() > limit {
            return Err(failed("scroll delta out of range"));
        }
        self.enqueue(display, Action::Scroll(dx, dy, pixel, modifiers))
    }

    /// The given position, or this controller's last pointer on that display.
    fn position(
        &self,
        display: &str,
        at: Option<(f64, f64)>,
    ) -> Result<Option<(f64, f64)>, ScreenError> {
        let at = at.or_else(|| {
            lock(&self.last_pointer)
                .as_ref()
                .filter(|(id, ..)| id == display)
                .map(|(_, u, v)| (*u, *v))
        });
        if let Some((u, v)) = at {
            coordinates(&resolve_display(&self.snapshot, display)?, u, v)?;
        }
        Ok(at)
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
    /// Synchronous, controller-local barrier: discards queued work and releases
    /// held input without revoking other devices or the host's consent.
    pub fn invalidate(&self) {
        self.queue.stop();
        self.queue.join();
        self.token.invalidate();
    }

    /// Drops queued input and releases what is held without revoking control.
    /// The live display switch uses this so old-display work cannot leak onto
    /// the new stream while the controller token and generation stay valid.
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
            join_worker(worker);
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
    use super::worker::{Output, Worker};
    use super::*;
    #[cfg(target_os = "windows")]
    use enigo::{Axis, Button};
    use enigo::{Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};

    /// Mouse and scroll events with an explicit position, click count and
    /// flags. Creating and posting are separate so tests can inspect events.
    #[cfg(target_os = "macos")]
    pub(super) mod events {
        use super::{failed, Modifiers, MouseButton, ScreenError};
        use std::ffi::c_void;
        use std::ptr::NonNull;

        const HID_EVENT_TAP: u32 = 0;
        const CLICK_STATE: u32 = 1;
        const UNIT_PIXEL: u32 = 0;
        const UNIT_LINE: u32 = 1;

        #[repr(C)]
        struct Point {
            x: f64,
            y: f64,
        }

        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGEventCreate(source: *const c_void) -> *const c_void;
            fn CGEventCreateMouseEvent(
                source: *const c_void,
                event_type: u32,
                at: Point,
                button: u32,
            ) -> *const c_void;
            // The variant without the `2` is variadic and cannot be declared
            // with fixed arguments on arm64.
            fn CGEventCreateScrollWheelEvent2(
                source: *const c_void,
                units: u32,
                wheel_count: u32,
                vertical: i32,
                horizontal: i32,
                third: i32,
            ) -> *const c_void;
            fn CGEventGetLocation(event: *const c_void) -> Point;
            fn CGEventSetFlags(event: *const c_void, flags: u64);
            fn CGEventSetIntegerValueField(event: *const c_void, field: u32, value: i64);
            fn CGEventPost(tap: u32, event: *const c_void);
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFRelease(value: *const c_void);
        }

        pub(in crate::screen::input) struct Event(NonNull<c_void>);

        impl Event {
            fn owned(event: *const c_void) -> Result<Self, ScreenError> {
                NonNull::new(event.cast_mut())
                    .map(Self)
                    .ok_or_else(|| failed("native desktop input failed"))
            }

            pub(in crate::screen::input) fn as_ptr(&self) -> *const c_void {
                self.0.as_ptr()
            }

            pub(in crate::screen::input) fn post(&self) {
                // SAFETY: the event is valid until this value is dropped.
                unsafe { CGEventPost(HID_EVENT_TAP, self.as_ptr()) }
            }
        }

        impl Drop for Event {
            fn drop(&mut self) {
                // SAFETY: `owned` took over the reference of a create call.
                unsafe { CFRelease(self.as_ptr()) }
            }
        }

        fn flags(modifiers: Modifiers) -> u64 {
            u64::from(modifiers.shift) << 17
                | u64::from(modifiers.ctrl) << 18
                | u64::from(modifiers.alt) << 19
                | u64::from(modifiers.meta) << 20
        }

        fn pointer_position() -> Result<Point, ScreenError> {
            // SAFETY: a null source is allowed, and the event outlives the read.
            unsafe {
                let event = Event::owned(CGEventCreate(std::ptr::null()))?;
                Ok(CGEventGetLocation(event.as_ptr()))
            }
        }

        pub(in crate::screen::input) fn mouse(
            at: Option<(i32, i32)>,
            button: MouseButton,
            down: bool,
            count: u8,
            modifiers: Modifiers,
        ) -> Result<Event, ScreenError> {
            let at = match at {
                Some((x, y)) => Point {
                    x: f64::from(x),
                    y: f64::from(y),
                },
                None => pointer_position()?,
            };
            let (press, release, number) = match button {
                MouseButton::Left => (1, 2, 0),
                MouseButton::Right => (3, 4, 1),
                MouseButton::Middle => (25, 26, 2),
            };
            let event_type = if down { press } else { release };
            // SAFETY: a null source is allowed, and the event outlives the calls.
            unsafe {
                let event = Event::owned(CGEventCreateMouseEvent(
                    std::ptr::null(),
                    event_type,
                    at,
                    number,
                ))?;
                CGEventSetFlags(event.as_ptr(), flags(modifiers));
                CGEventSetIntegerValueField(event.as_ptr(), CLICK_STATE, i64::from(count));
                Ok(event)
            }
        }

        /// Positive deltas scroll right and down; the system's are the reverse.
        pub(in crate::screen::input) fn scroll(
            dx: i32,
            dy: i32,
            pixel: bool,
            modifiers: Modifiers,
        ) -> Result<Event, ScreenError> {
            let units = if pixel { UNIT_PIXEL } else { UNIT_LINE };
            // SAFETY: a null source is allowed, and the event outlives the calls.
            unsafe {
                let event = Event::owned(CGEventCreateScrollWheelEvent2(
                    std::ptr::null(),
                    units,
                    2,
                    -dy,
                    -dx,
                    0,
                ))?;
                CGEventSetFlags(event.as_ptr(), flags(modifiers));
                Ok(event)
            }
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

    fn direction(down: bool) -> Direction {
        if down {
            Direction::Press
        } else {
            Direction::Release
        }
    }

    fn sent(result: enigo::InputResult<()>) -> Result<(), ScreenError> {
        result.map_err(|_| failed("native desktop input failed"))
    }

    struct System {
        enigo: Enigo,
        snapshot: Arc<Mutex<Vec<DisplayInfo>>>,
    }

    impl Output for System {
        fn now(&self) -> Instant {
            Instant::now()
        }

        fn double_click_interval(&self) -> Duration {
            const DEFAULT: Duration = Duration::from_millis(500);
            #[cfg(target_os = "macos")]
            {
                let seconds = objc2_app_kit::NSEvent::doubleClickInterval();
                Duration::try_from_secs_f64(seconds).unwrap_or(DEFAULT)
            }
            // Windows counts clicks itself and ignores the count sent here.
            #[cfg(target_os = "windows")]
            DEFAULT
        }

        fn admit(&mut self, display: &str) -> Result<DisplayInfo, ScreenError> {
            access()?;
            resolve_display(&self.snapshot, display)
        }

        fn pointer(&mut self, (x, y): (i32, i32)) -> Result<(), ScreenError> {
            sent(self.enigo.move_mouse(x, y, Coordinate::Abs))
        }

        #[cfg(target_os = "macos")]
        fn mouse(
            &mut self,
            at: Option<(i32, i32)>,
            button: MouseButton,
            down: bool,
            count: u8,
            modifiers: Modifiers,
        ) -> Result<(), ScreenError> {
            events::mouse(at, button, down, count, modifiers).map(|event| event.post())
        }

        /// Coordinates and flags are only negotiated on macOS.
        #[cfg(target_os = "windows")]
        fn mouse(
            &mut self,
            _at: Option<(i32, i32)>,
            button: MouseButton,
            down: bool,
            _count: u8,
            _modifiers: Modifiers,
        ) -> Result<(), ScreenError> {
            let button = match button {
                MouseButton::Left => Button::Left,
                MouseButton::Right => Button::Right,
                MouseButton::Middle => Button::Middle,
            };
            sent(self.enigo.button(button, direction(down)))
        }

        #[cfg(target_os = "macos")]
        fn scroll(
            &mut self,
            dx: i32,
            dy: i32,
            pixel: bool,
            modifiers: Modifiers,
        ) -> Result<(), ScreenError> {
            events::scroll(dx, dy, pixel, modifiers).map(|event| event.post())
        }

        #[cfg(target_os = "windows")]
        fn scroll(
            &mut self,
            dx: i32,
            dy: i32,
            _pixel: bool,
            _modifiers: Modifiers,
        ) -> Result<(), ScreenError> {
            if dx != 0 {
                sent(self.enigo.scroll(dx, Axis::Horizontal))?;
            }
            if dy != 0 {
                sent(self.enigo.scroll(dy, Axis::Vertical))?;
            }
            Ok(())
        }

        fn key(&mut self, key: Key, down: bool) -> Result<(), ScreenError> {
            sent(self.enigo.key(key, direction(down)))
        }

        fn text(&mut self, text: &str) -> Result<(), ScreenError> {
            sent(self.enigo.text(text))
        }

        #[cfg(target_os = "macos")]
        fn system_key(
            &mut self,
            key: crate::screen::macos_actions::SystemKey,
        ) -> Result<(), ScreenError> {
            crate::screen::macos_actions::perform(key)
                .then_some(())
                .ok_or_else(|| failed("system action refused"))
        }
    }

    pub(super) fn run(
        queue: Arc<Queue>,
        snapshot: Arc<Mutex<Vec<DisplayInfo>>>,
        generation: u64,
        ready: &std::sync::mpsc::SyncSender<Result<(), ScreenError>>,
    ) {
        // Enigo must be constructed AND dropped on this thread. Its own Drop
        // would release keys after revocation; the worker releases them before.
        let settings = Settings {
            release_keys_when_dropped: false,
            open_prompt_to_get_permissions: false,
            ..Settings::default()
        };
        let started = Enigo::new(&settings)
            .map(|enigo| System { enigo, snapshot })
            .map_err(|_| failed("native desktop input unavailable"));
        let (output, result) = match started {
            Ok(output) => (Some(output), Ok(())),
            Err(error) => (None, Err(error)),
        };
        if ready.send(result).is_err() {
            log::warn!("operation=desktop_input_worker stable_code=INPUT_ABANDONED");
            return;
        }
        if let Some(output) = output {
            Worker::new(output, queue, global(), generation).run();
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "windows")))]
mod v2_tests;

#[cfg(test)]
mod tests {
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
