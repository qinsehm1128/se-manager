use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

#[derive(Default)]
struct Binding {
    active: Option<Shortcut>,
    // If both unregister and rollback failed, retry cleanup before the next change.
    pending_cleanup: Option<Shortcut>,
}

trait Registrar {
    fn register(&self, key: Shortcut) -> Result<(), String>;
    fn unregister(&self, key: Shortcut) -> Result<(), String>;
}

impl Binding {
    fn replace(
        &mut self,
        registrar: &impl Registrar,
        next: Option<Shortcut>,
    ) -> Result<(), String> {
        if let Some(stale) = self.pending_cleanup {
            registrar.unregister(stale)?;
            self.pending_cleanup = None;
        }
        if self.active == next {
            return Ok(());
        }
        if let Some(key) = next {
            registrar.register(key)?;
        }
        if let Some(old) = self.active {
            if let Err(error) = registrar.unregister(old) {
                if let Some(key) = next {
                    if let Err(rollback) = registrar.unregister(key) {
                        self.pending_cleanup = Some(key);
                        return Err(format!("{error}; rollback failed: {rollback}"));
                    }
                }
                return Err(error);
            }
        }
        self.active = next;
        Ok(())
    }
}

static BINDING: Mutex<Binding> = Mutex::new(Binding {
    active: None,
    pending_cleanup: None,
});
// The plugin calls handlers under its own map lock. Never lock BINDING there.
static ACTIVE_ID: AtomicU32 = AtomicU32::new(0);

impl Registrar for AppHandle {
    fn register(&self, key: Shortcut) -> Result<(), String> {
        let pressed = AtomicBool::new(false);
        self.global_shortcut()
            .on_shortcut(key, move |app, shortcut, event| {
                if event.state != ShortcutState::Pressed {
                    pressed.store(false, Ordering::Release);
                    return;
                }
                if ACTIVE_ID.load(Ordering::Acquire) != shortcut.id()
                    || pressed.swap(true, Ordering::AcqRel)
                {
                    return;
                }
                crate::external_open::focus_main_window(app);
                if let Some(host) =
                    app.try_state::<crate::plugin_capability_gateway::PluginHostGatewayState>()
                {
                    host.event_bus
                        .publish("shortcuts.quickTerminal", serde_json::json!({}));
                }
                if let Err(error) = app.emit_to("main", "quick-terminal:global-hotkey", ()) {
                    log::warn!("operation=quick_terminal_hotkey_emit error={error}");
                }
            })
            .map_err(|e| format!("failed to register global shortcut: {e}"))
    }

    fn unregister(&self, key: Shortcut) -> Result<(), String> {
        self.global_shortcut()
            .unregister(key)
            .map_err(|e| format!("failed to unregister global shortcut: {e}"))
    }
}

pub(super) fn current() -> Option<String> {
    BINDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .active
        .map(|key| key.to_string())
}

fn parse(text: &str) -> Result<Shortcut, String> {
    let key = text.trim().parse::<Shortcut>().map_err(|e| e.to_string())?;
    if key.mods.is_empty() {
        return Err("global shortcut requires a modifier".into());
    }
    Ok(key)
}

// Only run transactions on the main thread: plugin registration itself
// synchronously hops there, so a background writer must never hold the lock.
pub(super) async fn set(app: AppHandle, shortcut: Option<String>) -> Result<(), String> {
    let next = shortcut.as_deref().map(parse).transpose()?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let registrar = app.clone();
    app.run_on_main_thread(move || {
        let mut binding = BINDING.lock().unwrap_or_else(|e| e.into_inner());
        let result = binding.replace(&registrar, next);
        ACTIVE_ID.store(binding.active.map_or(0, |key| key.id()), Ordering::Release);
        if tx.send(result).is_err() {
            log::warn!("operation=quick_terminal_hotkey_set stable_code=CALLER_GONE");
        }
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())??;
    log::info!(
        "operation=quick_terminal_hotkey_set enabled={}",
        next.is_some()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        calls: RefCell<Vec<(bool, Shortcut)>>,
        conflict: Option<Shortcut>,
        failed_removal: Option<Shortcut>,
    }
    impl Registrar for Fake {
        fn register(&self, key: Shortcut) -> Result<(), String> {
            self.calls.borrow_mut().push((true, key));
            if self.conflict == Some(key) {
                return Err("conflict".into());
            }
            Ok(())
        }
        fn unregister(&self, key: Shortcut) -> Result<(), String> {
            self.calls.borrow_mut().push((false, key));
            if self.failed_removal == Some(key) {
                return Err("unregister".into());
            }
            Ok(())
        }
    }

    #[test]
    fn first_same_change_and_clear_are_ordered() {
        let mut state = Binding::default();
        let fake = Fake::default();
        let a = parse("Ctrl+K").unwrap();
        let b = parse("Alt+Space").unwrap();
        assert!(parse("KeyX").is_err());
        state.replace(&fake, Some(a)).unwrap();
        state
            .replace(&fake, Some(parse("control+KeyK").unwrap()))
            .unwrap();
        assert_eq!(state.active, Some(a));
        state.replace(&fake, Some(b)).unwrap();
        assert_eq!(state.active, Some(b));
        state.replace(&fake, None).unwrap();
        assert_eq!(state.active, None);
        assert_eq!(
            fake.calls.take(),
            [(true, a), (true, b), (false, a), (false, b)]
        );
    }

    #[test]
    fn conflict_and_unregister_failure_preserve_old_binding() {
        let mut state = Binding::default();
        let a = parse("Ctrl+K").unwrap();
        let b = parse("Alt+Space").unwrap();
        let mut fake = Fake {
            conflict: Some(b),
            ..Fake::default()
        };
        state.replace(&fake, Some(a)).unwrap();
        assert!(state.replace(&fake, Some(b)).is_err());
        assert_eq!(fake.calls.take(), [(true, a), (true, b)]);
        assert_eq!(state.active, Some(a));
        fake.conflict = None;
        fake.failed_removal = Some(a);
        assert!(state.replace(&fake, Some(b)).is_err());
        assert_eq!(fake.calls.take(), [(true, b), (false, a), (false, b)]);
        assert!(state.replace(&fake, None).is_err());
        assert_eq!(state.active, Some(a));
    }
}
