//! Forwards copies made on this host to a connected device. Clipboard text
//! never enters logs.
use std::sync::Arc;

use super::{clipboard_fingerprint, clipboard_payload_within_limit, Clipboard, SystemClipboard};

/// Test-only clipboard override. Connections are driven by the current-thread
/// test runtime, so a thread-local is enough.
#[cfg(test)]
type TestClipboard = Box<dyn Clipboard>;

#[cfg(test)]
thread_local! {
    static TEST_CLIPBOARD: std::cell::RefCell<Option<TestClipboard>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_test_clipboard(clipboard: TestClipboard) {
    TEST_CLIPBOARD.with(|slot| *slot.borrow_mut() = Some(clipboard));
}

pub(crate) fn clipboard_backend() -> Arc<dyn Clipboard> {
    #[cfg(test)]
    if let Some(clipboard) = TEST_CLIPBOARD.with(|slot| slot.borrow_mut().take()) {
        return Arc::from(clipboard);
    }
    Arc::new(SystemClipboard)
}

/// Follows the host clipboard for one connected device.
#[derive(Default)]
pub(crate) struct ClipboardFollow {
    pub(crate) active: bool,
    text: Option<u64>,
    change: Option<i64>,
}

impl ClipboardFollow {
    /// Starts from what is on the clipboard now. Connecting must not
    /// replace the device's own clipboard with something copied here earlier.
    pub(crate) fn begin(&mut self, clipboard: &dyn Clipboard) {
        if self.active {
            return;
        }
        self.active = true;
        self.change = clipboard.change_count().ok().flatten();
        if self.change.is_none() {
            self.text = clipboard
                .read_text_for_sync()
                .ok()
                .map(|text| clipboard_fingerprint(&text));
        }
    }

    /// The device already has `text`, so the next poll must not echo it.
    pub(crate) fn known(&mut self, text: &str, change: Option<i64>) {
        self.active = true;
        self.text = Some(clipboard_fingerprint(text));
        self.change = change;
    }

    pub(crate) fn stop(&mut self) {
        *self = Self::default();
    }

    /// Text copied on this Mac since the last look.
    pub(crate) fn poll(&mut self, clipboard: &dyn Clipboard) -> Option<String> {
        if !self.active {
            return None;
        }
        let change = match clipboard.change_count() {
            Ok(change) => change,
            Err(error) => {
                // This platform has no clipboard to follow.
                log::info!("operation=clipboard_sync stable_code={}", error.code());
                self.stop();
                return None;
            }
        };
        if change.is_some() {
            if change == self.change {
                return None;
            }
            self.change = change;
        }
        match clipboard.read_text_for_sync() {
            Ok(text) if clipboard_payload_within_limit(&text) => {
                let fingerprint = clipboard_fingerprint(&text);
                if change.is_none() && self.text == Some(fingerprint) {
                    return None;
                }
                self.text = Some(fingerprint);
                log::debug!("operation=clipboard_sync stable_code=OK");
                Some(text)
            }
            Ok(_) => {
                // Oversized host clipboard: never forward it.
                log::debug!("operation=clipboard_sync stable_code=TOO_LARGE");
                None
            }
            Err(error) => {
                // One unreadable copy must not end synchronization.
                log::warn!("operation=clipboard_sync stable_code={}", error.code());
                None
            }
        }
    }
}
