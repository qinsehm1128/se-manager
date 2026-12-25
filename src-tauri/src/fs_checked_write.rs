use crate::commands::IpcResult;
use std::fs::{self, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;
use tauri_plugin_fs::FsExt;

use crate::write_lock;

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
    let _write_guard = write_lock::acquire();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|_| "WRITE_ERROR")?;
    // Some network volumes have no locks; only a lock someone holds blocks the save.
    if let Err(error) = file.try_lock() {
        return Err(match error {
            TryLockError::WouldBlock | TryLockError::Error(_) => "WRITE_ERROR",
        });
    }
    let mut bytes = Vec::new();
    (&mut file)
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
        let replacement = [&bytes[..start], content.as_bytes()].concat();
        let permissions = file.metadata().map_err(|_| "READ_ERROR")?.permissions();
        let temporary_path = path.with_file_name(format!(
            ".se-checked-write-{}.tmp",
            uuid::Uuid::new_v4()
        ));
        #[cfg(unix)]
        let multiple_links = {
            use std::os::unix::fs::MetadataExt;
            file.metadata().map(|metadata| metadata.nlink() > 1).unwrap_or(true)
        };
        #[cfg(not(unix))]
        let multiple_links = false;
        let temporary = (!multiple_links).then(|| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary_path)
        });
        if let Some(Ok(mut temporary)) = temporary {
            let result = (|| {
                temporary.write_all(&replacement)?;
                temporary.set_permissions(permissions)?;
                temporary.sync_all()?;
                if fs::canonicalize(path).map_err(|_| io::Error::from(ErrorKind::NotFound))? != path
                    || fs::read(path)? != bytes
                {
                    return Err(io::Error::from(ErrorKind::WouldBlock));
                }
                fs::rename(&temporary_path, path)
            })();
            if let Err(error) = result {
                let _ = fs::remove_file(&temporary_path);
                if error.kind() == ErrorKind::WouldBlock {
                    return Err("FILE_CHANGED");
                }
                // A directory that cannot support a temporary replacement falls
                // through to the recoverable in-place path below.
                if error.kind() != ErrorKind::PermissionDenied
                    && error.kind() != ErrorKind::ReadOnlyFilesystem
                {
                    return Err("WRITE_ERROR");
                }
            } else {
                return Ok(());
            }
        }

        // Multiple hard links cannot be replaced without changing link
        // semantics. Keep the old bytes so a partial write can be restored.
        let result = file
            .seek(SeekFrom::Start(0))
            .and_then(|_| file.write_all(&replacement))
            .and_then(|_| file.set_len(replacement.len() as u64));
        if let Err(error) = result {
            let restored = file
                .seek(SeekFrom::Start(0))
                .and_then(|_| file.write_all(&bytes))
                .and_then(|_| file.set_len(bytes.len() as u64));
            if restored.is_err() {
                log::error!("[editor] failed to restore checked write after {error}");
            }
            return Err("WRITE_ERROR");
        }
        if multiple_links {
            return Ok(());
        }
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
