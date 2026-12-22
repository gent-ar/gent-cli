use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};

use gent_ports::LedgerError;
use gent_store::SqliteLedger;
use gent_types::path_within;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Exclusive {
    path: String,
    reaches_above: bool,
}

impl Exclusive {
    fn blocks(&self, execution_path: &str) -> bool {
        path_within(&self.path, execution_path)
            || (self.reaches_above && path_within(execution_path, &self.path))
    }
}

#[derive(Default)]
struct Claims {
    exclusive: Vec<Exclusive>,
    admitting: Vec<String>,
}

struct Occupancy {
    claims: Mutex<Claims>,
    changed: Condvar,
}

fn occupancy() -> &'static Occupancy {
    static OCCUPANCY: OnceLock<Occupancy> = OnceLock::new();
    OCCUPANCY.get_or_init(|| Occupancy {
        claims: Mutex::new(Claims::default()),
        changed: Condvar::new(),
    })
}

fn claims() -> MutexGuard<'static, Claims> {
    occupancy()
        .claims
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[must_use]
pub(crate) struct Admission(String);

#[must_use]
pub(crate) struct ConversationAdmission {
    _admission: Option<Admission>,
}

#[must_use]
pub(crate) struct Exclusion(Exclusive);

pub(crate) fn admit(execution_path: &str) -> Admission {
    let mut claims = claims();
    while claims
        .exclusive
        .iter()
        .any(|exclusive| exclusive.blocks(execution_path))
    {
        claims = wait(claims);
    }
    claims.admitting.push(execution_path.to_owned());
    Admission(execution_path.to_owned())
}

pub(crate) fn try_admit_conversation(
    ledger: &SqliteLedger,
    conversation_id: &str,
) -> Result<Option<ConversationAdmission>, LedgerError> {
    let Some(execution_path) = ledger.conversation_workspace_path(conversation_id)? else {
        return Ok(Some(ConversationAdmission { _admission: None }));
    };
    let mut claims = claims();
    if claims
        .exclusive
        .iter()
        .any(|exclusive| exclusive.blocks(&execution_path))
    {
        return Ok(None);
    }
    claims.admitting.push(execution_path.clone());
    Ok(Some(ConversationAdmission {
        _admission: Some(Admission(execution_path)),
    }))
}

pub(crate) fn excludes(execution_path: &str) -> bool {
    claims()
        .exclusive
        .iter()
        .any(|exclusive| exclusive.blocks(execution_path))
}

pub(crate) fn is_free() -> bool {
    claims().exclusive.is_empty()
}

pub(crate) fn admit_conversation(
    ledger: &SqliteLedger,
    conversation_id: &str,
) -> Result<Option<Admission>, LedgerError> {
    Ok(ledger
        .conversation_workspace_path(conversation_id)?
        .as_deref()
        .map(admit))
}

pub(crate) fn remove(worktree: &str) -> Exclusion {
    exclude(worktree, false)
}

pub(crate) fn restore(workspace: &str) -> Exclusion {
    exclude(workspace, true)
}

fn exclude(path: &str, reaches_above: bool) -> Exclusion {
    let exclusive = Exclusive {
        path: path.to_owned(),
        reaches_above,
    };
    let mut claims = claims();
    while claims
        .admitting
        .iter()
        .any(|admitting| exclusive.blocks(admitting))
    {
        claims = wait(claims);
    }
    claims.exclusive.push(exclusive.clone());
    Exclusion(exclusive)
}

fn wait(claims: MutexGuard<'static, Claims>) -> MutexGuard<'static, Claims> {
    occupancy()
        .changed
        .wait(claims)
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn release<T: PartialEq>(list: fn(&mut Claims) -> &mut Vec<T>, held: &T) {
    let mut claims = claims();
    let list = list(&mut claims);
    if let Some(index) = list.iter().position(|claimed| claimed == held) {
        list.swap_remove(index);
    }
    drop(claims);
    occupancy().changed.notify_all();
}

impl Drop for Admission {
    fn drop(&mut self) {
        release(|claims| &mut claims.admitting, &self.0);
    }
}

impl Drop for Exclusion {
    fn drop(&mut self) {
        release(|claims| &mut claims.exclusive, &self.0);
    }
}

#[cfg(test)]
#[path = "worktree_occupancy_tests.rs"]
mod tests;
