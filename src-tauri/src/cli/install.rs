//! Desktop-only install. The renderer supplies neither the binary nor the destination.

use serde::Serialize;
use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::{fs, io};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallOutcome {
    path: PathBuf,
    directory: PathBuf,
    on_path: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "code", rename_all = "camelCase")]
pub enum InstallError {
    MissingBundle,
    Conflict { path: PathBuf },
    Unavailable,
}

impl From<io::Error> for InstallError {
    fn from(error: io::Error) -> Self {
        log::warn!("[termul-cli] install I/O failed: {error}");
        Self::Unavailable
    }
}

#[tauri::command]
pub async fn install_termul_cli() -> Result<InstallOutcome, InstallError> {
    log::info!("[termul-cli] install requested");
    let result = tokio::task::spawn_blocking(|| {
        let home = se_mcp_bridge::settings::home_dir().ok_or(InstallError::Unavailable)?;
        install(
            &env::current_exe()?,
            &home,
            &crate::pty::env_refresh::path_for_resolution(),
        )
    })
    .await
    .map_err(|error| {
        log::error!("[termul-cli] install task failed: {error}");
        InstallError::Unavailable
    })?;
    match &result {
        Ok(outcome) => log::info!("[termul-cli] installed on_path={}", outcome.on_path),
        Err(error) => log::warn!("[termul-cli] install failed: {error:?}"),
    }
    result
}

fn install(
    executable: &Path,
    home: &Path,
    search_path: &OsStr,
) -> Result<InstallOutcome, InstallError> {
    let name = format!("termul{}", env::consts::EXE_SUFFIX);
    let source = executable.with_file_name(&name);
    let metadata = source
        .symlink_metadata()
        .map_err(|_| InstallError::MissingBundle)?;
    if !metadata.is_file() {
        return Err(InstallError::MissingBundle);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(InstallError::MissingBundle);
        }
    }

    // Only consider fixed user bin directories, never arbitrary writable PATH entries.
    if !home.is_absolute() || home.parent().is_none() {
        return Err(InstallError::Unavailable);
    }
    let local = home.join(".local/bin");
    let bin = home.join("bin");
    let candidate = env::split_paths(search_path).find(|dir| dir == &local || dir == &bin);
    let on_path = candidate.is_some();
    let directory = candidate.unwrap_or(local);
    if directory != bin {
        ensure_directory(&home.join(".local"))?;
    }
    ensure_directory(&directory)?;
    let path = directory.join(name);
    // The create operation itself must refuse replacement, including racing installs
    // and dangling links for which Path::exists() would be false.
    if let Err(error) = publish(&source, &path) {
        if error.kind() == io::ErrorKind::AlreadyExists || path.symlink_metadata().is_ok() {
            return Err(InstallError::Conflict { path });
        }
        return Err(error.into());
    }
    Ok(InstallOutcome {
        path,
        directory,
        on_path,
    })
}

fn ensure_directory(path: &Path) -> Result<(), InstallError> {
    if let Err(error) = fs::create_dir(path) {
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error.into());
        }
    }
    let metadata = path.symlink_metadata()?;
    if !metadata.is_dir() {
        return Err(InstallError::Unavailable);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(InstallError::Unavailable);
        }
    }
    Ok(())
}

#[cfg(unix)]
fn publish(source: &Path, destination: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(source, destination)
}

#[cfg(windows)]
fn publish(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::CopyFileW;

    // Creating symlinks on Windows can require elevation. Copy instead, with
    // bFailIfExists enabled (std::fs::copy would replace the destination).
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let from = wide(source);
    let to = wide(destination);
    // SAFETY: both buffers are NUL-terminated and live throughout this synchronous call.
    if unsafe { CopyFileW(from.as_ptr(), to.as_ptr(), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(root: &Path) -> PathBuf {
        let executable = root.join("se-manager");
        let cli = executable.with_file_name(format!("termul{}", env::consts::EXE_SUFFIX));
        fs::write(&cli, b"bundled").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(cli, fs::Permissions::from_mode(0o755)).unwrap();
        }
        executable
    }

    #[test]
    fn prefers_user_bin_on_path_and_refuses_a_second_install() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let exe = bundle(home);
        let bin = home.join("bin");
        let search = env::join_paths([home.join("untrusted"), bin.clone()]).unwrap();
        let outcome = install(&exe, home, &search).unwrap();
        assert!(outcome.on_path);
        assert_eq!(outcome.directory, bin);
        assert_eq!(fs::read(&outcome.path).unwrap(), b"bundled");
        assert!(
            matches!(install(&exe, home, &search), Err(InstallError::Conflict { path }) if path == outcome.path)
        );
        assert!(!home.join("untrusted").exists());
    }

    #[test]
    fn off_path_reports_directory_and_never_replaces_an_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let exe = bundle(home);
        let outcome = install(&exe, home, OsStr::new("")).unwrap();
        assert!(!outcome.on_path);
        assert_eq!(outcome.directory, home.join(".local/bin"));
        fs::remove_file(&outcome.path).unwrap();
        fs::write(&outcome.path, b"user file").unwrap();
        assert!(matches!(
            install(&exe, home, outcome.directory.as_os_str()),
            Err(InstallError::Conflict { .. })
        ));
        assert_eq!(fs::read(outcome.path).unwrap(), b"user file");
    }

    #[test]
    fn missing_bundle_does_not_create_any_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        assert!(matches!(
            install(&home.join("se-manager"), home, OsStr::new("")),
            Err(InstallError::MissingBundle)
        ));
        assert!(!home.join(".local").exists());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_redirected_directory_and_dangling_destination() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let exe = bundle(home);
        let bin = home.join("bin");
        symlink(home, &bin).unwrap();
        assert!(matches!(
            install(&exe, home, bin.as_os_str()),
            Err(InstallError::Unavailable)
        ));
        fs::remove_file(&bin).unwrap();
        fs::create_dir(&bin).unwrap();
        let target = bin.join("termul");
        symlink("missing", &target).unwrap();
        assert!(matches!(
            install(&exe, home, bin.as_os_str()),
            Err(InstallError::Conflict { .. })
        ));
        assert_eq!(fs::read_link(target).unwrap(), Path::new("missing"));
    }
}
