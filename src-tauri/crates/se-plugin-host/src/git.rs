use se_plugin_protocol::{PluginError, PLUGIN_INVALID_REQUEST, PLUGIN_IO, PLUGIN_TIMEOUT};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;
use tokio::time::timeout;
use uuid::Uuid;

const MAX_CLONED_BYTES: u64 = 256 * 1024 * 1024;
const CLONE_TIMEOUT: Duration = Duration::from_secs(120);

fn error(code: &str, message: impl Into<String>) -> PluginError {
    PluginError::new(code, message)
}

pub(crate) fn validate_url(url: &str) -> Result<String, PluginError> {
    let value = url.trim();
    let allowed = (value.starts_with("https://")
        || value.starts_with("ssh://")
        || (value.starts_with("git@") && value.contains(':')))
        && !value.starts_with('-')
        && !value.chars().any(char::is_whitespace)
        && !value.contains("ext::")
        && !value.contains("file://");
    if !allowed {
        return Err(error(
            PLUGIN_INVALID_REQUEST,
            "git URL must use https or ssh",
        ));
    }
    Ok(value.to_owned())
}

pub(crate) fn validate_ref(reference: Option<&str>) -> Result<(), PluginError> {
    if let Some(value) = reference {
        if value.is_empty()
            || value.starts_with('-')
            || value.chars().any(char::is_control)
            || value.chars().any(char::is_whitespace)
        {
            return Err(error(PLUGIN_INVALID_REQUEST, "invalid git branch or tag"));
        }
    }
    Ok(())
}

pub(crate) fn redact_source_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find('/').unwrap_or(rest.len());
    match rest[..end].rfind('@') {
        Some(at) => format!("{scheme}://***@{}", &rest[at + 1..]),
        None => url.to_owned(),
    }
}

pub(crate) fn sanitize_source_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let authority = authority
        .rsplit_once('@')
        .map_or_else(|| authority.to_owned(), |(_, host)| host.to_owned());
    format!("{scheme}://{}{}", authority, &rest[authority_end..])
}

fn directory_size(path: &Path) -> Result<u64, PluginError> {
    let mut total: u64 = 0;
    for entry in std::fs::read_dir(path).map_err(|e| error(PLUGIN_IO, e.to_string()))? {
        let entry = entry.map_err(|e| error(PLUGIN_IO, e.to_string()))?;
        let name = entry.file_name();
        if name == ".git" || name == "node_modules" {
            continue;
        }
        let metadata = entry
            .metadata()
            .map_err(|e| error(PLUGIN_IO, e.to_string()))?;
        if metadata.is_dir() {
            total = total.saturating_add(directory_size(&entry.path())?);
        } else if metadata.is_file() {
            total = total.saturating_add(metadata.len());
        }
        if total > MAX_CLONED_BYTES {
            return Err(error(
                PLUGIN_INVALID_REQUEST,
                "git repository exceeds size limit",
            ));
        }
    }
    Ok(total)
}

async fn cleanup(path: &Path) -> Result<(), PluginError> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(io_error) => Err(error(PLUGIN_IO, io_error.to_string())),
    })
    .await
    .map_err(|join_error| {
        error(
            PLUGIN_IO,
            format!("git source cleanup failed: {join_error}"),
        )
    })?
}

pub(crate) async fn cleanup_repository(path: &Path) -> Result<(), PluginError> {
    cleanup(&repository_root(path)).await
}

pub(crate) struct CleanupGuard(Option<PathBuf>);

impl CleanupGuard {
    pub(crate) fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let Some(path) = self.0.take() else {
            return;
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Err(error) = cleanup(&path).await {
                    log::warn!(target: "se_manager::plugin", "operation=plugin_git_source_cleanup_failed error={error}");
                }
            });
        } else {
            match fs::remove_dir_all(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => log::warn!(
                    target: "se_manager::plugin",
                    "operation=plugin_git_source_cleanup_failed error={error}"
                ),
            }
        }
    }
}

pub(crate) fn cleanup_guard(path: &Path) -> CleanupGuard {
    CleanupGuard(Some(repository_root(path)))
}

pub(crate) async fn cleanup_stale_sources(root: &Path) -> Result<(), PluginError> {
    cleanup(&root.join("git-sources")).await
}

fn find_plugin_source(root: &Path) -> Result<PathBuf, PluginError> {
    let mut candidates = Vec::new();
    fn scan(path: &Path, depth: usize, candidates: &mut Vec<PathBuf>) -> std::io::Result<()> {
        if depth > 3 {
            return Ok(());
        }
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == ".git" || name == "node_modules" {
                continue;
            }
            let candidate = entry.path();
            let metadata = entry.metadata()?;
            if metadata.is_dir() {
                scan(&candidate, depth + 1, candidates)?;
            } else if metadata.is_file()
                && candidate
                    .extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| {
                        x.eq_ignore_ascii_case("seplugin")
                            || x.eq_ignore_ascii_case("dylib")
                            || x.eq_ignore_ascii_case("so")
                            || x.eq_ignore_ascii_case("dll")
                    })
            {
                candidates.push(candidate);
            }
        }
        Ok(())
    }
    scan(root, 0, &mut candidates).map_err(|e| error(PLUGIN_IO, e.to_string()))?;
    let packages: Vec<_> = candidates
        .iter()
        .filter(|path| {
            path.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("seplugin"))
        })
        .cloned()
        .collect();
    let candidates = if packages.is_empty() {
        candidates
            .into_iter()
            .filter(|path| {
                path.extension().and_then(|extension| extension.to_str())
                    == Some(crate::loader::extension())
            })
            .collect::<Vec<_>>()
    } else {
        packages
    };
    match candidates.as_slice() {
        [] => Err(error(
            PLUGIN_INVALID_REQUEST,
            format!(
                "git repository contains no .seplugin or {} plugin artifact",
                crate::loader::extension()
            ),
        )),
        [candidate] => Ok(candidate.clone()),
        _ => Err(error(
            PLUGIN_INVALID_REQUEST,
            format!(
                "git repository contains multiple {} plugin artifacts: {}",
                if candidates.iter().all(|path| path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("seplugin")))
                {
                    ".seplugin".to_owned()
                } else {
                    crate::loader::extension().to_owned()
                },
                candidates
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

pub(crate) fn plugin_source(root: &Path) -> Result<PathBuf, PluginError> {
    find_plugin_source(root)
}

pub(crate) fn repository_root(source: &Path) -> PathBuf {
    source
        .ancestors()
        .find(|path| path.join(".git").exists())
        .map_or_else(|| source.to_path_buf(), Path::to_path_buf)
}

pub(crate) fn directory_fingerprint(path: &Path) -> Result<u64, PluginError> {
    let artifact = if path.is_dir() {
        find_plugin_source(path)?
    } else {
        path.to_path_buf()
    };
    let metadata = fs::metadata(&artifact).map_err(|e| error(PLUGIN_IO, e.to_string()))?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_nanos() as u64);
    Ok(metadata.len().wrapping_mul(31).wrapping_add(modified))
}

pub(crate) async fn clone(
    root: &Path,
    url: &str,
    reference: Option<&str>,
) -> Result<(PathBuf, String), PluginError> {
    let url = validate_url(url)?;
    validate_ref(reference)?;
    clone_validated(root, &url, reference, "https:ssh", CLONE_TIMEOUT).await
}

async fn clone_validated(
    root: &Path,
    url: &str,
    reference: Option<&str>,
    allowed_protocols: &str,
    clone_timeout: Duration,
) -> Result<(PathBuf, String), PluginError> {
    let parent = root.join("git-sources");
    tokio::task::spawn_blocking({
        let parent = parent.clone();
        move || fs::create_dir_all(parent).map_err(|e| error(PLUGIN_IO, e.to_string()))
    })
    .await
    .map_err(|e| error(PLUGIN_IO, e.to_string()))??;
    let destination = parent.join(format!("{}-{}", Uuid::new_v4(), "repo"));
    let mut cleanup_guard = cleanup_guard(&destination);
    let mut command = Command::new("git");
    command
        .arg("-c")
        .arg(if cfg!(target_os = "windows") {
            "core.hooksPath=NUL"
        } else {
            "core.hooksPath=/dev/null"
        })
        .arg("clone")
        .arg("--depth")
        .arg("1")
        .arg("--no-tags")
        .arg("--no-recurse-submodules")
        .arg("--quiet");
    if let Some(reference) = reference {
        command.arg("--branch").arg(reference);
    }
    command
        .arg("--")
        .arg(&url)
        .arg(&destination)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ALLOW_PROTOCOL", allowed_protocols)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    log::info!(
        "operation=plugin_git_clone_start url={} ref={}",
        redact_source_url(&url),
        reference.unwrap_or("default")
    );
    let mut child = command
        .spawn()
        .map_err(|e| error(PLUGIN_IO, format!("git clone failed: {e}")))?;
    let status = match timeout(clone_timeout, child.wait()).await {
        Ok(status) => status.map_err(|e| error(PLUGIN_IO, format!("git clone failed: {e}")))?,
        Err(_) => {
            if let Err(error) = child.kill().await {
                log::warn!(target: "se_manager::plugin", "operation=plugin_git_clone_kill_failed error={error}");
            }
            if let Err(error) = child.wait().await {
                log::warn!(target: "se_manager::plugin", "operation=plugin_git_clone_wait_failed error={error}");
            }
            cleanup(&destination).await?;
            return Err(error(PLUGIN_TIMEOUT, "git clone timed out"));
        }
    };
    if !status.success() {
        cleanup(&destination).await?;
        return Err(error(
            PLUGIN_IO,
            "git clone failed; check the repository URL and configured Git credentials",
        ));
    }
    let checked = tokio::task::spawn_blocking({
        let destination = destination.clone();
        move || {
            if directory_size(&destination)? > MAX_CLONED_BYTES {
                return Err(error(
                    PLUGIN_INVALID_REQUEST,
                    "git repository exceeds size limit",
                ));
            }
            find_plugin_source(&destination)
        }
    })
    .await
    .map_err(|e| error(PLUGIN_IO, e.to_string()))?;
    let checked = match checked {
        Ok(path) => path,
        Err(error) => {
            cleanup(&destination).await?;
            return Err(error);
        }
    };
    if !checked.exists() {
        cleanup(&destination).await?;
        return Err(error(
            PLUGIN_INVALID_REQUEST,
            "git repository exceeds size limit",
        ));
    }
    let commit = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&destination)
        .output()
        .await
        .map_err(|e| error(PLUGIN_IO, format!("cannot read git commit: {e}")))?;
    if !commit.status.success() {
        cleanup(&destination).await?;
        return Err(error(PLUGIN_IO, "cannot read git commit"));
    }
    let commit = String::from_utf8_lossy(&commit.stdout).trim().to_owned();
    log::info!("operation=plugin_git_clone_finish result=ok");
    cleanup_guard.disarm();
    Ok((checked, commit))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_only_https_and_ssh_and_redacts_credentials() {
        assert!(validate_url("https://example.invalid/a.git").is_ok());
        assert!(validate_url("ssh://git@example.invalid/a.git").is_ok());
        assert!(validate_url("git@example.invalid:a.git").is_ok());
        for value in [
            "/tmp/repo",
            "file:///tmp/repo",
            "ext::sh -c x",
            "--upload-pack=x",
            "http://example.invalid/a",
        ] {
            assert!(validate_url(value).is_err());
        }
        assert_eq!(
            redact_source_url("https://user:secret@example.invalid/a"),
            "https://***@example.invalid/a"
        );
        assert_eq!(
            sanitize_source_url("https://user:secret@example.invalid/a"),
            "https://example.invalid/a"
        );
    }

    #[test]
    fn rejects_git_ref_option_injection_and_finds_only_supported_artifacts() {
        assert!(validate_ref(Some("release/v1")).is_ok());
        assert!(validate_ref(Some("--upload-pack=touch")).is_err());
        assert!(validate_ref(Some("release candidate")).is_err());
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("node_modules")).unwrap();
        fs::create_dir(root.path().join(".git")).unwrap();
        fs::write(root.path().join("node_modules/plugin.dylib"), b"ignored").unwrap();
        fs::write(root.path().join(".git/plugin.dylib"), b"ignored").unwrap();
        fs::write(root.path().join("plugin.seplugin"), b"candidate").unwrap();
        assert_eq!(
            plugin_source(root.path()).unwrap(),
            root.path().join("plugin.seplugin")
        );
    }

    #[test]
    fn chooses_only_current_platform_and_rejects_ambiguous_artifacts() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("plugin.so"), b"wrong platform").unwrap();
        fs::write(root.path().join("plugin.dll"), b"wrong platform").unwrap();
        let current = root
            .path()
            .join(format!("first.{}", crate::loader::extension()));
        fs::write(&current, b"current platform").unwrap();
        assert_eq!(plugin_source(root.path()).unwrap(), current);
        fs::write(
            root.path()
                .join(format!("second.{}", crate::loader::extension())),
            b"ambiguous",
        )
        .unwrap();
        let error = plugin_source(root.path()).unwrap_err();
        assert!(error.message.contains("multiple"));
        assert!(error.message.contains(crate::loader::extension()));
    }

    #[tokio::test]
    async fn clones_after_validation_records_commit_and_cleans_source() {
        let repository = tempfile::tempdir().unwrap();
        std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(repository.path())
            .status()
            .unwrap();
        fs::write(repository.path().join("plugin.seplugin"), b"fixture").unwrap();
        std::process::Command::new("git")
            .args(["add", "plugin.seplugin"])
            .current_dir(repository.path())
            .status()
            .unwrap();
        std::process::Command::new("git")
            .args([
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=Plugin Test",
                "commit",
                "--quiet",
                "-m",
                "fixture",
            ])
            .current_dir(repository.path())
            .status()
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let url = format!("file://{}", repository.path().display());
        let (source, commit) =
            clone_validated(root.path(), &url, None, "file", Duration::from_secs(10))
                .await
                .unwrap();
        assert_eq!(commit.len(), 40);
        assert!(source.ends_with("plugin.seplugin"));
        let clone_root = repository_root(&source);
        cleanup_repository(&source).await.unwrap();
        assert!(!clone_root.exists());
        fs::write(repository.path().join("updated.txt"), b"second commit").unwrap();
        std::process::Command::new("git")
            .args(["add", "updated.txt"])
            .current_dir(repository.path())
            .status()
            .unwrap();
        std::process::Command::new("git")
            .args([
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=Plugin Test",
                "commit",
                "--quiet",
                "-m",
                "updated fixture",
            ])
            .current_dir(repository.path())
            .status()
            .unwrap();
        let (_, updated_commit) =
            clone_validated(root.path(), &url, None, "file", Duration::from_secs(10))
                .await
                .unwrap();
        assert_ne!(commit, updated_commit);
        cleanup(&root.path().join("git-sources")).await.unwrap();
    }

    #[tokio::test]
    async fn failed_clone_leaves_no_git_source_directory() {
        let root = tempfile::tempdir().unwrap();
        let result = clone_validated(
            root.path(),
            "file:///does/not/exist",
            None,
            "file",
            Duration::from_secs(10),
        )
        .await;
        assert!(result.is_err());
        assert!(root
            .path()
            .join("git-sources")
            .read_dir()
            .unwrap()
            .next()
            .is_none());
    }

    #[tokio::test]
    async fn clone_timeout_cleans_partial_source() {
        let repository = tempfile::tempdir().unwrap();
        std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(repository.path())
            .status()
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let url = format!("file://{}", repository.path().display());
        let result = clone_validated(root.path(), &url, None, "file", Duration::ZERO).await;
        assert_eq!(result.unwrap_err().code, PLUGIN_TIMEOUT);
        assert!(root
            .path()
            .join("git-sources")
            .read_dir()
            .unwrap()
            .next()
            .is_none());
    }

    #[test]
    fn directory_fingerprint_tracks_only_selected_artifact() {
        let root = tempfile::tempdir().unwrap();
        let artifact = root
            .path()
            .join(format!("plugin.{}", crate::loader::extension()));
        fs::write(&artifact, b"one").unwrap();
        let first = directory_fingerprint(root.path()).unwrap();
        fs::create_dir(root.path().join("target")).unwrap();
        fs::write(
            root.path().join("target/build.log"),
            b"ignored recursive output",
        )
        .unwrap();
        assert_eq!(first, directory_fingerprint(root.path()).unwrap());
        fs::write(&artifact, b"two").unwrap();
        assert_ne!(first, directory_fingerprint(root.path()).unwrap());
    }
}
