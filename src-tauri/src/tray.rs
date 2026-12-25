//! Dynamic system tray menu with Needs You / Working terminal status lists,
//! item capping, coalesced refreshes, and click-to-focus terminal jump events.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
#[cfg(desktop)]
use tauri::{Emitter, Manager};

use crate::web::project_registry::ProjectRegistry;

pub const TRAY_ID: &str = "se-manager-tray";
pub const TRAY_MENU_SHOW: &str = "tray-show";
pub const TRAY_MENU_QUIT: &str = "tray-quit";
#[cfg(unix)]
pub const TRAY_MENU_QUIT_END_SESSIONS: &str = "tray-quit-end-sessions";
pub const TRAY_JUMP_TERMINAL_EVENT: &str = "tray:jump-to-terminal";

pub const MAX_TRAY_ITEMS_PER_SECTION: usize = 8;
pub const MAX_LABEL_CHARS: usize = 64;
pub const MAX_ID_BYTES: usize = 256;
pub const TRAY_REFRESH_COALESCE_MS: u64 = 150;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrayStatusEntry {
    pub terminal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrayStatusSnapshot {
    #[serde(default)]
    pub needs_you: Vec<TrayStatusEntry>,
    #[serde(default)]
    pub working: Vec<TrayStatusEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrayJumpTarget {
    pub terminal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct TrayMenuLabels {
    pub show: &'static str,
    pub needs_you: &'static str,
    pub working: &'static str,
    pub quit: &'static str,
    pub quit_keep_sessions: &'static str,
    pub quit_end_sessions: &'static str,
    pub is_zh: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayMenuItemSpec {
    Action {
        id: String,
        label: String,
        enabled: bool,
    },
    Separator,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMenuPlan {
    pub items: Vec<TrayMenuItemSpec>,
    pub jump_targets: HashMap<String, TrayJumpTarget>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoalesceAction {
    Unchanged,
    Schedule,
    Coalesced,
}

#[derive(Default)]
struct TrayCoordinatorInner {
    latest: TrayStatusSnapshot,
    applied: Option<TrayStatusSnapshot>,
    jump_targets: HashMap<String, TrayJumpTarget>,
    refresh_scheduled: bool,
}

pub struct TrayStatusCoordinator {
    inner: Mutex<TrayCoordinatorInner>,
}

impl TrayStatusCoordinator {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(TrayCoordinatorInner::default()),
        }
    }

    pub fn stage_update(&self, normalized: TrayStatusSnapshot) -> CoalesceAction {
        let mut inner = self.inner.lock();
        if !inner.refresh_scheduled && inner.applied.as_ref() == Some(&normalized) {
            inner.latest = normalized;
            return CoalesceAction::Unchanged;
        }
        inner.latest = normalized;
        if inner.refresh_scheduled {
            CoalesceAction::Coalesced
        } else {
            inner.refresh_scheduled = true;
            CoalesceAction::Schedule
        }
    }

    pub fn take_pending_for_apply(&self) -> Option<TrayStatusSnapshot> {
        let mut inner = self.inner.lock();
        inner.refresh_scheduled = false;
        if inner.applied.as_ref() == Some(&inner.latest) {
            return None;
        }
        // Until this one is applied, even a return to the old status needs a refresh.
        inner.applied = None;
        Some(inner.latest.clone())
    }

    pub fn latest_snapshot(&self) -> TrayStatusSnapshot {
        self.inner.lock().latest.clone()
    }

    pub fn mark_applied(
        &self,
        snapshot: TrayStatusSnapshot,
        jump_targets: HashMap<String, TrayJumpTarget>,
    ) {
        let mut inner = self.inner.lock();
        inner.applied = Some(snapshot);
        inner.jump_targets = jump_targets;
    }

    pub fn resolve_jump_target(&self, menu_id: &str) -> Option<TrayJumpTarget> {
        self.inner.lock().jump_targets.get(menu_id).cloned()
    }
}

impl Default for TrayStatusCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

static TRAY_COORDINATOR: OnceLock<TrayStatusCoordinator> = OnceLock::new();

fn global_coordinator() -> &'static TrayStatusCoordinator {
    TRAY_COORDINATOR.get_or_init(TrayStatusCoordinator::new)
}

fn sanitize_single_line(input: &str, max_chars: usize) -> String {
    let cleaned: String = input
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count <= max_chars {
        return collapsed;
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = collapsed.chars().take(keep).collect();
    format!("{prefix}…")
}

fn format_entry_label(entry: &TrayStatusEntry) -> String {
    match entry.detail.as_deref() {
        Some(detail) if !detail.is_empty() => {
            sanitize_single_line(&format!("{} — {}", entry.title, detail), MAX_LABEL_CHARS)
        }
        _ => sanitize_single_line(&entry.title, MAX_LABEL_CHARS),
    }
}

fn format_overflow_label(is_zh: bool, hidden_count: usize) -> String {
    if is_zh {
        format!("另有 {hidden_count} 项")
    } else {
        format!("+{hidden_count} more")
    }
}

fn is_valid_id(id: &str) -> bool {
    let trimmed = id.trim();
    !trimmed.is_empty() && trimmed.len() <= MAX_ID_BYTES && !trimmed.chars().any(char::is_control)
}

/// Normalize, sanitize, deduplicate, and scope-check a tray status snapshot.
/// Needs You entries take precedence over Working entries for the same terminal.
pub fn normalize_snapshot(
    snapshot: TrayStatusSnapshot,
    allowed_project: Option<&dyn Fn(&str) -> bool>,
) -> TrayStatusSnapshot {
    let mut seen_terminals = HashSet::new();

    let mut filter_entries = |entries: Vec<TrayStatusEntry>| -> Vec<TrayStatusEntry> {
        let mut out = Vec::new();
        for entry in entries {
            if !is_valid_id(&entry.terminal_id) {
                log::warn!(
                    target: "se_manager::tray",
                    "dropping tray entry with invalid terminal_id"
                );
                continue;
            }
            let terminal_id = entry.terminal_id.trim().to_string();
            let project_id = entry
                .project_id
                .as_deref()
                .map(str::trim)
                .filter(|pid| !pid.is_empty())
                .map(str::to_string);

            if let Some(pid) = project_id.as_deref() {
                if !is_valid_id(pid) {
                    log::warn!(
                        target: "se_manager::tray",
                        "dropping tray entry with invalid project_id"
                    );
                    continue;
                }
                if let Some(check) = allowed_project {
                    if !check(pid) {
                        log::warn!(
                            target: "se_manager::tray",
                            "dropping tray entry for unauthorized project_id={pid}"
                        );
                        continue;
                    }
                }
            }

            if !seen_terminals.insert(terminal_id.clone()) {
                continue;
            }

            let title_clean = sanitize_single_line(&entry.title, MAX_LABEL_CHARS);
            let title = if title_clean.is_empty() {
                sanitize_single_line(&terminal_id, MAX_LABEL_CHARS)
            } else {
                title_clean
            };
            let detail = entry
                .detail
                .as_deref()
                .map(|d| sanitize_single_line(d, MAX_LABEL_CHARS))
                .filter(|d| !d.is_empty());

            out.push(TrayStatusEntry {
                terminal_id,
                project_id,
                title,
                detail,
            });
        }
        out
    };

    let needs_you = filter_entries(snapshot.needs_you);
    let working = filter_entries(snapshot.working);

    TrayStatusSnapshot { needs_you, working }
}

fn push_section(
    items: &mut Vec<TrayMenuItemSpec>,
    jump_targets: &mut HashMap<String, TrayJumpTarget>,
    section_key: &str,
    header_label: &str,
    entries: &[TrayStatusEntry],
    is_zh: bool,
) {
    if entries.is_empty() {
        return;
    }

    items.push(TrayMenuItemSpec::Separator);
    items.push(TrayMenuItemSpec::Action {
        id: format!("tray-header:{section_key}"),
        label: format!("{header_label} ({})", entries.len()),
        enabled: false,
    });

    for (idx, entry) in entries.iter().take(MAX_TRAY_ITEMS_PER_SECTION).enumerate() {
        let menu_id = format!("tray-jump:{section_key}:{idx}");
        jump_targets.insert(
            menu_id.clone(),
            TrayJumpTarget {
                terminal_id: entry.terminal_id.clone(),
                project_id: entry.project_id.clone(),
            },
        );
        items.push(TrayMenuItemSpec::Action {
            id: menu_id,
            label: format_entry_label(entry),
            enabled: true,
        });
    }

    if entries.len() > MAX_TRAY_ITEMS_PER_SECTION {
        let hidden = entries.len() - MAX_TRAY_ITEMS_PER_SECTION;
        items.push(TrayMenuItemSpec::Action {
            id: format!("tray-more:{section_key}"),
            label: format_overflow_label(is_zh, hidden),
            enabled: false,
        });
    }
}

/// Build the deterministic tray menu plan from a normalized snapshot and labels.
pub fn plan_tray_menu(snapshot: &TrayStatusSnapshot, labels: &TrayMenuLabels) -> TrayMenuPlan {
    let mut items = Vec::new();
    let mut jump_targets = HashMap::new();

    items.push(TrayMenuItemSpec::Action {
        id: TRAY_MENU_SHOW.to_string(),
        label: labels.show.to_string(),
        enabled: true,
    });

    push_section(
        &mut items,
        &mut jump_targets,
        "needs",
        labels.needs_you,
        &snapshot.needs_you,
        labels.is_zh,
    );
    push_section(
        &mut items,
        &mut jump_targets,
        "working",
        labels.working,
        &snapshot.working,
        labels.is_zh,
    );

    items.push(TrayMenuItemSpec::Separator);

    #[cfg(unix)]
    {
        items.push(TrayMenuItemSpec::Action {
            id: TRAY_MENU_QUIT.to_string(),
            label: labels.quit_keep_sessions.to_string(),
            enabled: true,
        });
        items.push(TrayMenuItemSpec::Action {
            id: TRAY_MENU_QUIT_END_SESSIONS.to_string(),
            label: labels.quit_end_sessions.to_string(),
            enabled: true,
        });
    }

    #[cfg(not(unix))]
    {
        items.push(TrayMenuItemSpec::Action {
            id: TRAY_MENU_QUIT.to_string(),
            label: labels.quit.to_string(),
            enabled: true,
        });
    }

    TrayMenuPlan {
        items,
        jump_targets,
    }
}

#[cfg(desktop)]
fn build_tauri_menu_from_plan<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    plan: &TrayMenuPlan,
) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem};

    let mut builder = MenuBuilder::new(app);
    for spec in &plan.items {
        match spec {
            TrayMenuItemSpec::Separator => {
                let sep = PredefinedMenuItem::separator(app)?;
                builder = builder.item(&sep);
            }
            TrayMenuItemSpec::Action { id, label, enabled } => {
                let item = MenuItemBuilder::with_id(id, label)
                    .enabled(*enabled)
                    .build(app)?;
                builder = builder.item(&item);
            }
        }
    }
    builder.build()
}

/// Build the desktop tray menu using the latest staged status snapshot.
#[cfg(desktop)]
pub fn build_tray_menu<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    labels: &TrayMenuLabels,
) -> tauri::Result<tauri::menu::Menu<R>> {
    let snapshot = global_coordinator().latest_snapshot();
    build_tauri_menu_from_plan(app, &plan_tray_menu(&snapshot, labels))
}

/// Rebuild the visible tray menu, for example in another language.
#[cfg(desktop)]
pub fn refresh_tray_menu<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    labels: &TrayMenuLabels,
) -> Result<(), String> {
    apply_snapshot_to_tray(app, global_coordinator().latest_snapshot(), labels)
}

#[cfg(desktop)]
fn apply_snapshot_to_tray<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    snapshot: TrayStatusSnapshot,
    labels: &TrayMenuLabels,
) -> Result<(), String> {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        log::warn!(target: "se_manager::tray", "tray icon not found during status refresh");
        return Ok(());
    };
    let plan = plan_tray_menu(&snapshot, labels);
    let menu = build_tauri_menu_from_plan(app, &plan).map_err(|error| {
        log::error!(target: "se_manager::tray", "failed to build tray menu: {error}");
        error.to_string()
    })?;
    tray.set_menu(Some(menu)).map_err(|error| {
        log::error!(target: "se_manager::tray", "failed to set tray menu: {error}");
        error.to_string()
    })?;
    global_coordinator().mark_applied(snapshot, plan.jump_targets);
    Ok(())
}

/// Show/focus the main window and emit a jump event when a dynamic tray status item is clicked.
#[cfg(desktop)]
pub fn handle_jump_menu_event<R: tauri::Runtime>(app: &tauri::AppHandle<R>, menu_id: &str) -> bool {
    let Some(target) = global_coordinator().resolve_jump_target(menu_id) else {
        return false;
    };

    if let Some(window) = app.get_webview_window("main") {
        if let Err(error) = window.show() {
            log::warn!(target: "se_manager::tray", "tray jump window.show failed: {error}");
        }
        if let Err(error) = window.unminimize() {
            log::warn!(target: "se_manager::tray", "tray jump window.unminimize failed: {error}");
        }
        if let Err(error) = window.set_focus() {
            log::warn!(target: "se_manager::tray", "tray jump window.set_focus failed: {error}");
        }
    } else {
        log::warn!(target: "se_manager::tray", "tray jump could not find main window");
    }

    if let Err(error) = app.emit(TRAY_JUMP_TERMINAL_EVENT, &target) {
        log::error!(
            target: "se_manager::tray",
            "failed to emit {TRAY_JUMP_TERMINAL_EVENT}: {error}"
        );
    }

    true
}

/// Update the system tray status sections (Needs You / Working) with coalesced refresh.
/// Returns `Ok(true)` when a change was staged, or `Ok(false)` when unchanged or unsupported.
#[tauri::command]
pub fn update_tray_status(
    app: tauri::AppHandle,
    registry: tauri::State<'_, Arc<ProjectRegistry>>,
    snapshot: TrayStatusSnapshot,
) -> Result<bool, String> {
    let allowed_projects: Option<HashSet<String>> = if registry.is_empty() {
        None
    } else {
        Some(
            registry
                .snapshot()
                .projects
                .into_iter()
                .map(|p| p.id)
                .collect(),
        )
    };
    let check_project = |pid: &str| {
        allowed_projects
            .as_ref()
            .map_or(true, |known| known.contains(pid))
    };
    let normalized = normalize_snapshot(
        snapshot,
        allowed_projects
            .as_ref()
            .map(|_| &check_project as &dyn Fn(&str) -> bool),
    );

    #[cfg(desktop)]
    {
        match global_coordinator().stage_update(normalized) {
            CoalesceAction::Unchanged => Ok(false),
            CoalesceAction::Coalesced => Ok(true),
            CoalesceAction::Schedule => {
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(TRAY_REFRESH_COALESCE_MS)).await;
                    let app = app_handle.clone();
                    // The language switch runs there too, so refreshes never overlap.
                    let scheduled = app_handle.run_on_main_thread(move || {
                        let Some(pending) = global_coordinator().take_pending_for_apply() else {
                            return;
                        };
                        let labels = crate::current_tray_labels();
                        if let Err(error) = apply_snapshot_to_tray(&app, pending, &labels) {
                            log::warn!(
                                target: "se_manager::tray",
                                "coalesced tray refresh failed: {error}"
                            );
                        }
                    });
                    if let Err(error) = scheduled {
                        log::warn!(
                            target: "se_manager::tray",
                            "tray refresh could not be scheduled: {error}"
                        );
                    }
                });
                Ok(true)
            }
        }
    }

    #[cfg(not(desktop))]
    {
        let _ = (&app, normalized);
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn en_labels() -> TrayMenuLabels {
        TrayMenuLabels {
            show: "Show Se",
            needs_you: "Needs You",
            working: "Working",
            quit: "Quit Se",
            quit_keep_sessions: "Quit Se (Keep Terminals Running)",
            quit_end_sessions: "Quit Se and End All Terminals",
            is_zh: false,
        }
    }

    fn zh_labels() -> TrayMenuLabels {
        TrayMenuLabels {
            show: "显示 Se",
            needs_you: "待处理",
            working: "工作中",
            quit: "退出 Se",
            quit_keep_sessions: "退出 Se（保留终端）",
            quit_end_sessions: "退出 Se 并结束所有终端",
            is_zh: true,
        }
    }

    fn entry(terminal_id: &str, project_id: Option<&str>, title: &str) -> TrayStatusEntry {
        TrayStatusEntry {
            terminal_id: terminal_id.to_string(),
            project_id: project_id.map(str::to_string),
            title: title.to_string(),
            detail: None,
        }
    }

    #[test]
    fn normalize_snapshot_validates_scope_deduplicates_and_sanitizes() {
        let allowed = |pid: &str| pid == "proj-1";
        let raw = TrayStatusSnapshot {
            needs_you: vec![
                entry("", Some("proj-1"), "Empty id"),
                entry("term-unauth", Some("proj-evil"), "Unauthorized"),
                TrayStatusEntry {
                    terminal_id: "term-1".to_string(),
                    project_id: Some("proj-1".to_string()),
                    title: "Claude\n\t1".to_string(),
                    detail: Some("Approval\rneeded".to_string()),
                },
                // Duplicate in same section is dropped
                entry("term-1", Some("proj-1"), "Duplicate"),
            ],
            working: vec![
                // Duplicate across sections: Needs You wins
                entry("term-1", Some("proj-1"), "Working dup"),
                // Quick terminal without project_id is allowed
                entry("term-quick", None, ""),
            ],
        };

        let normalized = normalize_snapshot(raw, Some(&allowed));
        assert_eq!(normalized.needs_you.len(), 1);
        assert_eq!(normalized.needs_you[0].terminal_id, "term-1");
        assert_eq!(normalized.needs_you[0].title, "Claude 1");
        assert_eq!(
            normalized.needs_you[0].detail.as_deref(),
            Some("Approval needed")
        );

        assert_eq!(normalized.working.len(), 1);
        assert_eq!(normalized.working[0].terminal_id, "term-quick");
        assert_eq!(normalized.working[0].title, "term-quick");
    }

    #[test]
    fn plan_tray_menu_empty_preserves_show_and_quit_only() {
        let plan = plan_tray_menu(&TrayStatusSnapshot::default(), &en_labels());
        assert!(plan.jump_targets.is_empty());

        let action_ids: Vec<&str> = plan
            .items
            .iter()
            .filter_map(|item| match item {
                TrayMenuItemSpec::Action { id, .. } => Some(id.as_str()),
                TrayMenuItemSpec::Separator => None,
            })
            .collect();

        assert_eq!(action_ids.first().copied(), Some(TRAY_MENU_SHOW));
        assert!(action_ids.contains(&TRAY_MENU_QUIT));
        #[cfg(unix)]
        assert!(action_ids.contains(&TRAY_MENU_QUIT_END_SESSIONS));
    }

    #[test]
    fn plan_tray_menu_caps_each_section_and_maps_jump_targets() {
        let needs_you: Vec<TrayStatusEntry> = (0..10)
            .map(|i| entry(&format!("t-need-{i}"), Some("proj-1"), &format!("Need {i}")))
            .collect();
        let working: Vec<TrayStatusEntry> = (0..9)
            .map(|i| entry(&format!("t-work-{i}"), Some("proj-1"), &format!("Work {i}")))
            .collect();

        let snapshot = TrayStatusSnapshot { needs_you, working };
        let plan = plan_tray_menu(&snapshot, &en_labels());

        assert_eq!(plan.jump_targets.len(), MAX_TRAY_ITEMS_PER_SECTION * 2);
        assert_eq!(
            plan.jump_targets.get("tray-jump:needs:0"),
            Some(&TrayJumpTarget {
                terminal_id: "t-need-0".to_string(),
                project_id: Some("proj-1".to_string()),
            })
        );
        assert!(plan.jump_targets.get("tray-jump:needs:8").is_none());

        let labels: Vec<(&str, &str, bool)> = plan
            .items
            .iter()
            .filter_map(|item| match item {
                TrayMenuItemSpec::Action { id, label, enabled } => {
                    Some((id.as_str(), label.as_str(), *enabled))
                }
                TrayMenuItemSpec::Separator => None,
            })
            .collect();

        assert!(labels.contains(&("tray-header:needs", "Needs You (10)", false)));
        assert!(labels.contains(&("tray-more:needs", "+2 more", false)));
        assert!(labels.contains(&("tray-header:working", "Working (9)", false)));
        assert!(labels.contains(&("tray-more:working", "+1 more", false)));
        assert!(labels
            .iter()
            .any(|(id, _, enabled)| *id == TRAY_MENU_QUIT && *enabled));
    }

    #[test]
    fn plan_tray_menu_supports_zh_cn_labels() {
        let needs_you: Vec<TrayStatusEntry> = (0..9)
            .map(|i| entry(&format!("t-{i}"), None, &format!("终端 {i}")))
            .collect();
        let plan = plan_tray_menu(
            &TrayStatusSnapshot {
                needs_you,
                working: Vec::new(),
            },
            &zh_labels(),
        );

        let has_zh_header = plan.items.iter().any(|item| {
            matches!(
                item,
                TrayMenuItemSpec::Action { id, label, enabled: false }
                    if id == "tray-header:needs" && label == "待处理 (9)"
            )
        });
        let has_zh_more = plan.items.iter().any(|item| {
            matches!(
                item,
                TrayMenuItemSpec::Action { id, label, enabled: false }
                    if id == "tray-more:needs" && label == "另有 1 项"
            )
        });
        assert!(has_zh_header);
        assert!(has_zh_more);
    }

    #[test]
    fn coordinator_coalesces_burst_updates_and_skips_unchanged() {
        let coord = TrayStatusCoordinator::new();
        let snap1 = TrayStatusSnapshot {
            needs_you: vec![entry("t-1", Some("p-1"), "Agent 1")],
            working: Vec::new(),
        };
        let snap2 = TrayStatusSnapshot {
            needs_you: vec![
                entry("t-1", Some("p-1"), "Agent 1"),
                entry("t-2", Some("p-1"), "Agent 2"),
            ],
            working: Vec::new(),
        };

        assert_eq!(coord.stage_update(snap1), CoalesceAction::Schedule);
        // Rapid burst while refresh is already scheduled coalesces into one rebuild
        assert_eq!(coord.stage_update(snap2.clone()), CoalesceAction::Coalesced);

        let pending = coord.take_pending_for_apply();
        assert_eq!(pending.as_ref(), Some(&snap2));

        let plan = plan_tray_menu(&snap2, &en_labels());
        coord.mark_applied(snap2.clone(), plan.jump_targets);

        // Identical update after apply is a no-op
        assert_eq!(coord.stage_update(snap2), CoalesceAction::Unchanged);
        assert_eq!(coord.take_pending_for_apply(), None);

        // Valid menu ID resolves; unknown menu ID returns None
        assert_eq!(
            coord
                .resolve_jump_target("tray-jump:needs:1")
                .map(|t| t.terminal_id),
            Some("t-2".to_string())
        );
        assert!(coord.resolve_jump_target("tray-jump:needs:99").is_none());
    }

    #[test]
    fn a_status_that_returns_while_another_is_applied_is_shown_again() {
        let coord = TrayStatusCoordinator::new();
        let first = TrayStatusSnapshot {
            needs_you: vec![entry("t-1", Some("p-1"), "Agent 1")],
            working: Vec::new(),
        };
        let second = TrayStatusSnapshot::default();
        assert_eq!(coord.stage_update(first.clone()), CoalesceAction::Schedule);
        assert_eq!(coord.take_pending_for_apply(), Some(first.clone()));
        coord.mark_applied(first.clone(), HashMap::new());

        assert_eq!(coord.stage_update(second.clone()), CoalesceAction::Schedule);
        assert_eq!(coord.take_pending_for_apply(), Some(second.clone()));
        assert_eq!(coord.stage_update(first.clone()), CoalesceAction::Schedule);
        coord.mark_applied(second, HashMap::new());
        assert_eq!(coord.take_pending_for_apply(), Some(first));
    }
}
