use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use super::{osc_title_tracker::OscScanner, TerminalEvent, TerminalEventHub};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandBoundary {
    Prompt,
    Input,
    Output,
    Finished(i32),
}

fn boundary(body: &[u8]) -> Option<CommandBoundary> {
    let mut fields = body.strip_prefix(b"133;")?.split(|&b| b == b';');
    match fields.next()? {
        b"A" => Some(CommandBoundary::Prompt),
        b"B" => Some(CommandBoundary::Input),
        b"C" => Some(CommandBoundary::Output),
        b"D" => {
            let code = fields.next().unwrap_or_default();
            Some(CommandBoundary::Finished(match code {
                b"" => 0,
                _ if code.iter().all(u8::is_ascii_digit) => {
                    std::str::from_utf8(code).ok()?.parse().ok()?
                }
                _ => return None,
            }))
        }
        _ => None,
    }
}

fn legacy_marker(data: &[u8]) -> Option<i32> {
    if !data.contains(&b'_') {
        return None;
    }
    let text = String::from_utf8_lossy(data);
    text.match_indices("__SE_EXIT__").find_map(|(i, tag)| {
        let (code, _) = text[i + tag.len()..].split_once("__")?;
        code.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| code.parse().ok())
            .flatten()
    })
}

/// State for tracking a terminal's exit code
#[derive(Debug, Default)]
struct ExitCodeState {
    scanner: OscScanner,
    started: Option<Instant>,
    last_exit_code: Option<i32>,
}

/// Tracks exit codes from terminal output
pub struct ExitCodeTracker {
    terminal_states: Arc<RwLock<HashMap<String, Mutex<ExitCodeState>>>>,
    events: TerminalEventHub,
}

impl ExitCodeTracker {
    /// Create a new ExitCodeTracker
    pub fn new(events: TerminalEventHub) -> Self {
        Self {
            terminal_states: Arc::new(RwLock::new(HashMap::new())),
            events,
        }
    }

    /// Parse exit code from data string
    ///
    /// Returns Some(exit_code) if found, None otherwise.
    pub fn parse_exit_code(data: &str) -> Option<i32> {
        let mut first = None;
        OscScanner::default().observe(data.as_bytes(), |body| {
            if let Some(CommandBoundary::Finished(code)) = boundary(body) {
                first.get_or_insert(code);
            }
        });
        first.or_else(|| legacy_marker(data.as_bytes()))
    }

    /// Process terminal data and check for exit codes
    ///
    /// Called by PtyManager when new data is received from the PTY.
    /// Emits "terminal-exit-code-changed" event if exit code changes.
    pub fn process_data(&self, terminal_id: &str, data: impl AsRef<[u8]>) -> Vec<CommandBoundary> {
        let states = self.terminal_states.read();
        let Some(entry) = states.get(terminal_id) else {
            return Vec::new();
        };
        let mut state = entry.lock();
        let data = data.as_ref();
        let mut marks = Vec::new();
        state
            .scanner
            .observe(data, |body| marks.extend(boundary(body)));
        let mut previous = state.last_exit_code;
        let mut long_command = None;
        for mark in &marks {
            match mark {
                CommandBoundary::Prompt => state.started = None,
                CommandBoundary::Input => {}
                CommandBoundary::Output => state.started = Some(Instant::now()),
                CommandBoundary::Finished(code) => {
                    if let Some(start) = state.started.take() {
                        let elapsed = start.elapsed().as_millis() as u64;
                        if elapsed > 10_000 {
                            long_command = Some((*code, elapsed));
                        }
                    }
                }
            }
        }
        let mut codes: Vec<_> = marks
            .iter()
            .filter_map(|mark| match mark {
                CommandBoundary::Finished(code) => Some(*code),
                _ => None,
            })
            .collect();
        if codes.is_empty() {
            codes.extend(legacy_marker(data));
        }
        state.last_exit_code = codes.last().copied().or(previous);
        drop(state);
        drop(states);
        if let Some((exit_code, duration_ms)) = long_command {
            log::debug!("[pty] long command completed duration_ms={duration_ms}");
            self.events.emit(TerminalEvent::LongCommandFinished {
                terminal_id: terminal_id.to_owned(),
                exit_code,
                duration_ms,
            });
        }
        for code in codes {
            if previous != Some(code) {
                self.emit_exit_code_changed(terminal_id, code);
                previous = Some(code);
            }
        }
        marks
    }

    /// Initialize tracking for a terminal
    ///
    /// Called when a new terminal is created.
    pub fn initialize_terminal(&self, terminal_id: &str) {
        let state = Mutex::new(ExitCodeState::default());
        self.terminal_states
            .write()
            .insert(terminal_id.to_string(), state);
    }

    /// Remove a terminal from tracking
    ///
    /// Called when a terminal is destroyed.
    pub fn remove_terminal(&self, terminal_id: &str) {
        self.terminal_states.write().remove(terminal_id);
    }

    /// Get the last known exit code for a terminal
    pub fn get_exit_code(&self, terminal_id: &str) -> Option<i32> {
        self.terminal_states
            .read()
            .get(terminal_id)
            .and_then(|s| s.lock().last_exit_code)
    }

    /// Emit exit code changed event
    fn emit_exit_code_changed(&self, terminal_id: &str, exit_code: i32) {
        self.events.emit(TerminalEvent::ExitCodeChanged {
            terminal_id: terminal_id.to_string(),
            exit_code,
        });
    }

    /// Shutdown the tracker
    ///
    /// Clears all tracked terminal states.
    pub fn shutdown(&self) {
        self.terminal_states.write().clear();
    }
}

impl Clone for ExitCodeTracker {
    fn clone(&self) -> Self {
        Self {
            terminal_states: self.terminal_states.clone(),
            events: self.events.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_live_long_command_emits_once_even_when_exit_code_repeats() {
        let events = TerminalEventHub::standalone();
        let mut rx = events.subscribe();
        let tracker = ExitCodeTracker::new(events);
        tracker.initialize_terminal("t");
        tracker.process_data("t", "\x1b]133;C\x07\x1b]133;D;0\x07\x1b]133;C\x07");
        assert!(matches!(
            rx.try_recv(),
            Ok(TerminalEvent::ExitCodeChanged { .. })
        ));
        tracker.terminal_states.read()["t"].lock().started =
            Some(Instant::now() - std::time::Duration::from_secs(11));
        tracker.process_data("t", "\x1b]133;D;0\x1b\\\x1b]133;D;0\x07");
        assert!(
            matches!(rx.try_recv(), Ok(TerminalEvent::LongCommandFinished { duration_ms, .. }) if duration_ms >= 11_000)
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn stream_handles_every_split_and_deduplicates_only_exit_events() {
        use CommandBoundary::*;
        let bytes = b"\x1b]133;A;foo\x07\x1b]133;B\x1b\\\x1b]133;C\x07\x1b]133;D;1\x1b\\\x1b]133;D;1\x07\x1b]133;D\x07";
        for split in 0..=bytes.len() {
            let events = TerminalEventHub::standalone();
            let mut rx = events.subscribe();
            let tracker = ExitCodeTracker::new(events);
            tracker.initialize_terminal("a");
            tracker.initialize_terminal("b");
            let mut marks = tracker.process_data("a", &bytes[..split]);
            assert!(tracker
                .process_data("b", "\x07\x1b]133;D;bad\x07")
                .is_empty());
            marks.extend(tracker.process_data("a", &bytes[split..]));
            assert_eq!(
                marks,
                [Prompt, Input, Output, Finished(1), Finished(1), Finished(0)]
            );
            for expected in [1, 0] {
                assert!(
                    matches!(rx.try_recv(), Ok(TerminalEvent::ExitCodeChanged { exit_code, .. }) if exit_code == expected)
                );
            }
            assert!(rx.try_recv().is_err());
            assert_eq!(tracker.get_exit_code("a"), Some(0));
        }
    }

    // Note: Full integration tests with AppHandle would require Tauri test utilities
    // These tests focus on the core parsing logic

    #[test]
    fn test_parse_exit_code_osc_133() {
        let code = ExitCodeTracker::parse_exit_code("\x1b]133;D;0\x07");
        assert_eq!(code, Some(0));
    }

    #[test]
    fn test_parse_exit_code_osc_133_with_code() {
        let code = ExitCodeTracker::parse_exit_code("\x1b]133;D;1\x07");
        assert_eq!(code, Some(1));
    }

    #[test]
    fn test_parse_exit_code_osc_133_empty() {
        let code = ExitCodeTracker::parse_exit_code("\x1b]133;D;\x07");
        assert_eq!(code, Some(0)); // Default to 0
    }

    #[test]
    fn test_parse_exit_code_marker() {
        let code = ExitCodeTracker::parse_exit_code("__SE_EXIT__127__");
        assert_eq!(code, Some(127));
    }

    #[test]
    fn test_parse_exit_code_no_match() {
        let code = ExitCodeTracker::parse_exit_code("normal output");
        assert_eq!(code, None);
    }

    #[test]
    fn test_parse_exit_code_mixed() {
        let code = ExitCodeTracker::parse_exit_code("prompt \x1b]133;D;0\x07 $ ");
        assert_eq!(code, Some(0));
    }

    #[test]
    fn test_parse_exit_code_quick_check_performance() {
        // Large string without any exit code patterns
        let data = "a".repeat(10000);
        assert_eq!(ExitCodeTracker::parse_exit_code(&data), None);
    }

    #[test]
    fn test_parse_exit_code_osc_preferred_over_marker() {
        // OSC should be tried first and returned
        let data = "\x1b]133;D;7\x07 and __SE_EXIT__99__";
        assert_eq!(ExitCodeTracker::parse_exit_code(data), Some(7));
    }

    #[test]
    fn test_parse_exit_code_multiple_osc_sequences() {
        let data = "\x1b]133;D;1\x07\x1b]133;D;2\x07";
        assert_eq!(ExitCodeTracker::parse_exit_code(data), Some(1));
    }

    #[test]
    fn test_parse_exit_code_multiple_markers() {
        let data = "__SE_EXIT__10____SE_EXIT__20__";
        assert_eq!(ExitCodeTracker::parse_exit_code(data), Some(10));
    }

    #[test]
    fn test_parse_exit_code_invalid_marker() {
        let code = ExitCodeTracker::parse_exit_code("__SE_EXIT__abc__");
        assert_eq!(code, None);
    }

    #[test]
    fn test_parse_exit_code_osc_with_non_digits() {
        // When OSC pattern has non-digits after D; (not captured by \d*), pattern doesn't match
        let code = ExitCodeTracker::parse_exit_code("\x1b]133;D;abc\x07");
        assert_eq!(code, None); // Pattern requires digits (\d*), so "abc" won't match
    }
}
