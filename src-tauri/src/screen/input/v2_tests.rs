//! Drives the real worker with a recording output. Nothing here posts events.

use super::worker::{Output, Worker};
use super::*;
use enigo::Key;
use std::collections::VecDeque as Script;

const NONE: Modifiers = Modifiers {
    ctrl: false,
    alt: false,
    shift: false,
    meta: false,
};
const ALT: Modifiers = Modifiers { alt: true, ..NONE };
const META: Modifiers = Modifiers { meta: true, ..NONE };
const CENTER: Option<(f64, f64)> = Some((0.5, 0.5));

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sent {
    Pointer(i32, i32),
    Mouse(Option<(i32, i32)>, MouseButton, bool, u8, Modifiers),
    Scroll(i32, i32, bool, Modifiers),
    Key(Key, bool),
    Text(char),
    #[cfg(target_os = "macos")]
    System,
}

#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    Send,
    Fail,
    Panic,
}

struct State {
    now: Instant,
    admitted: bool,
    sent: Vec<Sent>,
    /// Outcomes of the next events; once empty, everything is sent.
    script: Script<Outcome>,
}

#[derive(Clone)]
struct Recorder(Arc<Mutex<State>>);

impl Recorder {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(State {
            now: Instant::now(),
            admitted: true,
            sent: Vec::new(),
            script: Script::new(),
        })))
    }

    fn emit(&self, event: Sent) -> Result<(), ScreenError> {
        let mut state = lock(&self.0);
        match state.script.pop_front().unwrap_or(Outcome::Send) {
            Outcome::Send => {
                state.sent.push(event);
                Ok(())
            }
            Outcome::Fail => Err(failed("scripted failure")),
            Outcome::Panic => {
                drop(state);
                panic!("scripted panic")
            }
        }
    }

    fn take(&self) -> Vec<Sent> {
        std::mem::take(&mut lock(&self.0).sent)
    }

    fn advance(&self, by: Duration) {
        lock(&self.0).now += by;
    }

    fn script(&self, outcomes: &[Outcome]) {
        lock(&self.0).script = outcomes.iter().copied().collect();
    }
}

impl Output for Recorder {
    fn now(&self) -> Instant {
        lock(&self.0).now
    }
    fn double_click_interval(&self) -> Duration {
        Duration::from_millis(300)
    }
    fn admit(&mut self, id: &str) -> Result<DisplayInfo, ScreenError> {
        if !lock(&self.0).admitted {
            return Err(ScreenError::InputPermissionRequired);
        }
        Ok(DisplayInfo {
            id: id.into(),
            name: "Test".into(),
            pixel_width: 1000,
            pixel_height: 1000,
            scale: 1.0,
            origin_x: 0,
            origin_y: 0,
            is_primary: true,
        })
    }
    fn pointer(&mut self, (x, y): (i32, i32)) -> Result<(), ScreenError> {
        self.emit(Sent::Pointer(x, y))
    }
    fn mouse(
        &mut self,
        at: Option<(i32, i32)>,
        button: MouseButton,
        down: bool,
        count: u8,
        modifiers: Modifiers,
    ) -> Result<(), ScreenError> {
        self.emit(Sent::Mouse(at, button, down, count, modifiers))
    }
    fn scroll(
        &mut self,
        dx: i32,
        dy: i32,
        pixel: bool,
        modifiers: Modifiers,
    ) -> Result<(), ScreenError> {
        self.emit(Sent::Scroll(dx, dy, pixel, modifiers))
    }
    fn key(&mut self, key: Key, down: bool) -> Result<(), ScreenError> {
        self.emit(Sent::Key(key, down))
    }
    fn text(&mut self, text: &str) -> Result<(), ScreenError> {
        text.chars().try_for_each(|c| self.emit(Sent::Text(c)))
    }
    #[cfg(target_os = "macos")]
    fn system_key(
        &mut self,
        _key: crate::screen::macos_actions::SystemKey,
    ) -> Result<(), ScreenError> {
        self.emit(Sent::System)
    }
}

struct Rig {
    worker: Worker<Recorder>,
    output: Recorder,
    queue: Arc<Queue>,
    gate: &'static Mutex<Gate>,
    authorized: Arc<AtomicBool>,
    token: Arc<ControllerToken>,
}

impl Rig {
    fn new() -> Self {
        let queue = Arc::new(Queue::default());
        queue.input_v2.store(true, Ordering::Release);
        // Each test has its own gate, so tests cannot disarm each other.
        let gate: &'static Mutex<Gate> = Box::leak(Box::new(Mutex::new(Gate {
            armed: true,
            queues: vec![Arc::downgrade(&queue)],
            ..Gate::default()
        })));
        let authorized = Arc::new(AtomicBool::new(true));
        let check = Arc::clone(&authorized);
        let output = Recorder::new();
        Self {
            worker: Worker::new(output.clone(), Arc::clone(&queue), gate, 0),
            output,
            queue,
            gate,
            authorized,
            token: Arc::new(ControllerToken::new(Some(Arc::new(move || {
                check.load(Ordering::SeqCst)
            })))),
        }
    }

    fn request(&self, action: Action) -> Request {
        Request {
            display: "test".into(),
            action,
            start: self.output.now(),
            token: Arc::clone(&self.token),
            reply: None,
        }
    }

    /// Runs one request and returns whether the worker stays usable.
    fn run(&mut self, action: Action) -> bool {
        let request = self.request(action);
        self.worker.step(Event::Request(request))
    }

    fn sent(&mut self, action: Action) -> Vec<Sent> {
        assert!(self.run(action), "the request must not revoke input");
        self.output.take()
    }

    fn armed(&self) -> bool {
        lock(self.gate).check(0).is_ok()
    }

    fn serve(self) -> Serving {
        let Self {
            mut worker,
            output,
            queue,
            gate,
            authorized,
            token,
        } = self;
        queue.begin();
        Serving {
            thread: std::thread::spawn(move || worker.run()),
            output,
            queue,
            gate,
            authorized,
            token,
        }
    }
}

/// A rig whose worker runs on its own thread, as in production.
struct Serving {
    thread: JoinHandle<()>,
    output: Recorder,
    queue: Arc<Queue>,
    gate: &'static Mutex<Gate>,
    authorized: Arc<AtomicBool>,
    token: Arc<ControllerToken>,
}

impl Serving {
    fn push(
        &self,
        action: Action,
        reply: Option<tokio::sync::oneshot::Sender<Result<(), ScreenError>>>,
    ) {
        self.queue
            .push(Request {
                display: "test".into(),
                action,
                start: self.output.now(),
                token: Arc::clone(&self.token),
                reply,
            })
            .unwrap();
    }

    fn wait_for(&self, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while lock(&self.output.0).sent.len() < count {
            assert!(Instant::now() < deadline, "the worker sent too few events");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Fails instead of hanging when the worker never reports back.
    fn finish(self) -> Vec<Sent> {
        let queue = Arc::clone(&self.queue);
        let (done, joined) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            queue.join();
            done.send(()).unwrap();
        });
        joined
            .recv_timeout(Duration::from_secs(5))
            .expect("waiting for the worker must not hang");
        self.thread.join().unwrap();
        self.output.take()
    }
}

fn key(code: &str, down: bool, modifiers: Modifiers, physical: bool) -> Action {
    Action::Key(code.into(), down, modifiers, physical)
}

fn tap(at: Option<(f64, f64)>) -> Action {
    Action::ClickV2(MouseButton::Left, 1, at, NONE)
}

fn counts(sent: &[Sent]) -> Vec<(bool, u8)> {
    sent.iter()
        .map(|event| match event {
            Sent::Mouse(_, _, down, count, _) => (*down, *count),
            other => panic!("expected a mouse event, got {other:?}"),
        })
        .collect()
}

#[cfg(target_os = "macos")]
#[test]
fn physical_shortcut_holds_its_modifiers_around_the_key() {
    let mut rig = Rig::new();
    let c = Key::Other(8);
    assert_eq!(
        rig.sent(key("c", true, META, true)),
        [Sent::Key(Key::Meta, true), Sent::Key(c, true)]
    );
    assert_eq!(
        rig.sent(key("c", false, META, true)),
        [Sent::Key(c, false), Sent::Key(Key::Meta, false)]
    );
}

#[cfg(target_os = "macos")]
#[test]
fn physical_shifted_glyph_presses_shift() {
    let mut rig = Rig::new();
    assert_eq!(
        rig.sent(key("?", true, NONE, true)),
        [Sent::Key(Key::Shift, true), Sent::Key(Key::Other(44), true)]
    );
}

#[test]
fn shortcut_does_not_release_a_locked_modifier() {
    let mut rig = Rig::new();
    rig.sent(Action::Modifiers(ALT));
    let mut sent = rig.sent(key("Tab", true, META, false));
    sent.extend(rig.sent(key("Tab", false, META, false)));
    assert_eq!(
        sent,
        [
            Sent::Key(Key::Meta, true),
            Sent::Key(Key::Tab, true),
            Sent::Key(Key::Tab, false),
            Sent::Key(Key::Meta, false),
        ]
    );
    assert_eq!(
        rig.sent(Action::Modifiers(NONE)),
        [Sent::Key(Key::Alt, false)]
    );
}

/// Parsing the wire code again would give a Unicode key, which crashes the app
/// on macOS when enigo looks up the keyboard layout off the main thread.
#[cfg(target_os = "macos")]
#[test]
fn releasing_a_held_character_uses_the_key_that_was_pressed() {
    let mut rig = Rig::new();
    rig.sent(key("a", true, NONE, true));
    rig.worker.step(Event::Idle);
    assert_eq!(rig.output.take(), [Sent::Key(Key::Other(0), false)]);
}

#[test]
fn locked_modifier_applies_to_clicks_buttons_and_scrolling() {
    let mut rig = Rig::new();
    assert_eq!(
        rig.sent(Action::Modifiers(ALT)),
        [Sent::Key(Key::Alt, true)]
    );
    let right = MouseButton::Right;
    assert_eq!(
        rig.sent(Action::ClickV2(right, 1, CENTER, NONE)),
        [
            Sent::Mouse(Some((500, 500)), right, true, 1, ALT),
            Sent::Mouse(Some((500, 500)), right, false, 1, ALT),
        ]
    );
    assert_eq!(
        rig.sent(Action::ButtonV2(MouseButton::Middle, true, CENTER, META)),
        [Sent::Mouse(
            Some((500, 500)),
            MouseButton::Middle,
            true,
            1,
            ALT.union(META)
        )]
    );
    assert_eq!(
        rig.sent(Action::Scroll(3, -4, true, NONE)),
        [Sent::Scroll(3, -4, true, ALT)]
    );
}

#[test]
fn modifier_held_by_an_older_phone_applies_to_its_clicks() {
    let mut rig = Rig::new();
    assert_eq!(
        rig.sent(key("Alt", true, NONE, false)),
        [Sent::Key(Key::Alt, true)]
    );
    assert_eq!(
        rig.sent(Action::Click(MouseButton::Right, 1)),
        [
            Sent::Mouse(None, MouseButton::Right, true, 1, ALT),
            Sent::Mouse(None, MouseButton::Right, false, 1, ALT),
        ]
    );
    assert_eq!(
        rig.sent(key("Alt", false, NONE, false)),
        [Sent::Key(Key::Alt, false)]
    );
}

#[test]
fn two_taps_make_one_double_click() {
    let mut rig = Rig::new();
    let mut sent = rig.sent(tap(CENTER));
    rig.output.advance(Duration::from_millis(200));
    sent.extend(rig.sent(tap(Some((0.51, 0.49)))));
    assert_eq!(
        counts(&sent),
        [(true, 1), (false, 1), (true, 2), (false, 2)]
    );
}

#[test]
fn explicit_double_click_counts_both_presses() {
    let mut rig = Rig::new();
    let double = || Action::ClickV2(MouseButton::Left, 2, CENTER, NONE);
    let expected = [(true, 1), (false, 1), (true, 2), (false, 2)];
    assert_eq!(counts(&rig.sent(double())), expected);
    assert_eq!(counts(&rig.sent(double())), expected);
}

#[test]
fn slow_distant_or_other_button_taps_stay_single_clicks() {
    let single = [(true, 1), (false, 1)];
    let mut rig = Rig::new();
    rig.sent(tap(CENTER));
    rig.output.advance(Duration::from_millis(301));
    assert_eq!(counts(&rig.sent(tap(CENTER))), single);
    assert_eq!(counts(&rig.sent(tap(Some((0.6, 0.5))))), single);
    let right = Action::ClickV2(MouseButton::Right, 1, Some((0.6, 0.5)), NONE);
    assert_eq!(counts(&rig.sent(right)), single);
}

#[test]
fn button_presses_share_the_click_count() {
    let mut rig = Rig::new();
    rig.sent(tap(CENTER));
    let edge = |down| Action::ButtonV2(MouseButton::Left, down, CENTER, NONE);
    let mut sent = rig.sent(edge(true));
    sent.extend(rig.sent(edge(false)));
    assert_eq!(counts(&sent), [(true, 2), (false, 2)]);
}

#[test]
fn lease_covers_only_negotiated_controllers_that_hold_something() {
    let mut rig = Rig::new();
    assert_eq!(rig.worker.lease(), None);
    rig.sent(Action::Modifiers(ALT));
    assert_eq!(rig.worker.lease(), Some(INPUT_LEASE));

    rig.output.advance(Duration::from_secs(9));
    assert_eq!(rig.worker.lease(), Some(Duration::from_secs(1)));
    assert_eq!(
        rig.sent(Action::Modifiers(ALT)),
        [],
        "renewal sends nothing"
    );
    assert_eq!(rig.worker.lease(), Some(INPUT_LEASE));

    rig.output.advance(INPUT_LEASE);
    assert_eq!(rig.worker.lease(), Some(Duration::ZERO));
    assert!(matches!(rig.queue.wait(rig.worker.lease()), Event::Idle));
    rig.worker.step(Event::Idle);
    assert_eq!(rig.output.take(), [Sent::Key(Key::Alt, false)]);
    assert_eq!(rig.worker.lease(), None);

    rig.sent(Action::Modifiers(ALT));
    rig.queue.input_v2.store(false, Ordering::Release);
    assert_eq!(rig.worker.lease(), None, "older phones do not renew");
}

#[test]
fn release_ignores_lost_permission_and_a_spent_rate_limit() {
    let mut rig = Rig::new();
    rig.sent(Action::Modifiers(ALT));
    lock(&rig.output.0).admitted = false;
    lock(rig.gate)
        .limiter
        .record(rig.output.now(), MAX_NATIVE_EVENTS);
    rig.worker.step(Event::Idle);
    assert_eq!(rig.output.take(), [Sent::Key(Key::Alt, false)]);
}

#[test]
fn failure_between_modifiers_releases_the_ones_already_down() {
    let mut rig = Rig::new();
    rig.output.script(&[Outcome::Send, Outcome::Fail]);
    let both = Modifiers { ctrl: true, ..META };
    assert!(!rig.run(key("Tab", true, both, false)));
    rig.worker.step(Event::Idle);
    assert_eq!(
        rig.output.take(),
        [
            Sent::Key(Key::Control, true),
            Sent::Key(Key::Control, false)
        ]
    );
}

#[cfg(target_os = "macos")]
#[test]
fn unsupported_shortcut_is_dropped_without_revoking_input() {
    let mut rig = Rig::new();
    assert_eq!(rig.sent(key("中", true, META, false)), []);
    assert!(rig.armed());
}

#[test]
fn closing_releases_everything_but_the_kill_switch_keeps_buttons() {
    for release_buttons in [true, false] {
        let mut rig = Rig::new();
        rig.sent(Action::Modifiers(ALT));
        rig.sent(Action::ButtonV2(MouseButton::Left, true, CENTER, NONE));
        let serving = rig.serve();
        lock(serving.gate).close_all(release_buttons);
        let mut expected = vec![Sent::Key(Key::Alt, false)];
        if release_buttons {
            expected.insert(0, Sent::Mouse(None, MouseButton::Left, false, 1, ALT));
        }
        assert_eq!(serving.finish(), expected);
    }
}

#[test]
fn a_panicking_worker_releases_input_and_wakes_waiters() {
    let mut rig = Rig::new();
    rig.sent(Action::Modifiers(ALT));
    rig.output.script(&[Outcome::Panic]);
    let serving = rig.serve();
    serving.push(Action::Pointer(0.5, 0.5), None);
    let gate = serving.gate;
    assert_eq!(serving.finish(), [Sent::Key(Key::Alt, false)]);
    assert!(lock(gate).check(0).is_err(), "failed input revokes consent");
}

#[test]
fn losing_permission_releases_input_even_when_a_reply_is_expected() {
    let mut rig = Rig::new();
    rig.sent(Action::Modifiers(ALT));
    let serving = rig.serve();
    serving.authorized.store(false, Ordering::SeqCst);
    let (reply, answer) = tokio::sync::oneshot::channel();
    serving.push(Action::Pointer(0.5, 0.5), Some(reply));
    let gate = serving.gate;
    assert_eq!(serving.finish(), [Sent::Key(Key::Alt, false)]);
    assert!(answer.blocking_recv().unwrap().is_err());
    assert!(
        lock(gate).check(0).is_ok(),
        "other controllers must keep working"
    );
}

#[test]
fn switching_displays_while_rate_limited_keeps_control() {
    let mut rig = Rig::new();
    rig.sent(Action::Modifiers(ALT));
    // The recorder's clock stands still, so the limiter never recovers.
    lock(rig.gate)
        .limiter
        .record(rig.output.now(), MAX_NATIVE_EVENTS);
    let serving = rig.serve();
    serving.push(Action::Pointer(0.1, 0.1), None);
    serving.push(Action::Click(MouseButton::Left, 1), None);
    serving.queue.flush();
    assert_eq!(serving.output.take(), [Sent::Key(Key::Alt, false)]);

    serving.output.advance(RATE_WINDOW);
    serving.push(Action::Pointer(0.2, 0.2), None);
    serving.wait_for(1);
    assert!(lock(serving.gate).check(0).is_ok());
    serving.queue.stop();
    assert_eq!(serving.finish(), [Sent::Pointer(200, 200)]);
}

#[test]
fn an_outlived_worker_cannot_disarm_its_successor() {
    let rig = Rig::new();
    let mut gate = lock(rig.gate);
    gate.close_all(false);
    gate.armed = true;
    let generation = gate.generation;
    gate.revoke_generation(0, &rig.queue);
    assert!(gate.check(generation).is_ok());
}

#[test]
fn adjacent_scrolls_merge_up_to_the_limit() {
    let rig = Rig::new();
    let push = |dx, dy, pixel, modifiers| {
        rig.queue
            .push(rig.request(Action::Scroll(dx, dy, pixel, modifiers)))
            .unwrap();
    };
    push(1, 3000, true, NONE);
    push(2, 1000, true, NONE);
    push(0, 1, true, NONE);
    push(0, 1, true, ALT);
    push(0, 1, false, ALT);
    let queued: Vec<_> = lock(&rig.queue.pending)
        .requests
        .iter()
        .map(|request| match request.action {
            Action::Scroll(dx, dy, pixel, modifiers) => (dx, dy, pixel, modifiers),
            _ => panic!("only scrolls were queued"),
        })
        .collect();
    assert_eq!(
        queued,
        [
            (3, 4000, true, NONE),
            (0, 1, true, NONE),
            (0, 1, true, ALT),
            (0, 1, false, ALT),
        ]
    );
}

#[cfg(target_os = "macos")]
mod events {
    use super::native::events::{mouse, scroll};
    use super::*;
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventGetType(event: *const c_void) -> u32;
        fn CGEventGetFlags(event: *const c_void) -> u64;
        fn CGEventGetIntegerValueField(event: *const c_void, field: u32) -> i64;
    }

    fn field(event: *const c_void, field: u32) -> i64 {
        // SAFETY: every caller passes an event it still owns.
        unsafe { CGEventGetIntegerValueField(event, field) }
    }

    #[test]
    fn mouse_events_carry_button_count_and_flags() {
        for (button, press, release, number) in [
            (MouseButton::Left, 1, 2, 0),
            (MouseButton::Right, 3, 4, 1),
            (MouseButton::Middle, 25, 26, 2),
        ] {
            for (down, kind) in [(true, press), (false, release)] {
                let event = mouse(Some((10, 20)), button, down, 2, ALT).unwrap();
                let raw = event.as_ptr();
                // SAFETY: `event` owns the pointer for the whole block.
                let (actual, flags) = unsafe { (CGEventGetType(raw), CGEventGetFlags(raw)) };
                assert_eq!(actual, kind);
                assert_eq!(flags & 0x1e_0000, 1 << 19);
                assert_eq!(field(raw, 3), number, "button number");
                assert_eq!(field(raw, 1), 2, "click count");
            }
        }
    }

    /// The system's positive direction is up and left.
    #[test]
    fn scroll_events_carry_both_axes_in_the_right_unit() {
        let event = scroll(7, 30, true, NONE).unwrap();
        assert_eq!(field(event.as_ptr(), 96), -30, "vertical pixels");
        assert_eq!(field(event.as_ptr(), 97), -7, "horizontal pixels");
        assert_eq!(field(event.as_ptr(), 88), 1, "continuous");

        let event = scroll(7, 30, false, NONE).unwrap();
        assert_eq!(field(event.as_ptr(), 11), -30, "vertical lines");
        assert_eq!(field(event.as_ptr(), 12), -7, "horizontal lines");
        assert_eq!(field(event.as_ptr(), 88), 0, "not continuous");
    }
}
