use gent_ports::LedgerError;
use gent_types::{
    AgentChatConversationGoal, DurableTurnPhase, GoalConversationActivity, GoalDispatchState,
    GoalStatus, GoalTurnObservation, ProviderFailureClassification,
};
use rusqlite::{Connection, params};

use super::super::{
    background_tools::{self, Scope},
    cached_statements::first_row,
    liveness, projection_liveness,
};
use super::storage_error;

struct ObservedRow {
    ordinal: u64,
    message_id: String,
    turn_id: String,
    run_id: String,
    receipt_id: String,
    phase: String,
    dispatch: String,
    origin: Option<gent_types::AgentChatPromptOrigin>,
    held: bool,
    withdrawn: bool,
}

fn observation_query() -> String {
    format!(
        "SELECT o.ordinal, m.message_id, m.turn_id, m.run_id, COALESCE(r.receipt_id, ''), {}, COALESCE({}, 'settled'), te.origin_json, \
         EXISTS (SELECT 1 FROM conversation_activity_facts f WHERE f.conversation_id = m.conversation_id AND +f.run_id = m.run_id AND json_extract(f.payload, '$.type') = 'promptHeld' AND json_extract(f.payload, '$.messageId') = +m.message_id) \
         AND NOT EXISTS (SELECT 1 FROM conversation_activity_facts f WHERE f.conversation_id = m.conversation_id AND +f.run_id = m.run_id AND json_extract(f.payload, '$.type') IN ('promptReleased', 'promptCanceled') AND json_extract(f.payload, '$.messageId') = +m.message_id), \
         EXISTS (SELECT 1 FROM conversation_activity_facts f WHERE f.conversation_id = m.conversation_id AND +f.run_id = m.run_id AND json_extract(f.payload, '$.type') IN ('promptWithdrawn', 'promptCanceled') AND json_extract(f.payload, '$.messageId') = +m.message_id) \
         FROM conversation_message_ordinals o \
         JOIN conversation_messages m ON m.message_id = o.message_id \
         JOIN turns t ON t.turn_id = m.turn_id \
         LEFT JOIN agent_chat_prompt_dispatches d ON d.message_id = m.message_id \
         LEFT JOIN agent_chat_prompt_receipts p ON p.message_id = m.message_id \
         LEFT JOIN receipts r ON r.idempotency_key = p.idempotency_key \
         LEFT JOIN agent_chat_transcript_events te ON te.event_id = 'user:' || m.message_id \
         WHERE o.conversation_id = ?1 AND o.ordinal > ?2 ORDER BY o.ordinal ASC LIMIT ?3",
        liveness::turn_phase("t"),
        liveness::dispatch_state("d")
    )
}

pub(super) fn observe(
    connection: &Connection,
    conversation_id: &str,
    after_ordinal: u64,
) -> Result<Vec<GoalTurnObservation>, LedgerError> {
    let mut statement = connection
        .prepare(&observation_query())
        .map_err(storage_error)?;
    let rows = statement
        .query_map(
            params![
                conversation_id,
                after_ordinal,
                i64::try_from(gent_ports::MAX_GOAL_TURN_OBSERVATIONS).unwrap_or(i64::MAX)
            ],
            |row| {
                Ok(ObservedRow {
                    ordinal: row.get(0)?,
                    message_id: row.get(1)?,
                    turn_id: row.get(2)?,
                    run_id: row.get(3)?,
                    receipt_id: row.get(4)?,
                    phase: row.get(5)?,
                    dispatch: row.get(6)?,
                    origin: super::decode_origin(row.get(7)?)?,
                    held: row.get(8)?,
                    withdrawn: row.get(9)?,
                })
            },
        )
        .map_err(storage_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error)?;
    rows.into_iter()
        .map(|row| {
            let phase = parse_phase(&row.phase)?;
            let (tokens, called_tool, failure) = if phase.is_terminal() {
                usage(connection, conversation_id, &row.run_id, &row.turn_id)?
            } else {
                (0, false, None)
            };
            Ok(GoalTurnObservation {
                ordinal: row.ordinal,
                continuation_of: row
                    .origin
                    .as_ref()
                    .and_then(|origin| origin.goal_id())
                    .map(str::to_owned),
                message_id: row.message_id,
                turn_id: row.turn_id,
                run_id: row.run_id,
                receipt_id: row.receipt_id,
                phase,
                dispatch: parse_dispatch(&row.dispatch),
                held: row.held,
                withdrawn: row.withdrawn,
                tokens,
                called_tool,
                failure,
            })
        })
        .collect()
}

pub(in crate::sqlite) fn summary(
    connection: &Connection,
    conversation_id: &str,
) -> Result<Option<AgentChatConversationGoal>, LedgerError> {
    let Some(goal) = super::current(connection, conversation_id)?
        .filter(|goal| goal.status != GoalStatus::Cleared)
    else {
        return Ok(None);
    };
    let waits_for_command = goal.status == GoalStatus::Active
        && goal.turns_without_progress > 0
        && !liveness::conversation_has_open_turn(connection, conversation_id)?
        && gent_core::waits_for_command(&goal, activity(connection, conversation_id)?);
    Ok(Some(AgentChatConversationGoal {
        status: goal.status,
        note: goal.note,
        waits_for_command,
    }))
}

pub(super) fn activity(
    connection: &Connection,
    conversation_id: &str,
) -> Result<GoalConversationActivity, LedgerError> {
    let holds = |query: &str| {
        first_row(connection, query, [conversation_id], |row| {
            row.get::<_, bool>(0)
        })
        .map(Option::unwrap_or_default)
    };
    if projection_liveness::live_turn(connection, conversation_id)?.is_some()
        || background_tools::any_child_open(connection, conversation_id)?
        || holds(&other_chats_working())?
    {
        return Ok(GoalConversationActivity::Working);
    }
    if let Some(ended_at_unix_seconds) =
        first_row(connection, &unanswered_end(), [conversation_id], |row| {
            row.get(0)
        })?
    {
        return Ok(GoalConversationActivity::AwaitingAnswer {
            ended_at_unix_seconds,
        });
    }
    let waits = background_tools::any_open(connection, &Scope::Conversation(conversation_id))?
        && holds(&last_turn_only_waited())?;
    Ok(if waits {
        GoalConversationActivity::AwaitingCommand
    } else {
        GoalConversationActivity::Quiet
    })
}

pub(in crate::sqlite) fn other_chats_working() -> String {
    format!(
        "SELECT {} \
         OR EXISTS(SELECT 1 FROM agent_chat_conversation_links child WHERE child.parent_conversation_id = ?1 AND {}) \
         OR EXISTS(SELECT 1 FROM runs r CROSS JOIN conversation_activity_facts sent INDEXED BY conversation_activity_facts_by_type ON sent.conversation_id = r.conversation_id AND sent.run_id = r.run_id AND json_extract(sent.payload, '$.type') = 'conversationMessageSent' WHERE r.conversation_id = ?1 AND {})",
        liveness::awaits_wake("?1"),
        liveness::working("child.child_conversation_id"),
        liveness::has_open_turn("json_extract(sent.payload, '$.targetConversationId')")
    )
}

pub(in crate::sqlite) fn last_turn_only_waited() -> String {
    format!(
        "SELECT NOT EXISTS(SELECT 1 FROM conversation_activity_facts call WHERE call.conversation_id = ?1 AND call.run_id = last.run_id AND json_extract(call.payload, '$.turnId') = +last.turn_id AND json_extract(call.payload, '$.type') = 'toolActivity') {}",
        last_turn()
    )
}

pub(in crate::sqlite) fn unanswered_end() -> String {
    format!(
        "SELECT coalesce(recorded_at_unix_ms, 0) / 1000 FROM ({} \
         UNION ALL SELECT child.cursor, child.recorded_at_unix_ms FROM runs r CROSS JOIN conversation_activity_facts child ON child.conversation_id = r.conversation_id AND child.run_id = r.run_id AND child.cursor = (SELECT phase.cursor FROM conversation_activity_facts phase INDEXED BY conversation_activity_facts_by_type WHERE phase.conversation_id = r.conversation_id AND phase.run_id = r.run_id AND json_extract(phase.payload, '$.type') = 'workPhase' AND phase.cursor > (SELECT epoch_floor FROM host_state WHERE singleton = 1) AND json_extract(phase.payload, '$.kind') = 'subagent' AND json_extract(phase.payload, '$.phase') IN ('done', 'failed', 'interrupted') ORDER BY phase.cursor DESC LIMIT 1) WHERE r.conversation_id = ?1) \
         WHERE cursor > coalesce((SELECT (SELECT MIN(own.cursor) FROM conversation_activity_facts own INDEXED BY conversation_activity_facts_by_turn_type WHERE own.conversation_id = ?1 AND own.run_id = last.run_id AND json_extract(own.payload, '$.turnId') = +last.turn_id) {}), 0) \
         ORDER BY cursor DESC LIMIT 1",
        background_tools::ENDED,
        last_turn()
    )
}

fn last_turn() -> String {
    format!(
        "FROM runs r CROSS JOIN turns last ON last.turn_id = (SELECT t.turn_id FROM turns t WHERE t.run_id = r.run_id AND t.phase = 'completed' AND NOT {} ORDER BY t.sequence DESC LIMIT 1) WHERE r.conversation_id = ?1 ORDER BY last.rowid DESC LIMIT 1",
        liveness::JOINED_ANOTHER_TURN
    )
}

fn usage(
    connection: &Connection,
    conversation_id: &str,
    run_id: &str,
    turn_id: &str,
) -> Result<(u64, bool, Option<ProviderFailureClassification>), LedgerError> {
    let (tokens, called_tool) = connection
        .query_row(
            "SELECT \
             COALESCE(SUM(CASE WHEN json_extract(payload, '$.type') = 'tokenUsage' THEN json_extract(payload, '$.usage.inputTokens') + json_extract(payload, '$.usage.outputTokens') + json_extract(payload, '$.usage.cacheReadTokens') + json_extract(payload, '$.usage.cacheCreationTokens') END), 0), \
             COALESCE(MAX(json_extract(payload, '$.type') = 'toolActivity'), 0) \
             FROM conversation_activity_facts WHERE conversation_id = ?1 AND run_id = ?2 AND json_extract(payload, '$.turnId') = ?3",
            params![conversation_id, run_id, turn_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?)),
        )
        .map_err(storage_error)?;
    let failure = connection
        .query_row(
            "SELECT MAX(json_extract(payload, '$.lifecycle.event.classification')) FROM agent_chat_projection_events WHERE conversation_id = ?1 AND kind = 'lifecycle' AND json_extract(payload, '$.turnId') = ?2 AND json_extract(payload, '$.lifecycle.event.type') = 'providerFailure'",
            params![conversation_id, turn_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .map_err(storage_error)?;
    Ok((
        u64::try_from(tokens).unwrap_or_default(),
        called_tool,
        failure.as_deref().map(parse_failure),
    ))
}

fn parse_phase(value: &str) -> Result<DurableTurnPhase, LedgerError> {
    serde_json::from_value(serde_json::Value::String(value.into()))
        .map_err(|_| LedgerError::Invariant("stored turn phase is invalid".into()))
}

fn parse_dispatch(value: &str) -> GoalDispatchState {
    match value {
        "awaiting_readiness" | "provisioning" => GoalDispatchState::AwaitingReadiness,
        "pending" => GoalDispatchState::Pending,
        "claimed" | "launching" | "started" => GoalDispatchState::InFlight,
        "unprovable" => GoalDispatchState::Unprovable,
        _ => GoalDispatchState::Settled,
    }
}

fn parse_failure(value: &str) -> ProviderFailureClassification {
    serde_json::from_value(serde_json::Value::String(value.into()))
        .unwrap_or(ProviderFailureClassification::Provider)
}

#[cfg(test)]
#[path = "goal_turns_plan_tests.rs"]
mod plan_tests;
