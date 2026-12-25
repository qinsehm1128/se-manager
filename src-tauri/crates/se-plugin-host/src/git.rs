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
    let allowed = (value.starts_with("https://") || value.starts_with("ssh://")
        || (value.starts_with("git@") && value.contains(':')))
        && !value.starts_with('-')
        && !value.chars().any(char::is_whitespace)
        && !value.contains("ext::")
        && !value.contains("file://");
    if !allowed {
        return Err(error(PLUGIN_INVALID_REQUEST, "git URL must use https or ssh"));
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
            return Err(error(PLUGIN_INVALID_REQUEST, "git repository exceeds size limit"));
        }
    }
    Ok(total)
}

async fn cleanup(path: &Path) {
    let path = path.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || fs::remove_dir_all(path)).await;
}

pub(crate) async fn cleanup_repository(path: &Path) {
    cleanup(path).await;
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
                && candidate.extension().and_then(|x| x.to_str()).is_some_and(|x| {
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
    candidates.sort_by_key(|path| (!path.extension().is_some_and(|x| x == "seplugin"), path.clone()));
    candidates
        .into_iter()
        .next()
        .ok_or_else(|| error(PLUGIN_INVALID_REQUEST, "git repository contains no plugin artifact"))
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
    fn visit(path: &Path, hash: &mut u64) -> std::io::Result<()> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == ".git" || name == "node_modules" {
                continue;
            }
            let metadata = entry.metadata()?;
            *hash = hash
                .wrapping_mul(31)
                .wrapping_add(name.to_string_lossy().bytes().fold(0u64, |sum, byte| {
                    sum.wrapping_mul(31).wrapping_add(u64::from(byte))
                }))
                .wrapping_add(metadata.len());
            *hash = hash.wrapping_add(
                metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |duration| duration.as_nanos() as u64),
            );
            if metadata.is_dir() {
                visit(&entry.path(), hash)?;
            }
        }
        Ok(())
    }
    let mut hash = 0u64;
    visit(path, &mut hash).map_err(|e| error(PLUGIN_IO, e.to_string()))?;
    Ok(hash)
}

pub(crate) async fn clone(
    root: &Path,
    url: &str,
    reference: Option<&str>,
) -> Result<(PathBuf, String), PluginError> {
    let url = validate_url(url)?;
    validate_ref(reference)?;
    let parent = root.join("git-sources");
    fs::create_dir_all(&parent).map_err(|e| error(PLUGIN_IO, e.to_string()))?;
    let destination = parent.join(format!("{}-{}", Uuid::new_v4(), "repo"));
    let mut command = Command::new("git");
    command
        .arg("clone")
        .arg("--depth")
        .arg("1")
        .arg("--no-tags")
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
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    log::info!("operation=plugin_git_clone_start url={} ref={}", redact_source_url(&url), reference.unwrap_or("default"));
    command.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|e| error(PLUGIN_IO, format!("git clone failed: {e}")))?;
    let status = match timeout(CLONE_TIMEOUT, child.wait()).await {
        Ok(status) => status.map_err(|e| error(PLUGIN_IO, format!("git clone failed: {e}")))?,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            cleanup(&destination).await;
            return Err(error(PLUGIN_TIMEOUT, "git clone timed out"));
        }
    };
    if !status.success() {
        cleanup(&destination).await;
        return Err(error(PLUGIN_IO, "git clone failed"));
    }
    let checked = tokio::task::spawn_blocking({
        let destination = destination.clone();
        move || {
            if directory_size(&destination)? > MAX_CLONED_BYTES {
                return Err(error(PLUGIN_INVALID_REQUEST, "git repository exceeds size limit"));
            }
            find_plugin_source(&destination)
        }
    })
    .await
    .map_err(|e| error(PLUGIN_IO, e.to_string()))??;
    if !checked.exists() {
        cleanup(&destination).await;
        return Err(error(PLUGIN_INVALID_REQUEST, "git repository exceeds size limit"));
    }
    let commit = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&destination)
        .output()
        .await
        .map_err(|e| error(PLUGIN_IO, format!("cannot read git commit: {e}")))?;
    if !commit.status.success() {
        cleanup(&destination).await;
        return Err(error(PLUGIN_IO, "cannot read git commit"));
    }
    let commit = String::from_utf8_lossy(&commit.stdout).trim().to_owned();
    log::info!("operation=plugin_git_clone_finish result=ok");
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
        for value in ["/tmp/repo", "file:///tmp/repo", "ext::sh -c x", "--upload-pack=x", "http://example.invalid/a"] {
            assert!(validate_url(value).is_err());
        }
        assert_eq!(redact_source_url("https://user:secret@example.invalid/a"), "https://***@example.invalid/a");
        assert_eq!(sanitize_source_url("https://user:secret@example.invalid/a"), "https://example.invalid/a");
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
        assert_eq!(plugin_source(root.path()).unwrap(), root.path().join("plugin.seplugin"));
    }
}
