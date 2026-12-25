//! Process list and "end process" for the task manager, shared by the desktop
//! commands and the `/processes` routes.
//!
//! Remote devices need `terminal.create`: whoever may open a terminal can run
//! `ps` and `kill` already, and nobody else gets either here.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::routing::{get, post};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sysinfo::{
    Pid, Process, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, Signal, System, Uid,
    UpdateKind, MINIMUM_CPU_UPDATE_INTERVAL,
};

use super::fs_api::IpcBody;

/// CPU use is measured between two readings; older ones say nothing about now.
const SAMPLE_MAX_AGE: Duration = Duration::from_secs(15);
const MAX_READ_CHARS: usize = 4096;
const MAX_COMMAND_CHARS: usize = 240;
/// How long to watch whether a process really exits.
const END_WAIT: Duration = Duration::from_millis(1500);
const CORE_FLAGS: [&str; 4] = [
    "--terminal-core",
    "--acp-core",
    "--plugin-core",
    "--mcp-core",
];

#[derive(Debug, Serialize)]
pub struct ProcessError {
    pub error: String,
    pub code: &'static str,
}

impl ProcessError {
    fn new(code: &'static str, error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            code,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessEntry {
    pub pid: u32,
    /// Seconds since the epoch. With `pid` it names one process for good.
    pub start_time: u64,
    pub name: String,
    /// Credentials are masked.
    pub command: String,
    /// Percent of one core, so it can exceed 100.
    pub cpu: f32,
    pub memory: u64,
    /// Started by this app: its terminals, agents and plugins.
    pub from_app: bool,
    pub can_end: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessSnapshot {
    pub processes: Vec<ProcessEntry>,
    /// Percent of the whole machine.
    pub cpu: f32,
    pub memory_used: u64,
    pub memory_total: u64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndProcessRequest {
    pub pid: u32,
    pub start_time: u64,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Serialize)]
pub struct EndProcessResult {
    /// False when the process was asked to quit but is still running.
    pub ended: bool,
}

struct Sampler {
    system: System,
    at: Instant,
}

/// Kept between calls because CPU use is the difference between two readings.
static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);

fn details() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing()
        .without_tasks()
        .with_cmd(UpdateKind::OnlyIfNotSet)
        .with_user(UpdateKind::OnlyIfNotSet)
}

fn refresh(system: &mut System) {
    system.refresh_cpu_usage();
    system.refresh_memory();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        details().with_cpu().with_memory(),
    );
}

/// Blocking: the first call waits for a second reading.
pub fn snapshot() -> ProcessSnapshot {
    let mut slot = SAMPLER.lock();
    if slot
        .as_ref()
        .is_some_and(|sampler| sampler.at.elapsed() > SAMPLE_MAX_AGE)
    {
        *slot = None;
    }
    let sampler = slot.get_or_insert_with(|| {
        let mut system = System::new();
        refresh(&mut system);
        std::thread::sleep(MINIMUM_CPU_UPDATE_INTERVAL);
        refresh(&mut system);
        Sampler {
            system,
            at: Instant::now(),
        }
    });
    // Several clients may ask at once; readings too close together are noise.
    if sampler.at.elapsed() >= MINIMUM_CPU_UPDATE_INTERVAL {
        refresh(&mut sampler.system);
        sampler.at = Instant::now();
    }
    describe(&sampler.system)
}

fn describe(system: &System) -> ProcessSnapshot {
    let parents: HashMap<u32, u32> = system
        .processes()
        .iter()
        .filter_map(|(pid, process)| Some((pid.as_u32(), process.parent()?.as_u32())))
        .collect();
    let roots: HashSet<u32> = system
        .processes()
        .iter()
        .filter(|(pid, process)| is_own(pid.as_u32(), process.cmd()))
        .map(|(pid, _)| pid.as_u32())
        .collect();
    let processes = system
        .processes()
        .iter()
        .map(|(pid, process)| {
            let pid = pid.as_u32();
            ProcessEntry {
                pid,
                start_time: process.start_time(),
                name: process.name().to_string_lossy().into_owned(),
                command: command_line(process.cmd()),
                cpu: process.cpu_usage(),
                memory: process.memory(),
                from_app: descends_from(pid, &roots, &parents),
                can_end: refusal(pid, process).is_none(),
            }
        })
        .collect();
    ProcessSnapshot {
        processes,
        cpu: system.global_cpu_usage(),
        memory_used: system.used_memory(),
        memory_total: system.total_memory(),
    }
}

/// This process or one of its core processes, which hold the terminals and agents.
fn is_own(pid: u32, args: &[OsString]) -> bool {
    pid == std::process::id()
        || args
            .iter()
            .skip(1)
            .any(|arg| CORE_FLAGS.iter().any(|flag| arg == flag))
}

fn descends_from(pid: u32, roots: &HashSet<u32>, parents: &HashMap<u32, u32>) -> bool {
    let mut current = pid;
    // Bounded: a reused parent id can close a loop.
    for _ in 0..64 {
        if roots.contains(&current) {
            return true;
        }
        match parents.get(&current) {
            Some(parent) if *parent != current => current = *parent,
            _ => return false,
        }
    }
    false
}

/// None when the system does not say who runs this app.
fn own_user() -> Option<&'static Uid> {
    static USER: OnceLock<Option<Uid>> = OnceLock::new();
    USER.get_or_init(|| {
        let pid = Pid::from_u32(std::process::id());
        let mut system = System::new();
        read_one(&mut system, pid);
        system.process(pid)?.user_id().cloned()
    })
    .as_ref()
}

fn refusal(pid: u32, process: &Process) -> Option<ProcessError> {
    if pid <= 1 || is_own(pid, process.cmd()) {
        return Some(ProcessError::new(
            "PROCESS_PROTECTED",
            "This process keeps the app or the system running",
        ));
    }
    // An app that runs as root could end anything; its users still may not.
    let me = own_user();
    if me.is_none() || process.user_id() != me {
        return Some(ProcessError::new(
            "NOT_PERMITTED",
            "This process belongs to another user",
        ));
    }
    // It could be one of the app's core processes.
    if process.cmd().is_empty() {
        return Some(ProcessError::new(
            "NOT_PERMITTED",
            "The system does not tell what this process is",
        ));
    }
    None
}

fn is_secret_flag(arg: &str) -> bool {
    let Some(name) = arg.strip_prefix('-') else {
        return false;
    };
    let name = name.to_ascii_lowercase().replace(['-', '_'], "");
    !name.contains('=')
        && [
            "password",
            "passwd",
            "passphrase",
            "token",
            "secret",
            "apikey",
            "accesskey",
            "privatekey",
            "credential",
            "credentials",
        ]
        .iter()
        .any(|word| name.ends_with(word))
}

fn command_line(args: &[OsString]) -> String {
    let mut line = String::new();
    let mut hide = false;
    for arg in args {
        let arg = arg.to_string_lossy();
        if !line.is_empty() {
            line.push(' ');
        }
        // A flag's value is a separate argument, which only this list still knows.
        line.push_str(if hide { "***" } else { &arg });
        hide = !hide && is_secret_flag(&arg);
        if line.len() > MAX_READ_CHARS {
            break;
        }
    }
    let read: String = line.chars().take(MAX_READ_CHARS).collect();
    crate::memory_index::redact::redact(&read)
        .text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_COMMAND_CHARS)
        .collect()
}

fn read_one(system: &mut System, pid: Pid) {
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, details());
}

/// Blocking: waits briefly to see whether the process exits.
pub fn end(request: EndProcessRequest) -> Result<EndProcessResult, ProcessError> {
    let pid = Pid::from_u32(request.pid);
    let mut system = System::new();
    read_one(&mut system, pid);
    // The list the user clicked in may be old and the id given to someone else.
    let process = system
        .process(pid)
        .filter(|process| process.start_time() == request.start_time)
        .ok_or_else(|| ProcessError::new("PROCESS_GONE", "The process has already exited"))?;
    if let Some(refusal) = refusal(request.pid, process) {
        return Err(refusal);
    }
    let signal = if request.force {
        Signal::Kill
    } else {
        Signal::Term
    };
    // Windows has no polite signal; terminating is all there is.
    let sent = process.kill_with(signal).unwrap_or_else(|| process.kill());
    let deadline = Instant::now() + END_WAIT;
    loop {
        read_one(&mut system, pid);
        let running = system.process(pid).is_some_and(|process| {
            process.start_time() == request.start_time
                && !matches!(
                    process.status(),
                    ProcessStatus::Zombie | ProcessStatus::Dead
                )
        });
        if !running {
            return Ok(EndProcessResult { ended: true });
        }
        if !sent {
            return Err(ProcessError::new(
                "NOT_PERMITTED",
                "The system refused to end this process",
            ));
        }
        if Instant::now() >= deadline {
            return Ok(EndProcessResult { ended: false });
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ProcessError> + Send + 'static,
) -> Result<T, ProcessError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| ProcessError::new("PROCESS_ERROR", format!("Task failed: {error}")))?
}

#[tauri::command]
pub async fn list_processes() -> Result<ProcessSnapshot, ProcessError> {
    let result = blocking(|| Ok(snapshot())).await;
    if let Err(error) = &result {
        log::warn!(target: "se_manager::procs", "list failed code={}", error.code);
    }
    result
}

#[tauri::command]
pub async fn end_process(request: EndProcessRequest) -> Result<EndProcessResult, ProcessError> {
    let result = blocking(move || end(request)).await;
    let outcome = match &result {
        Ok(done) if done.ended => "ended",
        Ok(_) => "still_running",
        Err(error) => error.code,
    };
    log::info!(
        target: "se_manager::procs",
        "end process pid={} force={} outcome={outcome}",
        request.pid,
        request.force
    );
    result
}

fn body<T>(result: Result<T, ProcessError>) -> Json<IpcBody<T>> {
    Json(match result {
        Ok(data) => IpcBody::ok(data),
        Err(error) => {
            tracing::warn!(code = error.code, "process request failed");
            IpcBody::err(error.error, error.code)
        }
    })
}

async fn list_route() -> Json<IpcBody<ProcessSnapshot>> {
    body(blocking(|| Ok(snapshot())).await)
}

async fn end_route(Json(request): Json<EndProcessRequest>) -> Json<IpcBody<EndProcessResult>> {
    tracing::info!(pid = request.pid, force = request.force, "end process");
    body(blocking(move || end(request)).await)
}

pub(super) fn routes<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route("/processes", get(list_route))
        .route("/processes/end", post(end_route))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::auth::RemoteRouteClass;
    use axum::http::Method;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn command_lines_hide_credentials_and_stay_short() {
        let line = command_line(&args(&[
            "tool",
            "--api-key",
            "hunter2-value",
            "--password=letmein-value",
            "--port",
            "8080",
        ]));
        assert!(!line.contains("hunter2-value"), "{line}");
        assert!(!line.contains("letmein-value"), "{line}");
        assert!(line.starts_with("tool --api-key ***"), "{line}");
        assert!(line.ends_with("--port 8080"), "{line}");
        let long = command_line(&args(&["a", &"b ".repeat(5000)]));
        assert!(long.chars().count() <= MAX_COMMAND_CHARS);
    }

    #[test]
    fn descendants_are_found_and_loops_end() {
        let parents = HashMap::from([(4, 3), (3, 2), (9, 8), (8, 9)]);
        let roots = HashSet::from([2]);
        assert!(descends_from(4, &roots, &parents));
        assert!(!descends_from(9, &roots, &parents));
    }

    #[test]
    fn core_processes_count_as_the_app() {
        assert!(is_own(0, &args(&["/x/se", "--terminal-core"])));
        assert!(!is_own(0, &args(&["--terminal-core"])));
        assert!(!is_own(0, &args(&["vim", "notes"])));
    }

    #[test]
    fn remote_devices_need_the_terminal_scope() {
        for path in ["/processes", "/processes/end"] {
            assert_eq!(
                RemoteRouteClass::from_path(path),
                Some(RemoteRouteClass::Processes)
            );
        }
        for method in [Method::GET, Method::POST] {
            assert_eq!(
                RemoteRouteClass::Processes.required_scope(&method),
                Some("terminal.create")
            );
        }
    }

    #[test]
    fn the_app_itself_is_listed_but_protected() {
        let list = snapshot();
        let me = list
            .processes
            .iter()
            .find(|process| process.pid == std::process::id())
            .expect("own process is listed");
        assert!(me.from_app && !me.can_end && me.memory > 0);
        assert!(list.memory_total >= list.memory_used && list.memory_used > 0);
        let error = end(EndProcessRequest {
            pid: me.pid,
            start_time: me.start_time,
            force: true,
        })
        .unwrap_err();
        assert_eq!(error.code, "PROCESS_PROTECTED");
    }

    #[test]
    fn only_processes_of_the_same_user_can_be_ended() {
        let me = own_user().expect("own user is known");
        let mut system = System::new();
        refresh(&mut system);
        let mut mine = 0;
        for (pid, process) in system.processes() {
            if process.user_id() == Some(me) {
                mine += 1;
            } else {
                assert!(refusal(pid.as_u32(), process).is_some());
            }
        }
        assert!(mine > 0);
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::process::{Child, Command, Stdio};

        struct Running(Child);

        impl Running {
            fn shell(script: &str) -> Self {
                Self(
                    Command::new("/bin/sh")
                        .args(["-c", script])
                        .stdout(Stdio::null())
                        .spawn()
                        .unwrap(),
                )
            }

            fn start_time(&self) -> u64 {
                let pid = Pid::from_u32(self.0.id());
                let mut system = System::new();
                read_one(&mut system, pid);
                system.process(pid).expect("child is running").start_time()
            }
        }

        impl Drop for Running {
            fn drop(&mut self) {
                self.0.kill().ok();
                self.0.wait().ok();
            }
        }

        #[test]
        fn ends_exactly_the_process_that_was_listed() {
            let mut child = Running::shell("exec sleep 60");
            let request = EndProcessRequest {
                pid: child.0.id(),
                start_time: child.start_time(),
                force: false,
            };
            let stale = EndProcessRequest {
                start_time: request.start_time - 1,
                ..request
            };
            assert_eq!(end(stale).unwrap_err().code, "PROCESS_GONE");
            assert!(child.0.try_wait().unwrap().is_none());

            assert!(end(request).unwrap().ended);
            child.0.wait().unwrap();
            assert_eq!(end(request).unwrap_err().code, "PROCESS_GONE");
        }

        #[test]
        fn reports_a_process_that_ignores_the_request_until_forced() {
            let child = Running::shell("trap '' TERM; while :; do sleep 0.05; done");
            let request = EndProcessRequest {
                pid: child.0.id(),
                start_time: child.start_time(),
                force: false,
            };
            // Give the shell time to install its trap.
            std::thread::sleep(Duration::from_millis(300));
            assert!(!end(request).unwrap().ended);
            let forced = EndProcessRequest {
                force: true,
                ..request
            };
            assert!(end(forced).unwrap().ended);
        }
    }
}
