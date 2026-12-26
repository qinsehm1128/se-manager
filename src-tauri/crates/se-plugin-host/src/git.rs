use se_plugin_protocol::{PluginError, PLUGIN_INVALID_REQUEST, PLUGIN_IO, PLUGIN_TIMEOUT};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::{Child, Command};
use uuid::Uuid;

/// Everything a clone may take on disk, its `.git` directory included.
const MAX_CLONED_BYTES: u64 = 512 * 1024 * 1024;
const CLONE_TIMEOUT: Duration = Duration::from_secs(120);

fn error(code: &str, message: impl Into<String>) -> PluginError {
    PluginError::new(code, message)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, PluginError> + Send + 'static,
) -> Result<T, PluginError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| error(PLUGIN_IO, e.to_string()))?
}

/// Accepts https, ssh and `git@host:path` addresses that hold no secret: the
/// address is logged, stored and visible in the arguments of the git process.
pub(crate) fn validate_url(url: &str) -> Result<String, PluginError> {
    let value = url.trim();
    let authority = |rest: &str| rest.split('/').next().unwrap_or_default().to_owned();
    let plain = !value
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#'));
    let allowed = if let Some(rest) = value.strip_prefix("https://") {
        let authority = authority(rest);
        !authority.is_empty() && !authority.contains('@')
    } else if let Some(rest) = value.strip_prefix("ssh://") {
        let authority = authority(rest);
        let (user, host) = authority.rsplit_once('@').unwrap_or(("", &authority));
        !user.contains(':') && !user.starts_with('-') && !host.is_empty() && !host.starts_with('-')
    } else {
        value
            .strip_prefix("git@")
            .and_then(|rest| rest.split_once(':'))
            .is_some_and(|(host, path)| {
                !host.is_empty() && !host.starts_with('-') && !path.is_empty()
            })
    };
    if !plain || !allowed {
        return Err(error(
            PLUGIN_INVALID_REQUEST,
            "git URL must use https or ssh and hold no password, token or query",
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

/// Bytes below `path`, counted until the limit is passed. Git removes temporary
/// files while this runs, so an entry that vanishes counts as nothing.
fn directory_size(path: &Path) -> u64 {
    let mut total: u64 = 0;
    for entry in fs::read_dir(path).into_iter().flatten().flatten() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        total = total.saturating_add(if metadata.is_dir() {
            directory_size(&entry.path())
        } else {
            metadata.len()
        });
        if total > MAX_CLONED_BYTES {
            break;
        }
    }
    total
}

fn remove(path: &Path) -> Result<(), PluginError> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(error(PLUGIN_IO, e.to_string())),
        _ => Ok(()),
    }
}

fn remove_or_warn(path: &Path) {
    if let Err(error) = remove(path) {
        log::warn!(target: "se_manager::plugin", "operation=plugin_git_source_cleanup_failed error={error}");
    }
}

/// The directory created for one clone, removed when dropped. It is only ever
/// this exact directory: looking upwards for a `.git` could find, and delete,
/// a repository that the plugin directory happens to be in.
#[derive(Debug)]
pub(crate) struct CloneDir {
    path: PathBuf,
    armed: bool,
}

impl CloneDir {
    fn create(root: &Path) -> Result<Self, PluginError> {
        let parent = root.join("git-sources");
        fs::create_dir_all(&parent).map_err(|e| error(PLUGIN_IO, e.to_string()))?;
        let path = parent.join(format!("{}-repo", Uuid::new_v4()));
        fs::create_dir(&path).map_err(|e| error(PLUGIN_IO, e.to_string()))?;
        Ok(Self { path, armed: true })
    }

    pub(crate) async fn remove(mut self) {
        let path = self.path.clone();
        // Leftovers of a failure are removed at the next start.
        if let Err(error) = blocking(move || remove(&path)).await {
            log::warn!(target: "se_manager::plugin", "operation=plugin_git_source_cleanup_failed error={error}");
        }
        self.armed = false;
    }
}

impl Drop for CloneDir {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let path = std::mem::take(&mut self.path);
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => drop(handle.spawn_blocking(move || remove_or_warn(&path))),
            Err(_) => remove_or_warn(&path),
        }
    }
}

/// Clones that an earlier run left behind.
pub(crate) async fn cleanup_stale_sources(root: &Path) {
    let sources = root.join("git-sources");
    if let Err(error) = blocking(move || remove(&sources)).await {
        log::warn!(target: "se_manager::plugin", "operation=plugin_git_source_cleanup_failed error={error}");
    }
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

#[derive(Debug)]
pub(crate) struct Checkout {
    pub(crate) dir: CloneDir,
    pub(crate) artifact: PathBuf,
    pub(crate) commit: String,
}

pub(crate) async fn clone(
    root: &Path,
    url: &str,
    reference: Option<&str>,
) -> Result<Checkout, PluginError> {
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
) -> Result<Checkout, PluginError> {
    let root = root.to_path_buf();
    let dir = blocking(move || CloneDir::create(&root)).await?;
    match fill(&dir.path, url, reference, allowed_protocols, clone_timeout).await {
        Ok((artifact, commit)) => Ok(Checkout {
            dir,
            artifact,
            commit,
        }),
        Err(error) => {
            log::warn!(target: "se_manager::plugin", "operation=plugin_git_clone_finish result={}", error.code);
            dir.remove().await;
            Err(error)
        }
    }
}

fn git() -> Command {
    let mut command = Command::new("git");
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // Set when the app was started from a git hook; they point at another repository.
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        command.env_remove(name);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

async fn stop(child: &mut Child) {
    if let Err(error) = child.kill().await {
        log::warn!(target: "se_manager::plugin", "operation=plugin_git_clone_kill_failed error={error}");
    }
}

async fn check_size(dir: &Path) -> Result<(), PluginError> {
    let dir = dir.to_path_buf();
    blocking(move || {
        if directory_size(&dir) > MAX_CLONED_BYTES {
            return Err(error(
                PLUGIN_INVALID_REQUEST,
                "git repository exceeds size limit",
            ));
        }
        Ok(())
    })
    .await
}

async fn fill(
    dir: &Path,
    url: &str,
    reference: Option<&str>,
    allowed_protocols: &str,
    clone_timeout: Duration,
) -> Result<(PathBuf, String), PluginError> {
    let mut command = git();
    command
        .arg("-c")
        .arg(if cfg!(windows) {
            "core.hooksPath=NUL"
        } else {
            "core.hooksPath=/dev/null"
        })
        .args(["clone", "--depth", "1", "--no-tags"])
        .args(["--no-recurse-submodules", "--quiet"]);
    if let Some(reference) = reference {
        command.arg("--branch").arg(reference);
    }
    command
        .arg("--")
        .arg(url)
        .arg(dir)
        .env("GIT_ALLOW_PROTOCOL", allowed_protocols)
        .stdout(Stdio::null());
    log::info!(
        target: "se_manager::plugin",
        "operation=plugin_git_clone_start url={url} ref={}",
        reference.unwrap_or("default")
    );
    let failed = |e: std::io::Error| error(PLUGIN_IO, format!("git clone failed: {e}"));
    let mut child = command.spawn().map_err(failed)?;
    let deadline = tokio::time::Instant::now() + clone_timeout;
    let mut check = tokio::time::interval(Duration::from_secs(1));
    let status = loop {
        tokio::select! {
            biased;
            () = tokio::time::sleep_until(deadline) => {
                stop(&mut child).await;
                return Err(error(PLUGIN_TIMEOUT, "git clone timed out"));
            }
            status = child.wait() => break status.map_err(failed)?,
            _ = check.tick() => {
                if let Err(error) = check_size(dir).await {
                    stop(&mut child).await;
                    return Err(error);
                }
            }
        }
    };
    if !status.success() {
        return Err(error(
            PLUGIN_IO,
            "git clone failed; check the repository URL and configured Git credentials",
        ));
    }
    check_size(dir).await?;
    let source = dir.to_path_buf();
    let artifact = blocking(move || find_plugin_source(&source)).await?;
    let commit = git()
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output()
        .await
        .map_err(|e| error(PLUGIN_IO, format!("cannot read git commit: {e}")))?;
    if !commit.status.success() {
        return Err(error(PLUGIN_IO, "cannot read git commit"));
    }
    let commit = String::from_utf8_lossy(&commit.stdout).trim().to_owned();
    log::info!(target: "se_manager::plugin", "operation=plugin_git_clone_finish result=ok");
    Ok((artifact, commit))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(repository: &Path, name: &str) {
        fs::write(repository.join(name), name).unwrap();
        let author = [
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=Test",
        ];
        for args in [
            vec!["init", "--quiet"],
            vec!["add", name],
            [&author[..], &["commit", "--quiet", "-m", name]].concat(),
        ] {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(repository)
                .status();
            assert!(status.unwrap().success());
        }
    }

    #[test]
    fn accepts_only_https_and_ssh_without_secrets() {
        for value in [
            "https://example.invalid/a.git",
            "ssh://git@example.invalid/a.git",
            "ssh://example.invalid:2222/a.git",
            "git@example.invalid:a.git",
        ] {
            assert_eq!(validate_url(value).unwrap(), value);
        }
        for value in [
            "/tmp/repo",
            "file:///tmp/repo",
            "ext::sh -c x",
            "--upload-pack=x",
            "http://example.invalid/a",
            "https://",
            "https://token@example.invalid/a",
            "https://user:secret@example.invalid/a",
            "https://example.invalid/a?access_token=secret",
            "https://example.invalid/a#secret",
            "ssh://git:secret@example.invalid/a",
            "ssh://-oProxyCommand=x/a",
            "git@-oProxyCommand=x:a",
        ] {
            let error = validate_url(value).unwrap_err();
            assert!(!error.message.contains("secret"), "{value}");
        }
    }

    #[test]
    fn the_size_limit_counts_every_directory() {
        let root = tempfile::tempdir().unwrap();
        for name in [".git", "node_modules", "src"] {
            fs::create_dir(root.path().join(name)).unwrap();
            fs::write(root.path().join(name).join("file"), [0; 10]).unwrap();
        }
        assert_eq!(directory_size(root.path()), 30);
    }

    #[tokio::test]
    async fn cleanup_never_touches_a_repository_around_the_plugins() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join(".git")).unwrap();
        fs::write(home.path().join("keep.txt"), b"mine").unwrap();
        let root = home.path().join("plugins");
        let missing = "file:///does/not/exist";
        let failed = clone_validated(&root, missing, None, "file", Duration::from_secs(10)).await;
        assert!(failed.is_err());
        // A cancelled clone has nothing but the guard to clean up after it.
        let cancelled = CloneDir::create(&root).unwrap();
        let path = cancelled.path.clone();
        drop(cancelled);
        tokio::time::timeout(Duration::from_secs(5), async {
            while path.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(root.join("git-sources").is_dir());
        assert!(home.path().join(".git").is_dir());
        assert_eq!(fs::read(home.path().join("keep.txt")).unwrap(), b"mine");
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
        for other in ["so", "dll", "dylib"] {
            if other != crate::loader::extension() {
                fs::write(root.path().join(format!("plugin.{other}")), b"wrong").unwrap();
            }
        }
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
    async fn clones_record_the_commit_and_remove_their_directory() {
        let repository = tempfile::tempdir().unwrap();
        commit(repository.path(), "plugin.seplugin");
        let root = tempfile::tempdir().unwrap();
        let url = format!("file://{}", repository.path().display());
        let clone = || clone_validated(root.path(), &url, None, "file", Duration::from_secs(10));
        let first = clone().await.unwrap();
        assert_eq!(first.commit.len(), 40);
        assert_eq!(first.artifact, first.dir.path.join("plugin.seplugin"));
        let path = first.dir.path.clone();
        first.dir.remove().await;
        assert!(!path.exists());
        commit(repository.path(), "updated.txt");
        let second = clone().await.unwrap();
        assert_ne!(first.commit, second.commit);
        second.dir.remove().await;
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
        // Another length: Linux can give two quick writes the same mtime.
        fs::write(&artifact, b"three").unwrap();
        assert_ne!(first, directory_fingerprint(root.path()).unwrap());
    }
}
