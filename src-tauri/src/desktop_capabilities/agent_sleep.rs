//! The renderer renews every 25s. Missing pagehide (reload, renderer crash)
//! must not leave the process holding an assertion indefinitely.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

pub(super) const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "windows"));
const LEASE: Duration = Duration::from_secs(120);
static HELD: AtomicBool = AtomicBool::new(false);
type Request = (bool, mpsc::Sender<Result<(), String>>);
static OWNER: Mutex<Option<mpsc::Sender<Request>>> = Mutex::new(None);

pub(super) fn held() -> bool {
    HELD.load(Ordering::Acquire)
}

pub(super) fn set(active: bool) -> Result<(), String> {
    if !SUPPORTED {
        return Err("AGENT_SLEEP_UNSUPPORTED".into());
    }
    let mut owner = OWNER.lock().unwrap_or_else(|e| e.into_inner());
    if owner.is_none() && !active {
        return Ok(());
    }
    if owner.is_none() {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("agent-sleep".into())
            .spawn(move || serve(rx, &HELD, LEASE, native_set))
            .map_err(|e| e.to_string())?;
        *owner = Some(tx);
    }
    let (reply, result) = mpsc::channel();
    if owner
        .as_ref()
        .is_none_or(|tx| tx.send((active, reply)).is_err())
    {
        *owner = None;
        return Err("agent sleep worker stopped".into());
    }
    result.recv().map_err(|e| e.to_string())?
}

// Windows execution state is thread-local. Acquisition, expiry and release
// must all happen on this same thread, not arbitrary Tauri pool threads.
fn serve(
    rx: mpsc::Receiver<Request>,
    held: &AtomicBool,
    lease: Duration,
    mut apply: impl FnMut(bool) -> bool,
) {
    let mut timeout = lease;
    loop {
        let current = held.load(Ordering::Acquire);
        let (active, reply) = match rx.recv_timeout(timeout) {
            Ok((active, reply)) => (active, Some(reply)),
            Err(mpsc::RecvTimeoutError::Timeout) => (false, None),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        timeout = lease;
        let result = if current == active {
            Ok(())
        } else if apply(active) {
            held.store(active, Ordering::Release);
            log::info!(
                "operation=agent_sleep active={active} expired={}",
                reply.is_none()
            );
            Ok(())
        } else {
            log::warn!("operation=agent_sleep active={active} stable_code=NATIVE_FAILED");
            timeout = Duration::from_secs(5);
            Err("agent idle-sleep assertion failed".into())
        };
        if let Some(reply) = reply {
            if reply.send(result).is_err() {
                log::warn!("operation=agent_sleep stable_code=CALLER_GONE");
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn native_set(active: bool) -> bool {
    extern "C" {
        fn se_agent_set_prevent_idle_sleep(active: bool) -> bool;
    }
    // SAFETY: linked from macos_host_state.m; only the owner thread accesses its assertion ID.
    unsafe { se_agent_set_prevent_idle_sleep(active) }
}

#[cfg(target_os = "windows")]
fn native_set(active: bool) -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }
    const ES_CONTINUOUS: u32 = 0x80000000;
    const ES_SYSTEM_REQUIRED: u32 = 1;
    let flags = if active {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: Kernel32 takes only a DWORD flag mask. Never set ES_DISPLAY_REQUIRED.
    unsafe { SetThreadExecutionState(flags) != 0 }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn native_set(_: bool) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_failures_and_expires_without_renderer_cleanup() {
        let (tx, rx) = mpsc::channel();
        let held = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let (expired, wait) = mpsc::channel();
            let mut first = true;
            let state = &held;
            scope.spawn(move || {
                serve(rx, state, Duration::from_millis(100), move |active| {
                    if !active {
                        expired.send(()).unwrap();
                    }
                    !std::mem::take(&mut first)
                })
            });
            let request = |active| {
                let (reply, result) = mpsc::channel();
                tx.send((active, reply)).unwrap();
                result.recv().unwrap()
            };
            assert!(request(true).is_err());
            assert!(!held.load(Ordering::Acquire));
            request(true).unwrap();
            request(true).unwrap();
            assert!(held.load(Ordering::Acquire));
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            drop(tx);
        });
        assert!(!held.load(Ordering::Acquire));
    }
}
