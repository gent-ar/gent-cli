use std::collections::BTreeSet;

use gent_ports::LedgerError;
use gent_types::{LiveTurn, LiveTurnState, LiveWork, LiveWorkKind, ProjectionLiveness, WorkPhase};
use rusqlite::{Connection, OptionalExtension, params};

use super::queries::{host_ingress, storage_error};
use super::run_live_status::WorkKind;
use super::{SqliteLedger, liveness};

#[path = "projection_liveness_ended.rs"]
mod ended;
#[path = "projection_liveness_page.rs"]
mod page;

const RUNS: &str = "SELECT run_id FROM runs WHERE conversation_id = ?1";
const RECENT_ACTIVITY: &str = "SELECT json_extract(payload, '$.type'), json_extract(payload, '$.turnId'), coalesce(json_extract(payload, '$.activity.toolUseId'), json_extract(payload, '$.childId'), json_extract(payload, '$.workId'), json_extract(payload, '$.commandId')), coalesce(json_extract(payload, '$.activity.phase'), json_extract(payload, '$.phase')), json_extract(payload, '$.kind') FROM conversation_activity_facts WHERE conversation_id = ?1 AND run_id = ?2 AND cursor > ?3 AND json_extract(payload, '$.type') IN ('toolActivity', 'subagentStarted', 'workPhase', 'userCommand') ORDER BY cursor";
const LATEST_ROOT_PHASE: &str = "SELECT json_extract(payload, '$.phase') FROM conversation_activity_facts WHERE conversation_id = ?1 AND run_id = ?2 AND json_extract(payload, '$.turnId') = ?3 AND json_extract(payload, '$.type') = 'rootPhase' ORDER BY cursor DESC LIMIT 1";

impl SqliteLedger {
    pub fn projection_liveness(
        &self,
        conversation_id: &str,
        from_cursor: u64,
        through_cursor: u64,
        carried_cursors: &[u64],
    ) -> Result<ProjectionLiveness, LedgerError> {
        let connection = self.read()?;
        let owner_epoch = host_ingress(&connection)?.epoch;
        let floor = liveness::floor(&connection)?;
        let opened = page::opened(
            &connection,
            conversation_id,
            from_cursor,
            through_cursor,
            carried_cursors,
        )?;
        Ok(ProjectionLiveness {
            owner_epoch,
            live_turn: live_turn(&connection, conversation_id)?,
            live_work: live_work(&connection, conversation_id, floor)?,
            ended: ended::read(
                &connection,
                conversation_id,
                &opened,
                ended::Bounds {
                    floor,
                    through: through_cursor,
                    epoch: owner_epoch,
                },
            )?,
        })
    }

    pub fn live_turn(&self, conversation_id: &str) -> Result<Option<LiveTurn>, LedgerError> {
        live_turn(&*self.read()?, conversation_id)
    }
}

fn live_turn_query() -> String {
    format!(
        "SELECT t.run_id, t.turn_id, t.phase FROM turns t WHERE t.conversation_id = ?1 AND t.phase NOT IN {} AND t.phase IN ('active', 'waitingPermission', 'waitingQuestion') AND t.host_epoch = {} AND NOT {} ORDER BY t.rowid DESC LIMIT 1",
        liveness::TERMINAL,
        liveness::EPOCH,
        super::agent_chat_queue_commands::turn_not_begun()
    )
}

pub(super) fn live_turn(
    connection: &Connection,
    conversation_id: &str,
) -> Result<Option<LiveTurn>, LedgerError> {
    let Some((run_id, turn_id, phase)) = connection
        .query_row(&live_turn_query(), [conversation_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .optional()
        .map_err(storage_error)?
    else {
        return Ok(None);
    };
    let state = match phase.as_str() {
        "waitingPermission" => LiveTurnState::WaitingPermission,
        "waitingQuestion" => LiveTurnState::WaitingQuestion,
        _ if root_phase(connection, conversation_id, &run_id, &turn_id)?.as_deref()
            == Some("compacting") =>
        {
            LiveTurnState::Compacting
        }
        _ => LiveTurnState::Running,
    };
    Ok(Some(LiveTurn {
        run_id,
        turn_id,
        state,
    }))
}

fn root_phase(
    connection: &Connection,
    conversation_id: &str,
    run_id: &str,
    turn_id: &str,
) -> Result<Option<String>, LedgerError> {
    connection
        .query_row(
            LATEST_ROOT_PHASE,
            params![conversation_id, run_id, turn_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)
}

pub(super) fn live_child(
    connection: &Connection,
    conversation_id: &str,
) -> Result<bool, LedgerError> {
    let floor = liveness::floor(connection)?;
    Ok(live_work(connection, conversation_id, floor)?
        .iter()
        .any(|work| work.kind == LiveWorkKind::Child))
}

fn live_work(
    connection: &Connection,
    conversation_id: &str,
    floor: u64,
) -> Result<Vec<LiveWork>, LedgerError> {
    let runs = connection
        .prepare_cached(RUNS)
        .map_err(storage_error)?
        .query_map([conversation_id], |row| row.get::<_, String>(0))
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    let mut live = BTreeSet::new();
    for run_id in runs {
        recent_activity(connection, conversation_id, &run_id, floor, &mut live)?;
        for ((kind, work_id), work) in super::run_live_status::work(connection, &run_id, floor)? {
            if work.phase.is_live() {
                live.insert(LiveWork {
                    kind: match kind {
                        WorkKind::Child => LiveWorkKind::Child,
                        WorkKind::Command => LiveWorkKind::Command,
                    },
                    run_id: run_id.clone(),
                    turn_id: work.turns.into_iter().next_back(),
                    work_id,
                });
            }
        }
    }
    Ok(live.into_iter().collect())
}

fn recent_activity(
    connection: &Connection,
    conversation_id: &str,
    run_id: &str,
    floor: u64,
    live: &mut BTreeSet<LiveWork>,
) -> Result<(), LedgerError> {
    let mut statement = connection
        .prepare_cached(RECENT_ACTIVITY)
        .map_err(storage_error)?;
    let mut rows = statement
        .query(params![conversation_id, run_id, floor])
        .map_err(storage_error)?;
    let mut tools = std::collections::BTreeMap::new();
    let mut children = std::collections::BTreeMap::new();
    let mut commands = std::collections::BTreeMap::new();
    while let Some(row) = rows.next().map_err(storage_error)? {
        let kind: String = row.get(0).map_err(storage_error)?;
        let turn_id: Option<String> = row.get(1).map_err(storage_error)?;
        let Some(id) = row.get::<_, Option<String>>(2).map_err(storage_error)? else {
            continue;
        };
        let phase: Option<String> = row.get(3).map_err(storage_error)?;
        match kind.as_str() {
            "toolActivity" => {
                let open = matches!(
                    phase.as_deref(),
                    Some("started" | "waitingPermission" | "background")
                );
                tools.insert(id, (turn_id, open));
            }
            "subagentStarted" => {
                children.entry(id).or_insert((turn_id, true));
            }
            "userCommand" => {
                commands.insert(id, (None, phase.as_deref() == Some("running")));
            }
            _ if row
                .get::<_, Option<String>>(4)
                .map_err(storage_error)?
                .as_deref()
                == Some("subagent") =>
            {
                let open = phase
                    .as_deref()
                    .and_then(|phase| serde_json::from_value::<WorkPhase>(phase.into()).ok())
                    .is_some_and(|phase| phase.is_live());
                if let Some(child) = children.get_mut(&id) {
                    child.1 = open;
                }
            }
            _ => {}
        }
    }
    for (kind, entries) in [
        (LiveWorkKind::Tool, tools),
        (LiveWorkKind::Child, children),
        (LiveWorkKind::Command, commands),
    ] {
        for (work_id, (turn_id, open)) in entries {
            if open {
                live.insert(LiveWork {
                    kind,
                    run_id: run_id.into(),
                    turn_id,
                    work_id,
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "projection_liveness_cost_tests.rs"]
mod cost_tests;
