//! OSC 7 current-directory reports from PTY output.
//!
//! Shells with integration (and tools such as `zoxide`, `direnv` hooks or
//! `fish`'s built-in `fish_prompt`) emit `ESC ] 7 ; file://HOST/PATH ST` after
//! every prompt. That report is earlier and often more faithful than polling
//! the process cwd: it arrives the moment the prompt is drawn, it is the path
//! the shell believes it is in, and it works where the OS query fails.
//!
//! Only paths on this machine are accepted. Over SSH the sequence keeps
//! arriving, but it names the remote host and a remote directory that does not
//! exist here; such reports are dropped so the local cwd stays what the local
//! process-CWD poll says.
//!
//! Parsing reuses the streaming [`OscScanner`] so a sequence split across PTY
//! reads is still decoded, and an unterminated one is bounded.

use std::{path::Path, sync::Arc};

use super::cwd_tracker::CwdTracker;
use super::osc_title_tracker::OscScanner;

/// Longest OSC 7 body worth decoding. A `file://` URL for a real path stays far
/// below this; anything longer is dropped before decoding.
const MAX_BODY_BYTES: usize = 4096;

/// Longest decoded directory kept. Matches what a terminal catalog stores.
const MAX_CWD_CHARS: usize = 4096;

/// Feeds OSC 7 reports from raw PTY output into the shared [`CwdTracker`].
///
/// One tracker is owned by one PTY reader thread, so the parse state needs no
/// lock. Emission, git fan-out and deduplication all live in `CwdTracker`.
pub struct OscCwdTracker {
    terminal_id: String,
    cwd_tracker: Arc<CwdTracker>,
    scanner: OscScanner,
    local_hosts: Vec<String>,
}

impl OscCwdTracker {
    pub fn new(terminal_id: String, cwd_tracker: Arc<CwdTracker>) -> Self {
        Self {
            terminal_id,
            cwd_tracker,
            scanner: OscScanner::default(),
            local_hosts: local_host_names(),
        }
    }

    /// Feeds one raw PTY chunk. Parse state carries across calls.
    pub fn observe(&mut self, bytes: &[u8]) {
        let terminal_id = self.terminal_id.as_str();
        let cwd_tracker = Arc::clone(&self.cwd_tracker);
        let local_hosts = self.local_hosts.as_slice();
        self.scanner.observe(bytes, |body| {
            if body.len() > MAX_BODY_BYTES {
                return;
            }
            if let Some(cwd) = parse_osc7_cwd(body, local_hosts) {
                if !Path::new(&cwd).is_dir() {
                    return;
                }
                if cwd_tracker.report_observed_cwd(terminal_id, &cwd) {
                    log::debug!("[pty] osc7 cwd terminal_id={terminal_id}");
                }
            }
        });
    }
}

/// Parses one complete OSC body (`7;file://HOST/PATH`) into a local directory.
///
/// `None` when the body is not OSC 7, is not a local `file:` URL, names another
/// host, or fails to percent-decode into valid UTF-8. Directory existence is
/// checked by [`OscCwdTracker::observe`] immediately before reporting.
#[must_use]
pub fn parse_osc7_cwd(body: &[u8], local_hosts: &[String]) -> Option<String> {
    let payload = body.strip_prefix(b"7;")?;
    let payload = std::str::from_utf8(payload).ok()?.trim();
    if payload.is_empty() {
        return None;
    }

    let (host, path): (Option<&str>, &str) = if let Some(rest) = payload.strip_prefix("file://") {
        // authority ends at the first `/`; `?` and `#` end the path portion.
        let authority_end = rest.find('/').unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let path = rest.get(authority_end..).unwrap_or("");
        let host = authority.rsplit('@').next().unwrap_or("").trim();
        let host = (!host.is_empty()).then_some(host);
        (host, path)
    } else {
        return None;
    };

    let path = path.split(['?', '#']).next().unwrap_or("");
    let decoded = percent_decode(path.as_bytes())?;
    let decoded = String::from_utf8(decoded).ok()?;
    let cwd = normalize_absolute_path(&decoded)?;
    let mut chars = cwd.chars();
    let _ = chars.by_ref().take(MAX_CWD_CHARS).count();
    if chars.next().is_some() {
        return None;
    }
    if let Some(host) = host {
        if !is_local_osc7_host(host, local_hosts) {
            log::debug!("[pty] osc7 ignored remote host={host}");
            return None;
        }
    }
    Some(cwd)
}

/// Decodes `%XX` triples into raw bytes. Anything else is passed through as
/// is; a truncated or non-hex escape rejects the whole string rather than
/// yielding a path that does not exist.
#[must_use]
pub fn percent_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        let byte = input[index];
        if byte != b'%' {
            out.push(byte);
            index += 1;
            continue;
        }
        let hi = hex_value(*input.get(index + 1)?)?;
        let lo = hex_value(*input.get(index + 2)?)?;
        out.push(hi << 4 | lo);
        index += 3;
    }
    Some(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Accepts the decoded path only when it is absolute, and converts the
/// `file:///C:/Users/x` shape into the Windows `C:\Users\x` form.
#[must_use]
fn normalize_absolute_path(decoded: &str) -> Option<String> {
    if decoded.is_empty() {
        return None;
    }
    if let Some(drive) = decoded.strip_prefix('/') {
        // `/C:/...` or `/C|/...` (the older `file:///C|/` form)
        let bytes = drive.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && matches!(bytes[1], b':' | b'|') {
            let mut windows = String::from(drive.as_bytes()[0] as char);
            windows.push(':');
            windows.push('\\');
            // `drive[2..]` starts with the URL separator; the replace below
            // turns the remaining `/` into `\`.
            windows.push_str(drive[2..].trim_start_matches('/'));
            return Some(windows.replace('/', "\\"));
        }
    }
    if !decoded.starts_with('/') {
        return None;
    }
    Some(decoded.to_string())
}

/// Hosts that mean "this machine" in an OSC 7 URL: empty, loopback, or this
/// host's own name (compared case-insensitively, ignoring a `.local`/
/// `.localhost` suffix and a trailing dot).
#[must_use]
pub fn is_local_osc7_host(host: &str, local_hosts: &[String]) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return true;
    }
    if matches!(
        host.as_str(),
        "localhost" | "127.0.0.1" | "::1" | "[::1]" | "0.0.0.0"
    ) {
        return true;
    }
    let bare = strip_local_suffix(&host);
    local_hosts
        .iter()
        .map(|name| name.trim_end_matches('.').to_ascii_lowercase())
        .any(|name| name == host || strip_local_suffix(&name) == bare)
}

fn strip_local_suffix(host: &str) -> &str {
    host.strip_suffix(".localhost")
        .or_else(|| host.strip_suffix(".local"))
        .unwrap_or(host)
}

/// Names this machine goes by: the kernel hostname plus the common env
/// overrides. Empty strings are dropped; an empty list still accepts
/// loopback and host-less URLs.
#[must_use]
pub fn local_host_names() -> Vec<String> {
    let mut names = Vec::new();
    for key in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(value) = std::env::var(key) {
            if !value.trim().is_empty() {
                names.push(value);
            }
        }
    }
    #[cfg(unix)]
    {
        let mut buffer = [0u8; 256];
        // SAFETY: `gethostname` writes at most `buffer.len()` bytes into the
        // buffer we own and never reads from it; the pointer is valid for the
        // duration of the call. The result is NUL-terminated by libc.
        let rc = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
        if rc == 0 {
            let end = buffer
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(buffer.len());
            if let Ok(name) = std::str::from_utf8(&buffer[..end]) {
                if !name.trim().is_empty() {
                    names.push(name.to_string());
                }
            }
        }
    }
    names.retain(|name| !name.trim().is_empty());
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trackers::{TerminalEvent, TerminalEventHub};

    const LOCAL: &[&str] = &["MacBook-Pro.local", "macbook-pro"];

    fn locals() -> Vec<String> {
        LOCAL.iter().map(ToString::to_string).collect()
    }

    fn parse(payload: &str) -> Option<String> {
        let body = format!("7;{payload}");
        parse_osc7_cwd(body.as_bytes(), &locals())
    }

    fn tracker() -> (
        OscCwdTracker,
        Arc<CwdTracker>,
        tokio::sync::broadcast::Receiver<TerminalEvent>,
    ) {
        let events = TerminalEventHub::standalone();
        let rx = events.subscribe();
        let cwd = Arc::new(CwdTracker::new(events));
        cwd.start_tracking("term-1", std::process::id(), "/start");
        cwd.stop_polling();
        let tracker = OscCwdTracker::new("term-1".to_string(), cwd.clone());
        (tracker, cwd, rx)
    }

    fn next_cwd(rx: &mut tokio::sync::broadcast::Receiver<TerminalEvent>) -> Option<String> {
        match rx.try_recv() {
            Ok(TerminalEvent::CwdChanged { cwd, .. }) => Some(cwd),
            Ok(other) => panic!("unexpected event: {other:?}"),
            Err(_) => None,
        }
    }

    #[test]
    fn decodes_percent_escapes_including_multibyte_and_reserved_characters() {
        assert_eq!(
            parse("file://MacBook-Pro.local/Users/me/My%20Docs"),
            Some("/Users/me/My Docs".to_string())
        );
        // UTF-8 bytes percent-encoded one by one: ç -> C3 A7, 中 -> E4 B8 AD
        assert_eq!(
            parse("file://localhost/home/u/café/中文"),
            Some("/home/u/café/中文".to_string())
        );
        assert_eq!(
            parse("file:///home/u/café/中文"),
            Some("/home/u/café/中文".to_string())
        );
        // A literal `?`/`#` ends the path (URL fragment), but percent-encoded
        // `%2F`, `%3F` and `%23` decode into the path itself.
        assert_eq!(
            parse("file:///home/u/a%2Fb%3Fc%23d"),
            Some("/home/u/a/b?c#d".to_string())
        );
        assert_eq!(
            parse("file:///home/u/path?query=yes"),
            Some("/home/u/path".to_string())
        );
        assert_eq!(
            parse("file:///home/u/path#frag"),
            Some("/home/u/path".to_string())
        );
        assert_eq!(
            parse("file:///home/u/100%25"),
            Some("/home/u/100%".to_string())
        );
    }

    #[test]
    fn accepts_host_less_loopback_and_local_names_case_insensitively() {
        assert_eq!(parse("file:///tmp/x"), Some("/tmp/x".to_string()));
        assert_eq!(parse("file://localhost/tmp/x"), Some("/tmp/x".to_string()));
        assert_eq!(parse("file://LOCALHOST./tmp/x"), Some("/tmp/x".to_string()));
        assert_eq!(parse("file://127.0.0.1/tmp/x"), Some("/tmp/x".to_string()));
        assert_eq!(parse("file://[::1]/tmp/x"), Some("/tmp/x".to_string()));
        assert_eq!(
            parse("file://macbook-pro.local/tmp/x"),
            Some("/tmp/x".to_string())
        );
        assert_eq!(
            parse("file://MacBook-Pro/tmp/x"),
            Some("/tmp/x".to_string())
        );
        assert_eq!(
            parse("file://user@macbook-pro/tmp/x"),
            Some("/tmp/x".to_string())
        );
        // Bare absolute paths are no longer OSC 7 reports.
        assert_eq!(parse("/opt/src/x%20y"), None);
    }

    #[test]
    fn ignores_remote_hosts_relative_paths_and_broken_escapes() {
        // SSH to another machine: the path there is not a directory here.
        assert_eq!(parse("file://build-server.corp/home/ci"), None);
        assert_eq!(parse("file://10.0.0.5/home/ci"), None);
        assert_eq!(parse("file://not-this-host.local/tmp"), None);
        // Not a file URL and not absolute.
        assert_eq!(parse("https://example.com/x"), None);
        assert_eq!(parse("relative/path"), None);
        // Broken escapes and invalid UTF-8 reject the whole path.
        assert_eq!(parse("file:///tmp/a%zz"), None);
        assert_eq!(parse("file:///tmp/truncated%2"), None);
        assert_eq!(parse("file:///tmp/%ff%fe"), None);
        assert_eq!(parse("file:///tmp/%"), None);
        // Empty body or only the command.
        assert_eq!(parse(""), None);
        assert_eq!(parse("file://localhost"), None);
    }

    #[test]
    fn ignores_other_osc_commands_and_host_less_url_without_path() {
        assert!(parse_osc7_cwd(b"0;title", &locals()).is_none());
        assert!(parse_osc7_cwd(b"77;file:///tmp", &locals()).is_none());
        assert!(parse_osc7_cwd(b"7", &locals()).is_none());
    }

    #[test]
    fn rejects_an_absurdly_long_directory_instead_of_truncating_it() {
        let long = format!("/tmp/{}", "a".repeat(MAX_CWD_CHARS));
        assert_eq!(parse(&format!("file://localhost{long}")), None);
    }

    #[test]
    fn normalizes_windows_drive_urls() {
        assert_eq!(
            parse("file:///C:/Users/me/x%20y"),
            Some("C:\\Users\\me\\x y".to_string())
        );
        assert_eq!(
            parse("file:///C|/Users/me"),
            Some("C:\\Users\\me".to_string())
        );
    }

    #[test]
    fn local_names_include_the_kernel_hostname_when_set() {
        let names = local_host_names();
        assert!(names.iter().all(|name| !name.trim().is_empty()));
        // Whatever the machine is called, the list must classify its own name.
        if let Some(name) = names.first() {
            assert!(is_local_osc7_host(name, &names));
        }
    }

    /// Only directories that exist are reported.
    fn directory(name: &str) -> (tempfile::TempDir, String) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap().join(name);
        std::fs::create_dir(&path).unwrap();
        let path = path.to_str().unwrap().to_owned();
        (root, path)
    }

    #[tokio::test]
    async fn tracker_folds_local_reports_into_the_cwd_tracker_and_emits_once() {
        let (mut tracker, cwd, mut rx) = tracker();
        let (_root, dir) = directory("proj");
        let report = format!("\x1b]7;file://localhost{dir}\x07");
        tracker.observe(report.as_bytes());
        assert_eq!(next_cwd(&mut rx), Some(dir.clone()));
        assert_eq!(cwd.get_cwd("term-1"), Some(dir));
        // Repeated identical report: state refreshed, no second event.
        tracker.observe(report.as_bytes());
        assert_eq!(next_cwd(&mut rx), None);
        assert!(cwd.osc_trusted("term-1"));
    }

    #[tokio::test]
    async fn tracker_ignores_a_remote_host_and_keeps_the_local_cwd() {
        let (mut tracker, cwd, mut rx) = tracker();
        tracker.observe(b"\x1b]7;file://web-1/srv/app\x07");
        assert_eq!(next_cwd(&mut rx), None);
        assert_eq!(cwd.get_cwd("term-1").as_deref(), Some("/start"));
        assert!(!cwd.osc_trusted("term-1"));
    }

    #[tokio::test]
    async fn tracker_ignores_a_local_file_url_that_is_not_an_existing_directory() {
        let (mut tracker, cwd, mut rx) = tracker();
        tracker.observe(b"\x1b]7;file://localhost/definitely-not-a-real-se-manager-dir\x07");
        assert_eq!(next_cwd(&mut rx), None);
        assert_eq!(cwd.get_cwd("term-1").as_deref(), Some("/start"));
    }

    #[tokio::test]
    async fn tracker_reassembles_a_report_split_across_chunks() {
        let (mut tracker, _, mut rx) = tracker();
        let (_root, dir) = directory("a b");
        tracker.observe(b"\x1b]7;file://localh");
        assert_eq!(next_cwd(&mut rx), None);
        tracker.observe(format!("ost{}\x1b\\", dir.replace(' ', "%20")).as_bytes());
        assert_eq!(next_cwd(&mut rx), Some(dir));
    }

    #[tokio::test]
    async fn tracker_reassembles_a_split_percent_escape() {
        let (mut tracker, _, mut rx) = tracker();
        let (_root, dir) = directory("a b");
        let start = dir.strip_suffix(" b").unwrap();
        tracker.observe(format!("\x1b]7;file://{start}%2").as_bytes());
        assert_eq!(next_cwd(&mut rx), None);
        tracker.observe(b"0b\x07");
        assert_eq!(next_cwd(&mut rx), Some(dir));
    }

    #[tokio::test]
    async fn tracker_drops_unterminated_or_oversized_bodies_and_recovers() {
        let (mut tracker, _, mut rx) = tracker();
        // Never terminated: nothing is emitted.
        tracker.observe(b"\x1b]7;file:///tmp/never");
        assert_eq!(next_cwd(&mut rx), None);
        // Oversized: discarded up to its terminator.
        let mut huge = b"\x1b]7;file:///tmp/".to_vec();
        huge.extend(vec![b'a'; MAX_BODY_BYTES + 16]);
        huge.push(0x07);
        tracker.observe(&huge);
        assert_eq!(next_cwd(&mut rx), None);
        // The next well-formed report is still captured.
        tracker.observe(b"\x1b]7;file:///tmp\x07");
        assert_eq!(next_cwd(&mut rx).as_deref(), Some("/tmp"));
    }

    #[tokio::test]
    async fn tracker_for_an_untracked_terminal_emits_nothing() {
        let events = TerminalEventHub::standalone();
        let mut rx = events.subscribe();
        let cwd = Arc::new(CwdTracker::new(events));
        cwd.stop_polling();
        let mut tracker = OscCwdTracker::new("gone".to_string(), cwd);
        tracker.observe(b"\x1b]7;file:///tmp/x\x07");
        assert_eq!(next_cwd(&mut rx), None);
    }

    #[tokio::test]
    async fn tracker_does_not_read_a_report_out_of_a_dcs_payload() {
        let (mut tracker, _, mut rx) = tracker();
        tracker.observe(b"\x1bPtmux;\x1b]7;file:///tmp/inner\x07\x1b\\");
        assert_eq!(next_cwd(&mut rx), None);
        tracker.observe(b"\x1b]7;file:///tmp\x07");
        assert_eq!(next_cwd(&mut rx).as_deref(), Some("/tmp"));
    }
}
