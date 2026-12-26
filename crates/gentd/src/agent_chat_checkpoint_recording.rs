use std::collections::BTreeSet;
use std::sync::{Condvar, Mutex, PoisonError};

pub(crate) struct Recording(String);

pub(crate) fn recording(conversation_id: &str) -> Recording {
    let mut busy = recorded();
    while !busy.insert(conversation_id.to_owned()) {
        busy = RECORDING
            .1
            .wait(busy)
            .unwrap_or_else(PoisonError::into_inner);
    }
    Recording(conversation_id.to_owned())
}

static RECORDING: (Mutex<BTreeSet<String>>, Condvar) =
    (Mutex::new(BTreeSet::new()), Condvar::new());

fn recorded() -> std::sync::MutexGuard<'static, BTreeSet<String>> {
    RECORDING.0.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Recording {
    fn drop(&mut self) {
        recorded().remove(&self.0);
        RECORDING.1.notify_all();
    }
}
