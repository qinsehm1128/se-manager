//! OS-backed desktop capabilities. Renderer callers gate this module with
//! `isTauriContext`; browser and se-server have no equivalent operation.
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopCapabilityState {
    pub agent_sleep_prevention: bool,
    pub quick_terminal_global_hotkey: Option<String>,
}

static AGENT_SLEEP_PREVENTION: AtomicBool = AtomicBool::new(false);
static QUICK_TERMINAL_HOTKEY: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn hotkey_state() -> &'static Mutex<Option<String>> {
    QUICK_TERMINAL_HOTKEY.get_or_init(|| Mutex::new(None))
}

#[tauri::command]
pub fn desktop_capabilities_state() -> DesktopCapabilityState {
    let hotkey = hotkey_state().lock().unwrap_or_else(|p| p.into_inner()).clone();
    DesktopCapabilityState {
        agent_sleep_prevention: AGENT_SLEEP_PREVENTION.load(Ordering::Acquire),
        quick_terminal_global_hotkey: hotkey,
    }
}

#[tauri::command]
pub fn set_agent_sleep_prevention(active: bool) -> Result<DesktopCapabilityState, String> {
    AGENT_SLEEP_PREVENTION.store(active, Ordering::Release);
    crate::screen::host_state::set_prevent_agent_sleep(active);
    log::info!("operation=agent_sleep_prevention active={active} stable_code=OK");
    Ok(desktop_capabilities_state())
}

#[cfg(desktop)]
#[tauri::command]
pub fn set_quick_terminal_global_hotkey(
    app: AppHandle,
    shortcut: Option<String>,
) -> Result<DesktopCapabilityState, String> {
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
    let parsed = shortcut.as_deref().filter(|v| !v.trim().is_empty())
        .map(|v| v.parse::<Shortcut>().map_err(|e| e.to_string())).transpose()?;
    let old = hotkey_state().lock().unwrap_or_else(|p| p.into_inner()).clone();
    if let Some(new_shortcut) = parsed {
        let emit_app = app.clone();
        app.global_shortcut().on_shortcut(new_shortcut, move |_app, _key, event| {
            if event.state == ShortcutState::Pressed {
                if let Err(error) = emit_app.emit("quick-terminal:global-hotkey", ()) {
                    log::warn!("operation=quick_terminal_hotkey_emit stable_code=EMIT_FAILED error={error}");
                }
            }
        }).map_err(|e| format!("failed to register global shortcut: {e}"))?;
    }
    if let Some(previous) = old.as_deref().and_then(|v| v.parse::<Shortcut>().ok()) {
        if let Err(error) = app.global_shortcut().unregister(previous) {
            log::warn!("operation=quick_terminal_hotkey_unregister stable_code=UNREGISTER_FAILED error={error}");
        }
    }
    *hotkey_state().lock().unwrap_or_else(|p| p.into_inner()) = shortcut.filter(|v| !v.trim().is_empty());
    log::info!("operation=quick_terminal_hotkey_set stable_code=OK");
    Ok(desktop_capabilities_state())
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn set_quick_terminal_global_hotkey(_shortcut: Option<String>) -> Result<DesktopCapabilityState, String> {
    Err("global shortcuts are only available in the desktop app".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sleep_prevention_reports_transitions_without_real_os_registration() {
        set_agent_sleep_prevention(false).unwrap();
        set_agent_sleep_prevention(true).unwrap();
        assert!(desktop_capabilities_state().agent_sleep_prevention);
        set_agent_sleep_prevention(false).unwrap();
        assert!(!desktop_capabilities_state().agent_sleep_prevention);
    }
}
