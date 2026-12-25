use crate::commands::IpcResult;
use crate::search_replace::Temporary;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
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
    let _guard = crate::write_lock::acquire();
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
    if content == expected {
        return Ok(());
    }
    let replacement = [&bytes[..start], content.as_bytes()].concat();
    let temporary = replacement_file(path, &file, &replacement);
    // It may have been saved or replaced by another program in the meantime.
    if !is_at(&file, path) || std::fs::read(path).ok().as_ref() != Some(&bytes) {
        return Err("FILE_CHANGED");
    }
    if temporary.is_some_and(|temporary| temporary.replace(path).is_ok()) {
        return Ok(());
    }
    overwrite(&mut file, &replacement).map_err(|error| {
        log::warn!("[editor] checked write failed error={error}");
        if let Err(error) = overwrite(&mut file, &bytes) {
            log::error!("[editor] restoring the previous content failed error={error}");
        }
        "WRITE_ERROR"
    })
}

/// The new content beside the file, to take its place in one step. None where that
/// is impossible or would cut a hard link or change the owner.
fn replacement_file(path: &Path, file: &File, bytes: &[u8]) -> Option<Temporary> {
    let metadata = file.metadata().ok()?;
    let temporary = Temporary::write(path, bytes, metadata.permissions()).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let copy = temporary.metadata().ok()?;
        if metadata.nlink() > 1 || (copy.uid(), copy.gid()) != (metadata.uid(), metadata.gid()) {
            return None;
        }
    }
    Some(temporary)
}

/// Whether `path` still names the opened file.
#[cfg(unix)]
fn is_at(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |metadata: &std::fs::Metadata| (metadata.dev(), metadata.ino());
    matches!((file.metadata(), std::fs::metadata(path)), (Ok(a), Ok(b)) if id(&a) == id(&b))
}

/// Windows names no file by a stable number; the content is compared instead.
#[cfg(not(unix))]
fn is_at(_file: &File, path: &Path) -> bool {
    path.exists()
}

fn overwrite(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()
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

    #[cfg(unix)]
    #[test]
    fn checked_write_replaces_the_file_but_keeps_modes_and_hard_links() -> io::Result<()> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("run.sh");
        std::fs::write(&path, "base")?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750))?;
        let before = std::fs::metadata(&path)?;
        assert_eq!(checked_write(&path, "base", "new"), Ok(()));
        let after = std::fs::metadata(&path)?;
        // A new inode means that a failed write could not have damaged the old one.
        assert_ne!(after.ino(), before.ino());
        assert_eq!(after.mode() & 0o777, 0o750);

        let link = dir.path().join("link");
        std::fs::hard_link(&path, &link)?;
        assert_eq!(checked_write(&path, "new", "both"), Ok(()));
        assert_eq!(std::fs::read_to_string(&link)?, "both");
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn checked_write_works_where_no_file_can_be_created() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("file");
        std::fs::write(&path, "a longer text")?;
        let mode = |mode| std::fs::set_permissions(dir.path(), PermissionsExt::from_mode(mode));
        mode(0o555)?;
        let result = checked_write(&path, "a longer text", "short");
        mode(0o755)?;
        assert_eq!(result, Ok(()));
        assert_eq!(std::fs::read_to_string(&path)?, "short");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_was_moved_away_is_not_taken_for_the_one_at_the_path() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("file");
        std::fs::write(&path, "same")?;
        let file = File::open(&path)?;
        assert!(is_at(&file, &path));
        std::fs::rename(&path, dir.path().join("old"))?;
        std::fs::write(&path, "same")?;
        assert!(!is_at(&file, &path));
        Ok(())
    }
}
