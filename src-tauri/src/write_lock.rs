//! One writer at a time: "is it unchanged" and "replace it" have to be one step
//! for the editor and for project-wide replace alike.

use std::sync::{Mutex, MutexGuard, OnceLock};

static WRITE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

pub(crate) fn acquire() -> MutexGuard<'static, ()> {
    WRITE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
