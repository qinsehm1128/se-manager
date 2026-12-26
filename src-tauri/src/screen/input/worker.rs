//! Turns queued requests into native events and tracks exactly which modifiers,
//! keys and buttons this controller has pressed. `Output` is the only way to
//! reach the operating system, so tests record events instead of posting them.

use super::*;
use enigo::Key;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Two taps on a phone land a few points apart, which is a few percent of the
/// mirrored display.
const DOUBLE_CLICK_DISTANCE: f64 = 0.03;

pub(super) trait Output {
    fn now(&self) -> Instant;
    fn double_click_interval(&self) -> Duration;
    /// Permission, session and topology checks, repeated before every event.
    fn admit(&mut self, display: &str) -> Result<DisplayInfo, ScreenError>;
    fn pointer(&mut self, at: (i32, i32)) -> Result<(), ScreenError>;
    /// Without a position the event happens where the pointer currently is.
    fn mouse(
        &mut self,
        at: Option<(i32, i32)>,
        button: MouseButton,
        down: bool,
        count: u8,
        modifiers: Modifiers,
    ) -> Result<(), ScreenError>;
    fn scroll(
        &mut self,
        dx: i32,
        dy: i32,
        pixel: bool,
        modifiers: Modifiers,
    ) -> Result<(), ScreenError>;
    fn key(&mut self, key: Key, down: bool) -> Result<(), ScreenError>;
    fn text(&mut self, text: &str) -> Result<(), ScreenError>;
    #[cfg(target_os = "macos")]
    fn system_key(
        &mut self,
        key: crate::screen::macos_actions::SystemKey,
    ) -> Result<(), ScreenError>;
}

type ModifierFlag = fn(&mut Modifiers) -> &mut bool;

/// Press order; releases run in reverse.
const MODIFIERS: [(Key, ModifierFlag); 4] = [
    (Key::Control, |m| &mut m.ctrl),
    (Key::Alt, |m| &mut m.alt),
    (Key::Shift, |m| &mut m.shift),
    (Key::Meta, |m| &mut m.meta),
];

/// Why a request ended early.
enum Halt {
    /// Only this request is abandoned; the controller stays usable.
    Dropped(ScreenError),
    /// Input itself failed, so the consent generation must be revoked.
    Failed(ScreenError),
}

impl From<ScreenError> for Halt {
    fn from(error: ScreenError) -> Self {
        Self::Failed(error)
    }
}

struct HeldKey {
    /// The key that was really pressed. Releasing it must not parse the wire
    /// code again: a Unicode key would query the keyboard layout off the main
    /// thread and crash the app.
    key: Option<Key>,
    modifiers: Modifiers,
}

/// Follows events that were really emitted, never queued intentions.
#[derive(Default)]
struct Held {
    /// Modifiers this worker has pressed and not yet released.
    down: Modifiers,
    /// Modifiers asked for by the last `modifiers` message.
    session: Modifiers,
    /// Keys between press and release, by wire code.
    keys: HashMap<String, HeldKey>,
    /// Pressed buttons with the click count their release must repeat.
    buttons: HashMap<MouseButton, u8>,
}

impl Held {
    fn any(&self) -> bool {
        self.down != Modifiers::default() || !self.keys.is_empty() || !self.buttons.is_empty()
    }

    fn wanted(&self) -> Modifiers {
        self.keys
            .values()
            .fold(self.session, |all, key| all.union(key.modifiers))
    }
}

struct Click {
    button: MouseButton,
    at: Option<(f64, f64)>,
    when: Instant,
    count: u8,
}

fn close_together(a: Option<(f64, f64)>, b: Option<(f64, f64)>) -> bool {
    match (a, b) {
        (Some((x, y)), Some((u, v))) => {
            (x - u).abs() <= DOUBLE_CLICK_DISTANCE && (y - v).abs() <= DOUBLE_CLICK_DISTANCE
        }
        (None, None) => true,
        _ => false,
    }
}

/// US ANSI glyphs that need Shift when typed by key code.
fn is_shifted(c: char) -> bool {
    c.is_ascii_uppercase() || "~!@#$%^&*()_+{}|:\"<>?".contains(c)
}

fn point(display: &DisplayInfo, (u, v): (f64, f64)) -> Result<(i32, i32), ScreenError> {
    // Windows origins and SendInput coordinates are physical pixels.
    let scale = if cfg!(target_os = "windows") {
        1.0
    } else {
        display.scale
    };
    map_coordinates(display, u, v, scale)
}

/// Upper bound of native events per key edge, including Unicode's two UTF-16
/// down/up pairs on Windows.
fn key_cost(key: Key) -> usize {
    if matches!(key, Key::Unicode(_)) {
        4
    } else {
        1
    }
}

pub(super) struct Worker<O: Output> {
    pub(super) output: O,
    queue: Arc<Queue>,
    gate: &'static Mutex<Gate>,
    generation: u64,
    held: Held,
    last_click: Option<Click>,
    last_input: Instant,
}

impl<O: Output> Worker<O> {
    pub(super) fn new(
        output: O,
        queue: Arc<Queue>,
        gate: &'static Mutex<Gate>,
        generation: u64,
    ) -> Self {
        let last_input = output.now();
        Self {
            output,
            queue,
            gate,
            generation,
            held: Held::default(),
            last_click: None,
            last_input,
        }
    }

    /// Serves the queue until it closes. However the loop ends, including a
    /// panic, held input is released before anyone waiting on the queue resumes.
    pub(super) fn run(&mut self) {
        self.queue.begin();
        let healthy = catch_unwind(AssertUnwindSafe(|| self.serve())).unwrap_or(false);
        let buttons = self.queue.releases_buttons();
        if catch_unwind(AssertUnwindSafe(|| self.release(buttons))).is_err() {
            log::warn!("operation=desktop_input_release stable_code=INPUT_PANICKED");
        }
        if !healthy {
            lock(self.gate).revoke_generation(self.generation, &self.queue);
        }
        self.queue.finish();
    }

    /// Returns false when input failed and the generation must be revoked.
    fn serve(&mut self) -> bool {
        loop {
            let event = self.queue.wait(self.lease());
            if matches!(event, Event::Closed) {
                return true;
            }
            if !self.step(event) {
                return false;
            }
        }
    }

    /// Time left before held input is released for lack of messages. Older
    /// phones do not renew, so the lease applies to negotiated controllers only.
    pub(super) fn lease(&self) -> Option<Duration> {
        (self.queue.input_v2() && self.held.any()).then(|| {
            INPUT_LEASE.saturating_sub(self.output.now().saturating_duration_since(self.last_input))
        })
    }

    pub(super) fn step(&mut self, event: Event) -> bool {
        match event {
            Event::Request(request) => return self.handle(request),
            Event::Flush => {
                self.release(true);
                self.queue.flushed();
            }
            Event::Idle => {
                self.release(true);
                self.last_input = self.output.now();
            }
            Event::Closed => {}
        }
        true
    }

    fn handle(&mut self, mut request: Request) -> bool {
        let result = self.execute(&request);
        self.last_input = self.output.now();
        let (result, healthy) = match result {
            Ok(()) => (Ok(()), true),
            Err(Halt::Dropped(error)) => (Err(error), true),
            // An expected OS or focus denial is the action's result, not a
            // reason to revoke input. The next action runs every check again.
            Err(Halt::Failed(error)) => (Err(error), request.reply.is_some()),
        };
        audit(request.operation(), request.start, &result);
        if let Some(reply) = request.reply.take() {
            if reply.send(result).is_err() {
                log::debug!("operation=desktop_input_reply stable_code=RECEIVER_CLOSED");
            }
        }
        healthy
    }

    /// Releases only what this controller pressed. It bypasses the gate, access
    /// checks, display lookup and rate limit: cleanup must finish even when the
    /// permission or the display is already gone.
    fn release(&mut self, buttons: bool) {
        if !self.held.any() {
            self.held.session = Modifiers::default();
            return;
        }
        let start = Instant::now();
        let Self { output, held, .. } = self;
        let mut result = Ok(());
        let mut released = |outcome: Result<(), ScreenError>| {
            let done = outcome.is_ok();
            if result.is_ok() {
                result = outcome;
            }
            done
        };
        held.session = Modifiers::default();
        // A key whose release failed stays tracked for the next attempt.
        held.keys.retain(|_, held| {
            held.modifiers = Modifiers::default();
            held.key
                .is_some_and(|key| !released(output.key(key, false)))
        });
        if buttons {
            let modifiers = held.down;
            held.buttons.retain(|button, count| {
                !released(output.mouse(None, *button, false, *count, modifiers))
            });
        }
        for (key, flag) in MODIFIERS.into_iter().rev() {
            if *flag(&mut held.down) && released(output.key(key, false)) {
                *flag(&mut held.down) = false;
            }
        }
        audit("desktop_input_release", start, &result);
    }

    /// Emits one native call under the gate. The budget is shared by all
    /// controllers, and every check runs again after each rate-limit pause.
    fn emit(
        &mut self,
        request: &Request,
        cost: usize,
        call: impl FnOnce(&mut O, &DisplayInfo) -> Result<(), ScreenError>,
    ) -> Result<(), Halt> {
        loop {
            let mut gate = lock(self.gate);
            // Checked before the generation so that a closing or flushed queue
            // abandons the request instead of reporting an input failure.
            if self.queue.interrupted() {
                return Err(Halt::Dropped(failed("desktop input superseded")));
            }
            gate.check(self.generation)?;
            let display = self.output.admit(&request.display)?;
            let delay = gate.limiter.delay(self.output.now(), cost);
            if delay.is_zero() {
                let output = &mut self.output;
                let result = request.token.emit(|| call(output, &display));
                // Timestamp after return: even a slow OS call cannot weaken the
                // rolling-window guarantee. Failed calls consume budget too.
                gate.limiter.record(self.output.now(), cost);
                return match result {
                    Ok(result) => result.map_err(Halt::Failed),
                    Err(error) => {
                        // Losing the principal's permission ends this controller
                        // only; other controllers keep working.
                        self.queue.close(true);
                        Err(Halt::Dropped(error))
                    }
                };
            }
            drop(gate);
            self.queue.pause(delay);
        }
    }

    fn execute(&mut self, request: &Request) -> Result<(), Halt> {
        match &request.action {
            Action::Pointer(u, v) => {
                let at = (*u, *v);
                self.emit(request, 1, |output, display| {
                    output.pointer(point(display, at)?)
                })
            }
            Action::Button(button, down) => {
                self.button(request, *button, *down, None, Modifiers::default())
            }
            Action::ButtonV2(button, down, at, modifiers) => {
                self.button(request, *button, *down, *at, *modifiers)
            }
            Action::Click(button, count) => {
                self.click(request, *button, *count, None, Modifiers::default())
            }
            Action::ClickV2(button, count, at, modifiers) => {
                self.click(request, *button, *count, *at, *modifiers)
            }
            Action::Scroll(0, 0, ..) => Ok(()),
            Action::Scroll(dx, dy, pixel, modifiers) => {
                let (dx, dy, pixel) = (*dx, *dy, *pixel);
                let modifiers = modifiers.union(self.held.down);
                // One macOS event carries both axes; Windows needs one per axis.
                let cost = if cfg!(target_os = "macos") { 1 } else { 2 };
                self.emit(request, cost, |output, _| {
                    output.scroll(dx, dy, pixel, modifiers)
                })
            }
            Action::Modifiers(target) => {
                self.held.session = *target;
                self.sync_modifiers(request)
            }
            Action::Key(code, true, modifiers, physical) => {
                self.key_down(request, code, *modifiers, *physical)
            }
            Action::Key(code, false, ..) => self.key_up(request, code),
            Action::Text(text) => {
                for c in text.chars() {
                    self.character(request, c)?;
                }
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Action::SystemKey(key) => {
                let key = *key;
                self.emit(request, 2, |output, _| output.system_key(key))
            }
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
                    self.emit(request, 4, |output, _| {
                        if !focus.still_current() {
                            return Err(failed("dictation focus changed"));
                        }
                        output.text(&text[start..end])
                    })?;
                    start = end;
                }
                Ok(())
            }
        }
    }

    fn character(&mut self, request: &Request, c: char) -> Result<(), Halt> {
        self.emit(request, 4, |output, _| {
            output.text(c.encode_utf8(&mut [0; 4]))
        })
    }

    /// Phones send a double tap as two single clicks, so consecutive presses
    /// count up by button, time and distance.
    fn count_press(&mut self, button: MouseButton, at: Option<(f64, f64)>, when: Instant) -> u8 {
        let interval = self.output.double_click_interval();
        let count = match &self.last_click {
            Some(last)
                if last.button == button
                    && when.saturating_duration_since(last.when) <= interval
                    && close_together(last.at, at) =>
            {
                last.count.saturating_add(1)
            }
            _ => 1,
        };
        self.last_click = Some(Click {
            button,
            at,
            when,
            count,
        });
        count
    }

    fn button(
        &mut self,
        request: &Request,
        button: MouseButton,
        down: bool,
        at: Option<(f64, f64)>,
        modifiers: Modifiers,
    ) -> Result<(), Halt> {
        let count = if down {
            self.count_press(button, at, request.start)
        } else if let Some(count) = self.held.buttons.get(&button) {
            *count
        } else {
            return Ok(());
        };
        self.button_edge(request, button, down, count, at, modifiers)
    }

    fn click(
        &mut self,
        request: &Request,
        button: MouseButton,
        count: u8,
        at: Option<(f64, f64)>,
        modifiers: Modifiers,
    ) -> Result<(), Halt> {
        if count > 1 {
            // An explicit multi-click is a sequence of its own.
            self.last_click = None;
        }
        for _ in click_directions(count)?.filter(|down| *down) {
            let count = self.count_press(button, at, request.start);
            self.button_edge(request, button, true, count, at, modifiers)?;
            self.button_edge(request, button, false, count, at, modifiers)?;
        }
        Ok(())
    }

    fn button_edge(
        &mut self,
        request: &Request,
        button: MouseButton,
        down: bool,
        count: u8,
        at: Option<(f64, f64)>,
        modifiers: Modifiers,
    ) -> Result<(), Halt> {
        let modifiers = modifiers.union(self.held.down);
        self.emit(request, 1, |output, display| {
            let at = at.map(|at| point(display, at)).transpose()?;
            output.mouse(at, button, down, count, modifiers)
        })?;
        if down {
            self.held.buttons.insert(button, count);
        } else {
            self.held.buttons.remove(&button);
        }
        Ok(())
    }

    /// Presses or releases modifiers until the ones really down match what the
    /// session and the keys in flight ask for.
    fn sync_modifiers(&mut self, request: &Request) -> Result<(), Halt> {
        let mut wanted = self.held.wanted();
        for (key, flag) in MODIFIERS {
            if *flag(&mut wanted) && !*flag(&mut self.held.down) {
                self.emit(request, 1, |output, _| output.key(key, true))?;
                *flag(&mut self.held.down) = true;
            }
        }
        for (key, flag) in MODIFIERS.into_iter().rev() {
            if !*flag(&mut wanted) && *flag(&mut self.held.down) {
                self.emit(request, 1, |output, _| output.key(key, false))?;
                *flag(&mut self.held.down) = false;
            }
        }
        Ok(())
    }

    fn key_down(
        &mut self,
        request: &Request,
        code: &str,
        mut modifiers: Modifiers,
        physical: bool,
    ) -> Result<(), Halt> {
        let key = native::parse_key(code)?;
        let modifier = MODIFIERS.iter().find(|(modifier, _)| *modifier == key);
        if let Some((_, flag)) = modifier {
            // Older phones hold a modifier with a plain key message.
            *flag(&mut modifiers) = true;
        }
        if let (true, Key::Unicode(c)) = (physical, key) {
            modifiers.shift |= is_shifted(c);
        }
        // macOS: enigo resolves `Key::Unicode` through TIS/TSM keyboard layout
        // APIs, which assert the main dispatch queue (SIGTRAP on macOS 27 from
        // this worker thread). Never hand it a Unicode key.
        #[cfg(target_os = "macos")]
        let key = {
            let all = modifiers.union(self.held.wanted());
            let chord = physical || all.ctrl || all.alt || all.meta;
            match native::macos_key_plan(key, all.shift, chord) {
                native::MacKeyPlan::Key(key) => key,
                // Typed by the press alone; the release has nothing to undo.
                native::MacKeyPlan::Text(c) => return self.character(request, c),
                native::MacKeyPlan::Unsupported => {
                    return Err(Halt::Dropped(failed("unsupported shortcut key")));
                }
            }
        };
        // Tracked before the first event, so an interruption between the
        // modifiers and the key still releases what was pressed.
        let pressed = self.held.keys.get(code).and_then(|held| held.key);
        self.held.keys.insert(
            code.to_owned(),
            HeldKey {
                key: pressed,
                modifiers,
            },
        );
        self.sync_modifiers(request)?;
        if modifier.is_some() {
            return Ok(());
        }
        self.emit(request, key_cost(key), |output, _| output.key(key, true))?;
        if let Some(held) = self.held.keys.get_mut(code) {
            held.key = Some(key);
        }
        Ok(())
    }

    fn key_up(&mut self, request: &Request, code: &str) -> Result<(), Halt> {
        let Some(held) = self.held.keys.get(code) else {
            return Ok(());
        };
        if let Some(key) = held.key {
            self.emit(request, key_cost(key), |output, _| output.key(key, false))?;
        }
        self.held.keys.remove(code);
        self.sync_modifiers(request)
    }
}
