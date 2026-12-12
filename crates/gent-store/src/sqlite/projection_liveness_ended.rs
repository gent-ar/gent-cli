use std::collections::BTreeMap;

use gent_ports::LedgerError;
use gent_types::{
    AgentChatFailureCode, EndNotice, EndedItem, GENTD_RESTARTED_COMMAND_NOTICE,
    GENTD_RESTARTED_TURN_NOTICE, HostEpoch, ToolPhase, TurnPhase, TurnTerminalCause, WorkPhase,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::super::liveness;
use super::super::queries::storage_error;
use super::super::run_live_status::{OpenWork, WorkKind, work};
use super::page::{Item, Opened, Page};

#[path = "projection_liveness_ended_requests.rs"]
mod requests;

const THROUGH_EVENT: &str = "SELECT coalesce(json_extract(p.payload, '$.activity.cursor'), (SELECT e.cursor FROM events e WHERE e.event_id = substr(p.source_event_id, 11))) FROM agent_chat_projection_events p WHERE p.conversation_id = ?1 AND p.cursor <= ?2 AND p.kind IN ('activity', 'lifecycle') ORDER BY p.cursor DESC LIMIT 1";
const PROJECTION_OF_EVENT: &str = "SELECT p.cursor FROM events e JOIN agent_chat_projection_events p ON p.source_event_id IN ('activity:' || e.event_id, 'lifecycle:' || e.event_id) WHERE e.cursor = ?1";
const LATEST_TOOL: &str = "SELECT cursor, json_extract(payload, '$.activity.phase') FROM conversation_activity_facts WHERE conversation_id = ?1 AND json_extract(payload, '$.activity.toolUseId') = ?2 AND json_extract(payload, '$.type') = 'toolActivity' ORDER BY cursor DESC LIMIT 1";
const TURN_TERMINAL: &str = "SELECT cursor, json_extract(payload, '$.phase'), json_extract(payload, '$.cause') FROM conversation_activity_facts WHERE conversation_id = ?1 AND run_id = ?2 AND json_extract(payload, '$.turnId') = ?3 AND json_extract(payload, '$.type') = 'terminal' AND json_extract(payload, '$.phase') <> 'ready' ORDER BY cursor DESC LIMIT 1";
const USER_COMMAND_LATEST: &str = "SELECT cursor, json_extract(payload, '$.phase') FROM conversation_activity_facts WHERE conversation_id = ?1 AND json_extract(payload, '$.type') = 'userCommand' AND json_extract(payload, '$.commandId') = ?2 ORDER BY cursor DESC LIMIT 1";
const SUBAGENT_LATEST: &str = "SELECT cursor, json_extract(payload, '$.activity.cursor'), json_extract(payload, '$.activity.phase') FROM agent_chat_projection_events WHERE conversation_id = ?1 AND kind = 'activity' AND json_extract(payload, '$.activity.type') = 'workPhase' AND cursor > ?2 AND json_extract(payload, '$.activity.kind') = 'subagent' AND json_extract(payload, '$.activity.workId') = ?3 AND json_extract(payload, '$.activity.runId') = ?4 ORDER BY cursor DESC LIMIT 1";

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    pub(super) floor: u64,
    pub(super) through: u64,
    pub(super) epoch: HostEpoch,
}

pub(super) fn read(
    connection: &Connection,
    conversation_id: &str,
    page: &Page,
    bounds: Bounds,
) -> Result<Vec<EndedItem>, LedgerError> {
    let through_event = connection
        .query_row(
            THROUGH_EVENT,
            params![conversation_id, bounds.through],
            |row| row.get::<_, Option<u64>>(0),
        )
        .optional()
        .map_err(storage_error)?
        .flatten()
        .unwrap_or(0);
    let ends = Ends {
        connection,
        conversation_id,
        bounds,
        through_event,
    };
    let mut ended = Vec::new();
    for (turn_id, run_id) in &page.turns {
        ended.extend(ends.turn(run_id, turn_id)?);
    }
    let mut runs: BTreeMap<String, OpenWork> = BTreeMap::new();
    for ((item, id), opened) in &page.items {
        let end = match item {
            Item::Tool => ends.tool(id, opened)?,
            Item::Subagent => ends.subagent(id, opened)?,
            Item::Decision => ends.decision(id, opened)?,
            Item::Steer => ends.steer(id, opened)?,
            Item::Linked => ends.linked(id, opened)?,
            Item::UserCommand => ends.user_command(id, opened)?,
            Item::LifecycleChild | Item::LifecycleCommand => {
                if !runs.contains_key(&opened.run_id) {
                    runs.insert(opened.run_id.clone(), work(connection, &opened.run_id, 0)?);
                }
                ends.lifecycle(*item, id, opened, &runs[&opened.run_id])?
            }
        };
        ended.extend(end);
    }
    Ok(ended)
}

struct Ends<'a> {
    connection: &'a Connection,
    conversation_id: &'a str,
    bounds: Bounds,
    through_event: u64,
}

impl Ends<'_> {
    fn after_page(&self, event_cursor: u64) -> Result<Option<u64>, LedgerError> {
        if event_cursor <= self.through_event {
            return Ok(None);
        }
        self.connection
            .query_row(PROJECTION_OF_EVENT, [event_cursor], |row| row.get(0))
            .optional()
            .map_err(storage_error)
    }

    fn turn(&self, run_id: &str, turn_id: &str) -> Result<Option<EndedItem>, LedgerError> {
        if liveness::interrupted_by_restart(self.connection, turn_id)? {
            return Ok(Some(EndedItem::Turn {
                run_id: run_id.into(),
                turn_id: turn_id.into(),
                phase: TurnPhase::Interrupted,
                cause: Some(TurnTerminalCause::GentdRestarted),
                notice: Some(restarted(GENTD_RESTARTED_TURN_NOTICE)),
                end_cursor: None,
            }));
        }
        let Some((cursor, phase, cause)) = self
            .connection
            .query_row(
                TURN_TERMINAL,
                params![self.conversation_id, run_id, turn_id],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(storage_error)?
        else {
            return Ok(None);
        };
        let Some(end_cursor) = self.after_page(cursor)? else {
            return Ok(None);
        };
        Ok(Some(EndedItem::Turn {
            run_id: run_id.into(),
            turn_id: turn_id.into(),
            phase: decode(&phase)?,
            cause: cause.map(|cause| decode(&cause)).transpose()?,
            notice: None,
            end_cursor: Some(end_cursor),
        }))
    }

    fn tool(&self, tool_use_id: &str, opened: &Opened) -> Result<Option<EndedItem>, LedgerError> {
        let Some((cursor, phase)) = self
            .connection
            .query_row(
                LATEST_TOOL,
                params![self.conversation_id, tool_use_id],
                |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(storage_error)?
        else {
            return Ok(None);
        };
        let phase: ToolPhase = decode(&phase)?;
        let open = matches!(
            phase,
            ToolPhase::Started | ToolPhase::WaitingPermission | ToolPhase::Background
        );
        let (phase, notice, end_cursor) = match (open, cursor <= self.bounds.floor) {
            (true, true) => (
                ToolPhase::Failed,
                (phase == ToolPhase::Background).then(|| restarted(GENTD_RESTARTED_COMMAND_NOTICE)),
                None,
            ),
            (true, false) => return Ok(None),
            (false, _) => match self.after_page(cursor)? {
                Some(end_cursor) => (phase, None, Some(end_cursor)),
                None => return Ok(None),
            },
        };
        Ok(Some(EndedItem::Tool {
            run_id: opened.run_id.clone(),
            turn_id: opened.turn_id.clone().unwrap_or_default(),
            tool_use_id: tool_use_id.into(),
            phase,
            notice,
            end_cursor,
        }))
    }

    fn subagent(&self, child_id: &str, opened: &Opened) -> Result<Option<EndedItem>, LedgerError> {
        let latest = self
            .connection
            .query_row(
                SUBAGENT_LATEST,
                params![self.conversation_id, opened.cursor, child_id, opened.run_id],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, u64>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(storage_error)?;
        let end = match latest {
            Some((projection, _, phase)) if !decode::<WorkPhase>(&phase)?.is_live() => (projection
                > self.bounds.through)
                .then(|| decode(&phase).map(|phase| (phase, Some(projection))))
                .transpose()?,
            Some((_, event, _)) => self.stale(event).then_some((WorkPhase::Interrupted, None)),
            None => (opened.epoch < self.bounds.epoch.0).then_some((WorkPhase::Interrupted, None)),
        };
        Ok(end.map(|(phase, end_cursor)| EndedItem::Child {
            run_id: opened.run_id.clone(),
            turn_id: opened.turn_id.clone(),
            child_id: child_id.into(),
            phase,
            end_cursor,
        }))
    }

    fn lifecycle(
        &self,
        item: Item,
        id: &str,
        opened: &Opened,
        work: &OpenWork,
    ) -> Result<Option<EndedItem>, LedgerError> {
        let kind = if item == Item::LifecycleChild {
            WorkKind::Child
        } else {
            WorkKind::Command
        };
        let Some(latest) = work.get(&(kind, id.to_owned())) else {
            return Ok(None);
        };
        let (phase, end_cursor) = if latest.phase.is_live() {
            if !self.stale(latest.at) {
                return Ok(None);
            }
            (WorkPhase::Interrupted, None)
        } else {
            match self.after_page(latest.at)? {
                Some(end_cursor) => (latest.phase.clone(), Some(end_cursor)),
                None => return Ok(None),
            }
        };
        let turn_id = opened.turn_id.clone();
        let run_id = opened.run_id.clone();
        Ok(Some(match kind {
            WorkKind::Child => EndedItem::Child {
                run_id,
                turn_id,
                child_id: id.into(),
                phase,
                end_cursor,
            },
            WorkKind::Command => EndedItem::Command {
                run_id,
                turn_id,
                command_id: id.into(),
                phase,
                end_cursor,
            },
        }))
    }

    fn user_command(
        &self,
        command_id: &str,
        opened: &Opened,
    ) -> Result<Option<EndedItem>, LedgerError> {
        let Some((cursor, phase)) = self
            .connection
            .query_row(
                USER_COMMAND_LATEST,
                params![self.conversation_id, command_id],
                |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(storage_error)?
        else {
            return Ok(None);
        };
        let phase: WorkPhase = decode(&phase)?;
        let (phase, end_cursor) = if phase.is_live() {
            if !self.stale(cursor) {
                return Ok(None);
            }
            (WorkPhase::Interrupted, None)
        } else {
            match self.after_page(cursor)? {
                Some(end_cursor) => (phase, Some(end_cursor)),
                None => return Ok(None),
            }
        };
        Ok(Some(EndedItem::Command {
            run_id: opened.run_id.clone(),
            turn_id: None,
            command_id: command_id.into(),
            phase,
            end_cursor,
        }))
    }

    const fn stale(&self, event_cursor: u64) -> bool {
        event_cursor <= self.bounds.floor
    }
}

pub(super) fn restarted(text: &str) -> EndNotice {
    EndNotice {
        failure_code: AgentChatFailureCode::GentdRestarted,
        text: text.into(),
    }
}

pub(super) fn decode<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, LedgerError> {
    serde_json::from_value(value.into()).map_err(storage_error)
}
