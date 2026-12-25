//! Desktop only. Web and remote hosts never dispatch these operations.
mod agent_sleep;
#[cfg(desktop)]
mod hotkey;

use serde::Serialize;
use tauri::AppHandle;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopCapabilityState {
    pub agent_sleep_supported: bool,
    pub agent_sleep_prevention: bool,
    pub quick_terminal_global_hotkey: Option<String>,
}

#[tauri::command]
pub fn desktop_capabilities_state() -> DesktopCapabilityState {
    DesktopCapabilityState {
        agent_sleep_supported: agent_sleep::SUPPORTED,
        agent_sleep_prevention: agent_sleep::held(),
        #[cfg(desktop)]
        quick_terminal_global_hotkey: hotkey::current(),
        #[cfg(not(desktop))]
        quick_terminal_global_hotkey: None,
    }
}

#[tauri::command]
pub fn set_agent_sleep_prevention(active: bool) -> Result<DesktopCapabilityState, String> {
    agent_sleep::set(active).inspect_err(|error| {
        log::warn!("operation=agent_sleep_prevention active={active} error={error}");
    })?;
    Ok(desktop_capabilities_state())
}

#[tauri::command]
pub async fn set_quick_terminal_global_hotkey(
    app: AppHandle,
    shortcut: Option<String>,
) -> Result<DesktopCapabilityState, String> {
    #[cfg(desktop)]
    {
        hotkey::set(app, shortcut).await.inspect_err(|error| {
            log::warn!("operation=quick_terminal_hotkey_set error={error}");
        })?;
        Ok(desktop_capabilities_state())
    }
    #[cfg(not(desktop))]
    {
        Err("global shortcuts are only available in the desktop app".into())
    }
}
