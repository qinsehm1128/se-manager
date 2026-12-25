use crate::commands::IpcResult;
use std::fs::{OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;
use tauri_plugin_fs::FsExt;

const BOM: &[u8] = b"\xef\xbb\xbf";

/// Never create or open with truncation. A lock serializes cooperating editors;
/// a concurrent rename by another tool cannot redirect the write to its new file.
pub(crate) fn checked_write(
    path: &Path,
    expected: &str,
    content: &str,
) -> Result<(), &'static str> {
    if !path.is_absolute() {
        return Err("FORBIDDEN");
    }
    if !path.is_file() {
        return Err(if path.exists() {
            "READ_ERROR"
        } else {
            "FILE_MISSING"
        });
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|_| "WRITE_ERROR")?;
    // Some network volumes have no locks; only a lock someone holds blocks the save.
    if matches!(file.try_lock(), Err(TryLockError::WouldBlock)) {
        return Err("WRITE_ERROR");
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take((expected.len() + BOM.len() + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "READ_ERROR")?;
    // The desktop decoder drops a byte order mark: compare without it, and keep it.
    let start = if bytes.starts_with(BOM) && !expected.starts_with('\u{feff}') {
        BOM.len()
    } else {
        0
    };
    if &bytes[start..] != expected.as_bytes() {
        return Err("FILE_CHANGED");
    }
    if content != expected {
        file.seek(SeekFrom::Start(start as u64))
            .and_then(|_| file.write_all(content.as_bytes()))
            .and_then(|()| file.set_len((start + content.len()) as u64))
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
            // Same as plugins.fs in tauri.conf.json, or dotfiles could be opened but not saved.
            &tauri::utils::config::FsScope::Scope {
                allow: paths,
                deny: Vec::new(),
                require_literal_leading_dot: Some(false),
            },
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
        let canonical = Path::new(&path)
            .canonicalize()
            .map_err(|error| match error.kind() {
                ErrorKind::NotFound => "FILE_MISSING",
                _ => "READ_ERROR",
            })?;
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
        assert_eq!(checked_write(&path, "x", "mine"), Err("FILE_MISSING"));
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn checked_write_keeps_a_byte_order_mark() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join(".npmrc");
        std::fs::write(&path, "\u{feff}base")?;
        assert_eq!(checked_write(&path, "other", "x"), Err("FILE_CHANGED"));
        assert_eq!(checked_write(&path, "base", "x"), Ok(()));
        assert_eq!(std::fs::read_to_string(&path)?, "\u{feff}x");
        // The browser keeps the mark in its text.
        assert_eq!(checked_write(&path, "\u{feff}x", "\u{feff}yz"), Ok(()));
        assert_eq!(std::fs::read_to_string(&path)?, "\u{feff}yz");
        Ok(())
    }
}
