use std::sync::{Mutex, MutexGuard, OnceLock};

static WRITE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

pub(crate) fn acquire() -> MutexGuard<'static, ()> {
    WRITE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
