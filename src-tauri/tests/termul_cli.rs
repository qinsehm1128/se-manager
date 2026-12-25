//! Exercise the packaged entry point without discovering any real desktop.
#![cfg(feature = "termul-cli")]

#[test]
fn desktop_subcommands_report_offline_json_and_exit_one() {
    let root = tempfile::tempdir().unwrap();
    for (command, argument) in [
        ("open", "src/lib.rs:1:2"),
        ("run", "echo ok"),
        ("capture", "test-pty"),
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_termul"))
            .args(["--json", command, argument])
            .env_remove("TERMUL_API_ENDPOINT")
            .env("HOME", root.path())
            .env("USERPROFILE", root.path())
            .env("XDG_STATE_HOME", root.path())
            .env("LOCALAPPDATA", root.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let body: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(body["command"], command);
        assert_eq!(body["error"]["code"], "HOST_UNAVAILABLE");
    }
}
