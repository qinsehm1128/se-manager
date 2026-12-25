//! OSC 9, OSC 99 and OSC 777 notifications from PTY output.
//!
//! Long-running programs ask the terminal to show a desktop notification:
//!
//! - `ESC ] 9 ; MESSAGE ST` (ConEmu, WezTerm, iTerm2's "post notification")
//! - `ESC ] 99 ; [key=value…] ; MESSAGE ST` (iTerm2), with `title=` in the keys;
//!   iTerm2 3.5+ also allows `ESC ] 99 ; notify ; TITLE ; MESSAGE ST`
//! - `ESC ] 777 ; notify ; TITLE ; MESSAGE ST` (Terminator, urxvt, kitty)
//!
//! The text is untrusted child output, so control characters are stripped,
//! the title and body are capped, and a per-terminal rate limiter keeps a
//! looping script from flooding the event stream. Accepted notifications leave
//! through the shared [`TerminalEventHub`] as [`TerminalEvent::Notify`].
//!
//! Parsing reuses the streaming [`OscScanner`]: sequences split across PTY
//! reads are still recognized, and a sequence that never terminates is
//! discarded at the scanner's body cap.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::osc_title_tracker::OscScanner;
use super::{NotifySource, TerminalEvent, TerminalEventHub};

/// Cap on the notification title after sanitizing.
pub const MAX_TITLE_CHARS: usize = 256;
/// Cap on the notification body after sanitizing.
pub const MAX_BODY_CHARS: usize = 1024;

/// Window in which at most [`RATE_MAX_EVENTS`] notifications pass.
const RATE_WINDOW: Duration = Duration::from_secs(10);
/// Notifications allowed per [`RATE_WINDOW`] per terminal.
const RATE_MAX_EVENTS: usize = 5;
/// Minimum spacing between two emitted notifications.
const RATE_MIN_GAP: Duration = Duration::from_millis(200);

/// Per-terminal token bucket. Deterministic on an injected clock so the
/// policy is unit-testable without sleeping.
#[derive(Debug, Default)]
pub struct NotificationRateLimiter {
    emitted_at: VecDeque<Instant>,
    last: Option<Instant>,
}

impl NotificationRateLimiter {
    /// Records and admits an event at `now`, or rejects it.
    pub fn admit(&mut self, now: Instant) -> bool {
        while self
            .emitted_at
            .front()
            .is_some_and(|at| now.duration_since(*at) >= RATE_WINDOW)
        {
            self.emitted_at.pop_front();
        }
        if self.emitted_at.len() >= RATE_MAX_EVENTS {
            return false;
        }
        if self
            .last
            .is_some_and(|last| now.duration_since(last) < RATE_MIN_GAP)
        {
            return false;
        }
        self.emitted_at.push_back(now);
        self.last = Some(now);
        true
    }
}

/// Scans raw PTY output for notification sequences and emits
/// `TerminalEvent::Notify` for each accepted one.
pub struct OscNotifyTracker {
    terminal_id: String,
    events: TerminalEventHub,
    scanner: OscScanner,
    rate: NotificationRateLimiter,
}

#[derive(Debug, PartialEq, Eq)]
struct RawNotification {
    source: NotifySource,
    title: Option<String>,
    body: String,
}

impl OscNotifyTracker {
    pub fn new(terminal_id: String, events: TerminalEventHub) -> Self {
        Self {
            terminal_id,
            events,
            scanner: OscScanner::default(),
            rate: NotificationRateLimiter::default(),
        }
    }

    /// Feeds one raw PTY chunk. Parse state carries across calls.
    pub fn observe(&mut self, bytes: &[u8]) {
        self.scanner.observe(bytes, |body| {
            let Some(raw) = parse_notification(body) else {
                return;
            };
            let title = raw.title.as_deref().map(sanitize_title);
            let body = sanitize_body(&raw.body);
            if body.is_empty() {
                return;
            }
            if !self.rate.admit(Instant::now()) {
                log::debug!(
                    "[pty] notification suppressed rate_limit terminal_id={} source={:?}",
                    self.terminal_id,
                    raw.source
                );
                return;
            }
            log::info!(
                "[pty] notification terminal_id={} source={:?} title_len={} body_len={}",
                self.terminal_id,
                raw.source,
                title.as_ref().map_or(0, String::len),
                body.len()
            );
            self.events.emit(TerminalEvent::Notify {
                terminal_id: self.terminal_id.clone(),
                source: raw.source,
                title: title.filter(|title| !title.is_empty()),
                body,
            });
        });
    }
}

/// Parses a complete OSC body into a notification, or `None` when it is not
/// one of the supported commands or carries no message.
fn parse_notification(body: &[u8]) -> Option<RawNotification> {
    let text = std::str::from_utf8(body).ok()?;
    let (code, rest) = text.split_once(';')?;
    match code {
        "9" => {
            // ConEmu progress bars (`9;4;…`) and other sub-commands are not
            // user notifications.
            if rest.starts_with("4;") {
                return None;
            }
            Some(RawNotification {
                source: NotifySource::Osc9,
                title: None,
                body: rest.to_string(),
            })
        }
        "99" => {
            let fields: Vec<&str> = rest.split(';').collect();
            let head = fields.first().copied().unwrap_or("");
            if head.is_empty() {
                // `99;;message` — message only.
                return Some(RawNotification {
                    source: NotifySource::Osc99,
                    title: None,
                    body: fields[1..].join(";"),
                });
            }
            if !head.contains('=') {
                // `99;notify;TITLE;MESSAGE` (iTerm2 3.5+) — TITLE may be empty.
                let title = fields.get(1).copied().unwrap_or("");
                let body = fields.iter().skip(2).copied().collect::<Vec<_>>().join(";");
                return Some(RawNotification {
                    source: NotifySource::Osc99,
                    title: (!title.is_empty()).then(|| title.to_string()),
                    body,
                });
            }
            // `99;key=value;…;message`: every leading `k=v` field is metadata,
            // the first field without `=` starts the message (which may contain `;`).
            let mut title: Option<String> = None;
            let mut message_start = fields.len();
            for (index, pair) in fields.iter().enumerate() {
                match pair.split_once('=') {
                    Some((key, value)) => {
                        if key.trim().eq_ignore_ascii_case("title") {
                            title = Some(value.trim().to_string());
                        }
                    }
                    None => {
                        message_start = index;
                        break;
                    }
                }
            }
            Some(RawNotification {
                source: NotifySource::Osc99,
                title,
                body: fields[message_start..].join(";"),
            })
        }
        "777" => {
            let mut parts = rest.split(';');
            if parts.next() != Some("notify") {
                return None;
            }
            let title = parts.next().unwrap_or("").to_string();
            let body = parts.collect::<Vec<_>>().join(";");
            Some(RawNotification {
                source: NotifySource::Osc777,
                title: (!title.is_empty()).then_some(title),
                body,
            })
        }
        _ => None,
    }
}

/// Drops control characters and caps the title.
fn sanitize_title(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_TITLE_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Folds whitespace, drops control characters (an OSC body cannot carry an
/// embedded escape without corrupting the sequence, but the plain text can
/// still hold tabs, newlines and C0 noise), and caps the body.
fn sanitize_body(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_BODY_CHARS));
    let mut last_was_space = false;
    for ch in raw.chars() {
        let mapped = if matches!(ch, '\n' | '\r' | '\t') {
            ' '
        } else if ch.is_control() {
            continue;
        } else {
            ch
        };
        if mapped == ' ' {
            if out.is_empty() || last_was_space {
                continue;
            }
            last_was_space = true;
        } else {
            last_was_space = false;
        }
        out.push(mapped);
        if out.chars().count() >= MAX_BODY_CHARS {
            break;
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast::error::TryRecvError;

    fn tracker() -> (
        OscNotifyTracker,
        tokio::sync::broadcast::Receiver<TerminalEvent>,
    ) {
        let events = TerminalEventHub::standalone();
        let rx = events.subscribe();
        (OscNotifyTracker::new("term-1".to_string(), events), rx)
    }

    fn next_notify(
        rx: &mut tokio::sync::broadcast::Receiver<TerminalEvent>,
    ) -> Option<(NotifySource, Option<String>, String)> {
        match rx.try_recv() {
            Ok(TerminalEvent::Notify {
                terminal_id,
                source,
                title,
                body,
            }) => {
                assert_eq!(terminal_id, "term-1");
                Some((source, title, body))
            }
            Ok(other) => panic!("unexpected event: {other:?}"),
            Err(error) => panic!("expected a notify event, got {error:?}"),
        }
    }

    fn assert_no_event(rx: &mut tokio::sync::broadcast::Receiver<TerminalEvent>) {
        assert!(
            matches!(rx.try_recv(), Err(TryRecvError::Empty)),
            "expected no notify event"
        );
    }

    /// Observes a sequence after the rate limiter's minimum gap has passed, so
    /// a test can fire several notifications in a row without being throttled.
    fn paced_observe(t: &mut OscNotifyTracker, bytes: &[u8]) {
        std::thread::sleep(RATE_MIN_GAP + Duration::from_millis(10));
        t.observe(bytes);
    }

    #[test]
    fn osc_9_message_only() {
        let (mut t, mut rx) = tracker();
        t.observe(b"\x1b]9;Build finished\x07");
        assert_eq!(
            next_notify(&mut rx),
            Some((NotifySource::Osc9, None, "Build finished".to_string()))
        );
    }

    #[test]
    fn osc_99_metadata_title_and_new_notify_form() {
        let (mut t, mut rx) = tracker();
        t.observe(b"\x1b]99;title=Tests;index=7;cargo test done\x1b\\");
        assert_eq!(
            next_notify(&mut rx),
            Some((
                NotifySource::Osc99,
                Some("Tests".to_string()),
                "cargo test done".to_string()
            ))
        );
        // Message-only form with an empty metadata field.
        paced_observe(&mut t, b"\x1b]99;;plain body\x07");
        assert_eq!(
            next_notify(&mut rx),
            Some((NotifySource::Osc99, None, "plain body".to_string()))
        );
        // iTerm2 3.5+: `99;notify;TITLE;MESSAGE`, message may contain `;`.
        paced_observe(&mut t, b"\x1b]99;notify;Deploy;step 1;step 2\x07");
        assert_eq!(
            next_notify(&mut rx),
            Some((
                NotifySource::Osc99,
                Some("Deploy".to_string()),
                "step 1;step 2".to_string()
            ))
        );
        // Same form with an empty title.
        paced_observe(&mut t, b"\x1b]99;notify;;no title\x07");
        assert_eq!(
            next_notify(&mut rx),
            Some((NotifySource::Osc99, None, "no title".to_string()))
        );
    }

    #[test]
    fn osc_777_notify_with_title_and_body() {
        let (mut t, mut rx) = tracker();
        // "Done ✅" with the emoji written as its UTF-8 bytes.
        t.observe(b"\x1b]777;notify;Done \xe2\x9c\x85;exit 0 in 12s\x07");
        assert_eq!(
            next_notify(&mut rx),
            Some((
                NotifySource::Osc777,
                Some("Done ✅".to_string()),
                "exit 0 in 12s".to_string()
            ))
        );
    }

    #[test]
    fn strips_control_characters_and_caps_lengths() {
        let (mut t, mut rx) = tracker();
        // Title "bad\x01 title", then the body on the next field. The raw bytes
        // include a C0 control, a stray ESC inside the body (kept as payload by
        // the scanner, dropped here as a control) and whitespace runs.
        t.observe(b"\x1b]777;notify;bad\x01 title;line1\x1b;\nline2\ttab  \x00 end\x07");
        assert_eq!(
            next_notify(&mut rx),
            Some((
                NotifySource::Osc777,
                Some("bad title".to_string()),
                "line1; line2 tab end".to_string()
            ))
        );

        let long_title = "t".repeat(MAX_TITLE_CHARS + 40);
        let long_body = "b".repeat(MAX_BODY_CHARS + 40);
        let seq = format!("\x1b]777;notify;{long_title};{long_body}\x07");
        paced_observe(&mut t, seq.as_bytes());
        let (_, title, body) = next_notify(&mut rx).unwrap();
        assert_eq!(title.map(|t| t.chars().count()), Some(MAX_TITLE_CHARS));
        assert_eq!(body.chars().count(), MAX_BODY_CHARS);
    }

    #[test]
    fn rate_limiter_admits_a_burst_then_rejects_until_the_window_slides() {
        let mut rate = NotificationRateLimiter::default();
        let start = Instant::now();
        let mut admitted = 0;
        for i in 0..RATE_MAX_EVENTS + 3 {
            if rate.admit(start + RATE_MIN_GAP * i as u32) {
                admitted += 1;
            }
        }
        assert_eq!(admitted, RATE_MAX_EVENTS);
        // Still rejected just before the window closes on the first event.
        assert!(!rate.admit(start + RATE_WINDOW - Duration::from_millis(1)));
        // The oldest event has aged out: one slot is free again.
        assert!(rate.admit(start + RATE_WINDOW));
    }

    #[test]
    fn rate_limiter_rejects_events_closer_than_the_minimum_gap() {
        let mut rate = NotificationRateLimiter::default();
        let start = Instant::now();
        assert!(rate.admit(start));
        assert!(!rate.admit(start + Duration::from_millis(10)));
        assert!(rate.admit(start + RATE_MIN_GAP));
    }

    #[test]
    fn tracker_emits_at_most_the_rate_limit_for_a_flood_and_keeps_working() {
        let (mut t, mut rx) = tracker();
        for i in 0..RATE_MAX_EVENTS * 3 {
            t.observe(format!("\x1b]9;flood {i}\x07").as_bytes());
        }
        let mut seen = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                TerminalEvent::Notify { body, .. } => seen.push(body),
                other => panic!("unexpected event: {other:?}"),
            }
        }
        // With the 200 ms minimum gap and an instantaneous loop, only the
        // very first notification passes; the point is that it is bounded.
        assert!(
            !seen.is_empty() && seen.len() <= RATE_MAX_EVENTS,
            "{seen:?}"
        );
        assert!(seen[0].starts_with("flood 0"));

        // Later, well-formed notifications are still delivered once spaced out.
        std::thread::sleep(RATE_MIN_GAP + Duration::from_millis(20));
        t.observe(b"\x1b]777;notify;Later;still works\x07");
        assert_eq!(
            next_notify(&mut rx),
            Some((
                NotifySource::Osc777,
                Some("Later".to_string()),
                "still works".to_string()
            ))
        );
    }

    #[test]
    fn ignores_other_osc_commands_empty_bodies_and_conemu_progress() {
        let (mut t, mut rx) = tracker();
        t.observe(b"\x1b]0;title\x07\x1b]133;D;0\x07\x1b]7;file:///tmp\x07");
        t.observe(b"\x1b]9;\x07");
        t.observe(b"\x1b]99;title=Only a title\x07\x1b]99;title=X;\x07");
        t.observe(b"\x1b]777;command;not a notify\x07\x1b]777;\x07");
        // ConEmu progress bar state: not a user notification.
        t.observe(b"\x1b]9;4;1;50\x07\x1b]9;4;0;0\x07");
        // Control-only body collapses to empty.
        t.observe(b"\x1b]9;\x01\x02\x07");
        assert_no_event(&mut rx);
    }

    #[test]
    fn reassembles_a_notification_split_across_chunks_including_utf8() {
        let (mut t, mut rx) = tracker();
        let seq = "\x1b]99;title=测试;部署 完成 🚀\x1b\\";
        let bytes = seq.as_bytes();
        for split in [1, 6, 12, bytes.len() - 3] {
            let (mut t, mut rx) = tracker();
            t.observe(&bytes[..split]);
            assert_no_event(&mut rx);
            t.observe(&bytes[split..]);
            assert_eq!(
                next_notify(&mut rx),
                Some((
                    NotifySource::Osc99,
                    Some("测试".to_string()),
                    "部署 完成 🚀".to_string()
                ))
            );
        }
        let _ = (&mut t, &mut rx);
    }

    #[test]
    fn drops_an_unterminated_or_oversized_body_and_recovers() {
        let (mut t, mut rx) = tracker();
        t.observe(b"\x1b]9;never terminated");
        assert_no_event(&mut rx);
        let mut huge = b"\x1b]9;".to_vec();
        huge.extend(vec![b'x'; 4096 + 64]);
        huge.push(0x07);
        t.observe(&huge);
        assert_no_event(&mut rx);
        t.observe(b"\x1b]9;after\x07");
        assert_eq!(
            next_notify(&mut rx),
            Some((NotifySource::Osc9, None, "after".to_string()))
        );
    }

    #[test]
    fn does_not_read_a_notification_out_of_a_dcs_payload() {
        let (mut t, mut rx) = tracker();
        t.observe(b"\x1bPtmux;\x1b]9;inner\x07\x1b\\");
        assert_no_event(&mut rx);
        t.observe(b"\x1b]9;outer\x07");
        assert_eq!(
            next_notify(&mut rx),
            Some((NotifySource::Osc9, None, "outer".to_string()))
        );
    }

    #[test]
    fn body_limit_counts_characters_not_bytes() {
        let (mut t, mut rx) = tracker();
        let long = "中".repeat(MAX_BODY_CHARS + 10);
        t.observe(format!("\x1b]9;{long}\x07").as_bytes());
        let (_, _, body) = next_notify(&mut rx).unwrap();
        assert_eq!(body.chars().count(), MAX_BODY_CHARS);
    }
}
