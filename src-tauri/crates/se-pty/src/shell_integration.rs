//! One private startup directory per PTY. Never edit the user's startup files.
use portable_pty::CommandBuilder;
use std::{collections::HashMap, io, path::Path};
use tempfile::TempDir;

pub(crate) enum Integration {
    Zsh(TempDir),
    Bash(TempDir),
    Fish,
}

pub(crate) async fn prepare(
    shell: &str,
    interactive: bool,
    env: &mut HashMap<String, String>,
) -> Option<Integration> {
    if env.remove("SE_SHELL_INTEGRATION").as_deref() == Some("0") || !interactive {
        return None;
    }
    let name = Path::new(shell).file_name()?.to_str()?;
    let zsh = match name {
        "fish" => return Some(Integration::Fish),
        "bash" => false,
        "zsh" => true,
        _ => return None,
    };
    prepare_in(name, zsh, std::env::temp_dir()).await
}

async fn prepare_in(name: &str, zsh: bool, root: std::path::PathBuf) -> Option<Integration> {
    match tokio::task::spawn_blocking(move || startup_files(zsh, &root)).await {
        Ok(Ok(files)) => {
            log::debug!("[pty] shell integration prepared: {name}");
            Some(files)
        }
        Ok(Err(err)) => {
            log::warn!("[pty] startup files unavailable, using plain shell: {err}");
            None
        }
        Err(err) => {
            log::warn!("[pty] startup worker failed, using plain shell: {err}");
            None
        }
    }
}

fn startup_files(zsh: bool, root: &Path) -> io::Result<Integration> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?;
    if zsh {
        std::fs::write(dir.path().join(".zshenv"), include_str!("shell/init.zsh"))?;
        Ok(Integration::Zsh(dir))
    } else {
        std::fs::write(
            dir.path().join(".bash_profile"),
            include_str!("shell/init.bash"),
        )?;
        Ok(Integration::Bash(dir))
    }
}

impl Integration {
    pub(crate) fn install(&self, cmd: &mut CommandBuilder, env: &HashMap<String, String>) {
        match self {
            Self::Zsh(dir) => {
                if let Some(original) = env.get("ZDOTDIR") {
                    cmd.env("__SE_ZDOTDIR", original);
                } else {
                    cmd.env_remove("__SE_ZDOTDIR");
                }
                cmd.env("ZDOTDIR", dir.path());
            }
            Self::Bash(dir) => {
                // Login bash ignores --rcfile, and Apple's bash 3.2 also skips
                // ENV under --posix. Restore HOME before any user profile runs.
                if let Some(home) = env.get("HOME") {
                    cmd.env("__SE_HOME", home);
                    cmd.env("HOME", dir.path());
                }
            }
            Self::Fish => {
                cmd.arg("-C");
                cmd.arg(include_str!("shell/init.fish"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{Read, Write},
        sync::mpsc,
        thread,
        time::Duration,
    };

    #[tokio::test]
    async fn unsupported_or_unwritable() {
        let mut env = HashMap::from([("SE_SHELL_INTEGRATION".into(), "0".into())]);
        assert!(prepare("/bin/zsh", true, &mut env).await.is_none());
        assert!(env.is_empty());
        assert!(prepare("/bin/bash", false, &mut env).await.is_none());
        assert!(prepare("/bin/sh", true, &mut env).await.is_none());
        let dir = tempfile::tempdir().unwrap();
        assert!(prepare_in("bash", false, dir.path().join("missing"))
            .await
            .is_none());
    }

    #[test]
    fn real_zsh() {
        exercise("zsh");
    }
    #[test]
    fn real_bash() {
        exercise("bash");
    }
    #[test]
    fn real_fish() {
        exercise("fish");
    }

    fn exercise(name: &str) {
        let Some(shell) = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|p| p.join(name))
            .find(|p| p.is_absolute() && p.is_file())
        else {
            eprintln!("skipping {name}: not installed");
            return;
        };
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let dot = root.join("my dot files");
        fs::create_dir(&dot).unwrap();
        fs::write(dot.join(".zshenv"), "export CHECK_ENV=ok").unwrap();
        fs::write(dot.join(".zprofile"), "[[ -o login && $CHECK_ENV == ok && $ZDOTDIR == \"$HOME/my dot files\" ]] && echo login_ok").unwrap();
        fs::write(
            dot.join(".zshrc"),
            "function theme { PROMPT='theme> ' }; precmd_functions+=(theme)",
        )
        .unwrap();
        fs::write(
            root.join(".bash_profile"),
            r#"shopt -q login_shell && [[ $ENV == original ]] && echo login_ok
PROMPT_COMMAND='printf "pc=%d\n" "$?"; PS1="theme> "'"#,
        )
        .unwrap();
        let config = root.join(".config/fish");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("config.fish"),
            "status is-login; and echo login_ok\nfunction fish_prompt; printf 'theme> '; end",
        )
        .unwrap();
        let mut env = HashMap::from([
            ("HOME".into(), root.to_string_lossy().into_owned()),
            ("ZDOTDIR".into(), dot.to_string_lossy().into_owned()),
            ("ENV".into(), "original".into()),
            ("TERM".into(), "xterm-256color".into()),
            ("PATH".into(), "/usr/bin:/bin".into()),
        ]);
        let mut cmd = CommandBuilder::new(&shell);
        cmd.cwd(root);
        cmd.env_clear();
        for (key, value) in &env {
            cmd.env(key, value);
        }
        cmd.args(crate::env_refresh::shell_startup_args(name));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let hooks = runtime.block_on(prepare(name, true, &mut env)).unwrap();
        hooks.install(&mut cmd, &env);
        let pair = portable_pty::native_pty_system()
            .openpty(Default::default())
            .unwrap();
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let mut input = pair.master.take_writer().unwrap();
        let mut reader = pair.master.try_clone_reader().unwrap();
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut data = [0; 4096];
            while let Ok(n) = reader.read(&mut data) {
                if n == 0 || tx.send(data[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut text = String::new();
        let mut sent = 0;
        while let Ok(bytes) = rx.recv_timeout(Duration::from_secs(3)) {
            text.push_str(&String::from_utf8_lossy(&bytes));
            let prompts = text.matches("\x1b]133;B\x07").count();
            if sent == 0 && prompts == 1 {
                input.write_all(b"false\r").unwrap();
                sent += 1;
            } else if sent == 1 && prompts == 2 {
                input.write_all(b"echo second; true\r").unwrap();
                sent += 1;
            }
            if prompts >= 3 || text.len() > 65536 {
                break;
            }
        }
        child.kill().unwrap();
        child.wait().unwrap();
        worker.join().unwrap();
        let mut rest = text.as_str();
        for part in [
            "login_ok",
            "\x1b]133;A\x07",
            "theme>",
            "\x1b]133;B\x07",
            "\x1b]133;C\x07",
            "\x1b]133;D;1\x07",
            "\x1b]133;A\x07",
            "theme>",
            "\x1b]133;B\x07",
            "\x1b]133;C\x07",
            "second",
            "\x1b]133;D;0\x07",
        ] {
            rest = rest
                .split_once(part)
                .unwrap_or_else(|| panic!("missing {part:?} in {text:?}"))
                .1;
        }
        assert_eq!(text.matches("\x1b]133;C\x07").count(), 2, "{text:?}");
        if name == "bash" {
            assert!(text.contains("pc=1"), "{text:?}");
        }
    }
}
