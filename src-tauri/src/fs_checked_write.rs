use crate::commands::IpcResult;
use std::fs::OpenOptions;
use std::io::{Read, Seek, Write};
use std::path::Path;
use tauri_plugin_fs::FsExt;

/// Never create or open with truncation. A lock serializes cooperating editors;
/// a concurrent rename by another tool cannot redirect the write to its new file.
pub(crate) fn checked_write(
    path: &Path,
    expected: &str,
    content: &str,
) -> Result<(), &'static str> {
    if !path.is_absolute() || crate::preview_protocol::is_denied_sensitive_path(path) {
        return Err("FORBIDDEN");
    }
    if !path.is_file() {
        return Err("READ_ERROR");
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|_| "WRITE_ERROR")?;
    file.try_lock().map_err(|_| "WRITE_ERROR")?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(expected.len() as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "READ_ERROR")?;
    if bytes != expected.as_bytes() {
        return Err("FILE_CHANGED");
    }
    if content != expected {
        file.rewind()
            .and_then(|()| file.write_all(content.as_bytes()))
            .and_then(|()| file.set_len(content.len() as u64))
            .map_err(|_| "WRITE_ERROR")?;
    }
    Ok(())
}

// The plugin's runtime scope only contains dynamically granted paths. Also
// resolve the static fs:scope of the main window, never arbitrary plugin paths.
fn allowed(webview: &tauri::Webview, path: &Path) -> bool {
    if webview.label() != "main" {
        return false;
    }
    let Ok(config) =
        serde_json::from_str::<serde_json::Value>(include_str!("../capabilities/default.json"))
    else {
        return false;
    };
    let paths = config["permissions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["identifier"] == "fs:scope")
        .flat_map(|p| p["allow"].as_array().into_iter().flatten())
        .filter_map(|entry| entry["path"].as_str().map(std::path::PathBuf::from))
        .collect();
    webview.fs_scope().is_allowed(path)
        || tauri::scope::fs::Scope::new(
            webview,
            &tauri::utils::config::FsScope::AllowedPaths(paths),
        )
        .is_ok_and(|scope| scope.is_allowed(path))
}

#[tauri::command]
pub async fn fs_write_checked(
    webview: tauri::Webview,
    path: String,
    expected_content: String,
    content: String,
) -> IpcResult<()> {
    log::debug!("[editor] checked write requested");
    let result = tokio::task::spawn_blocking(move || {
        let canonical = Path::new(&path).canonicalize().map_err(|_| "READ_ERROR")?;
        if !Path::new(&path).is_absolute() || !allowed(&webview, &canonical) {
            return Err("FORBIDDEN");
        }
        checked_write(&canonical, &expected_content, &content)
    })
    .await
    .unwrap_or(Err("WRITE_ERROR"));
    match result {
        Ok(()) => IpcResult::success(()),
        Err(code) => {
            log::warn!("[editor] checked write rejected code={code}");
            IpcResult::error(code, code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_write_preserves_external_edits_and_deletions() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("file");
        std::fs::write(&path, "base\r\n")?;
        assert_eq!(checked_write(&path, "base\n", "mine"), Err("FILE_CHANGED"));
        assert_eq!(checked_write(&path, "base\r\n", "x"), Ok(()));
        assert_eq!(std::fs::read_to_string(&path)?, "x");
        std::fs::remove_file(&path)?;
        assert_eq!(checked_write(&path, "x", "mine"), Err("READ_ERROR"));
        assert!(!path.exists());
        Ok(())
    }
}
