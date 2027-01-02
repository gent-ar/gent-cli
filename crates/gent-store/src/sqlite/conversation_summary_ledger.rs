use gent_ports::{
    ConversationSummaryLedger, CurrentSummary, LedgerError, SummaryMaterial, SummaryMessage,
    SummaryPoint, SummarySettings, SummarySettlement,
};
use gent_types::{AgentChatSelection, ConversationArtifactKind};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::{CHOSEN_TITLE_PROVIDER, LABEL_TITLE_PROVIDER, latest};
use crate::sqlite::SqliteLedger;
use crate::sqlite::queries::storage_error;

#[cfg(test)]
#[path = "conversation_summary_plan_tests.rs"]
mod plan_tests;
#[path = "conversation_summary_queries.rs"]
mod queries;
use queries::{
    ASSISTANT_MESSAGES, COMPLETED_RUN, DROP_UNDONE_RECAP, FILES, USER_MESSAGES, USER_TURNS,
};

const MAX_MESSAGES: u16 = 200;

impl ConversationSummaryLedger for SqliteLedger {
    fn summary_settings(&self) -> Result<SummarySettings, LedgerError> {
        settings(&*self.read()?)
    }

    fn change_summary_settings(
        &self,
        titles: Option<bool>,
        recaps: Option<bool>,
    ) -> Result<SummarySettings, LedgerError> {
        let connection = self.lock()?;
        connection
            .execute(
                "UPDATE conversation_summary_settings SET titles = COALESCE(?1, titles), recaps = COALESCE(?2, recaps) WHERE singleton = 1",
                params![titles, recaps],
            )
            .map_err(storage_error)?;
        settings(&connection)
    }

    fn summary_material(
        &self,
        conversation_id: &str,
        completed_turn_id: &str,
    ) -> Result<Option<SummaryMaterial>, LedgerError> {
        let connection = self.read()?;
        let Some((run_id, selection)) =
            completed_run(&connection, conversation_id, completed_turn_id)?
        else {
            return Ok(None);
        };
        if crate::sqlite::agent_chat_archive::is_removed(&connection, conversation_id)? {
            return Ok(None);
        }
        let point = point(&connection, conversation_id)?;
        let mut messages = messages(&connection, conversation_id, point, true)?;
        messages.extend(self::messages(&connection, conversation_id, point, false)?);
        messages.sort_by_key(|message| std::cmp::Reverse(message.cursor));
        Ok(Some(SummaryMaterial {
            account_id: crate::sqlite::agent_chat_runs::account(&connection, &run_id)?,
            selection,
            settings: settings(&connection)?,
            title: current(
                &connection,
                conversation_id,
                ConversationArtifactKind::Title,
            )?,
            recap: current(
                &connection,
                conversation_id,
                ConversationArtifactKind::Recap,
            )?,
            point,
            new_user_turns: connection
                .query_row(
                    USER_TURNS,
                    params![conversation_id, point.asked_through],
                    |row| row.get(0),
                )
                .map_err(storage_error)?,
            messages,
        }))
    }

    fn summary_files(
        &self,
        conversation_id: &str,
        turn_ids: &[String],
    ) -> Result<usize, LedgerError> {
        let turns = serde_json::to_string(turn_ids).map_err(storage_error)?;
        self.read()?
            .query_row(FILES, params![conversation_id, turns], |row| row.get(0))
            .map_err(storage_error)
    }

    fn settle_summary(&self, settlement: &SummarySettlement) -> Result<(), LedgerError> {
        let mut connection = self.lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        if !still_describes(&transaction, settlement)? {
            return Ok(());
        }
        let conversation_id = &settlement.conversation_id;
        for artifact in &settlement.artifacts {
            let latest = latest(&transaction, conversation_id, artifact.kind)?
                .map(|latest| latest.artifact_id);
            if latest == artifact.supersedes_artifact_id {
                super::insert(&transaction, artifact)?;
                crate::sqlite::agent_chat_projection_ledger::append_summary(
                    &transaction,
                    conversation_id,
                    &format!("artifact:{}", artifact.artifact_id),
                )?;
            }
        }
        transaction
            .execute(
                "INSERT INTO conversation_summary_points (conversation_id, covered_through, asked_through, turns) VALUES (?1, ?2, ?3, ?4) ON CONFLICT (conversation_id) DO UPDATE SET covered_through = excluded.covered_through, asked_through = excluded.asked_through, turns = excluded.turns",
                params![
                    conversation_id,
                    settlement.next.covered_through,
                    settlement.next.asked_through,
                    settlement.next.turns
                ],
            )
            .map_err(storage_error)?;
        transaction.commit().map_err(storage_error)
    }
}

pub(in crate::sqlite) fn drop_undone_recap(
    transaction: &Transaction<'_>,
    conversation_id: &str,
) -> Result<(), LedgerError> {
    let dropped = transaction
        .execute(DROP_UNDONE_RECAP, [conversation_id])
        .map_err(storage_error)?;
    if dropped > 0 {
        transaction
            .execute(
                "DELETE FROM conversation_summary_points WHERE conversation_id = ?1",
                [conversation_id],
            )
            .map_err(storage_error)?;
    }
    Ok(())
}

fn still_describes(
    connection: &Connection,
    settlement: &SummarySettlement,
) -> Result<bool, LedgerError> {
    let conversation_id = &settlement.conversation_id;
    if !super::listed(connection, conversation_id)?
        || crate::sqlite::agent_chat_archive::is_removed(connection, conversation_id)?
        || point(connection, conversation_id)? != settlement.expected
    {
        return Ok(false);
    }
    let hidden = crate::sqlite::hidden_turns::HiddenTurns::load(connection, conversation_id)?;
    Ok(settlement
        .source_turn_ids
        .iter()
        .all(|turn_id| hidden.shows_turn(turn_id)))
}

fn completed_run(
    connection: &Connection,
    conversation_id: &str,
    turn_id: &str,
) -> Result<Option<(String, AgentChatSelection)>, LedgerError> {
    connection
        .query_row(COMPLETED_RUN, [conversation_id, turn_id], |row| {
            Ok((
                row.get(0)?,
                crate::sqlite::agent_chat_read_ledger::selection_at(row, 1)?,
            ))
        })
        .optional()
        .map_err(storage_error)
}

fn messages(
    connection: &Connection,
    conversation_id: &str,
    point: SummaryPoint,
    from_user: bool,
) -> Result<Vec<SummaryMessage>, LedgerError> {
    connection
        .prepare(if from_user {
            USER_MESSAGES
        } else {
            ASSISTANT_MESSAGES
        })
        .map_err(storage_error)?
        .query_map(
            params![conversation_id, point.covered_through, MAX_MESSAGES],
            |row| {
                Ok(SummaryMessage {
                    cursor: row.get(0)?,
                    turn_id: row.get(1)?,
                    from_user,
                    text: row.get(2)?,
                })
            },
        )
        .map_err(storage_error)?
        .collect::<Result<_, _>>()
        .map_err(storage_error)
}

fn current(
    connection: &Connection,
    conversation_id: &str,
    kind: ConversationArtifactKind,
) -> Result<CurrentSummary, LedgerError> {
    Ok(latest(connection, conversation_id, kind)?
        .map(|latest| CurrentSummary {
            fixed: latest.text.is_some()
                && [CHOSEN_TITLE_PROVIDER, LABEL_TITLE_PROVIDER]
                    .contains(&latest.provider.as_str()),
            latest_artifact_id: Some(latest.artifact_id),
            text: latest.text,
        })
        .unwrap_or_default())
}

fn point(connection: &Connection, conversation_id: &str) -> Result<SummaryPoint, LedgerError> {
    connection
        .query_row(
            "SELECT covered_through, asked_through, turns FROM conversation_summary_points WHERE conversation_id = ?1",
            [conversation_id],
            |row| {
                Ok(SummaryPoint {
                    covered_through: row.get(0)?,
                    asked_through: row.get(1)?,
                    turns: row.get(2)?,
                })
            },
        )
        .optional()
        .map(Option::unwrap_or_default)
        .map_err(storage_error)
}

fn settings(connection: &Connection) -> Result<SummarySettings, LedgerError> {
    connection
        .query_row(
            "SELECT titles, recaps FROM conversation_summary_settings WHERE singleton = 1",
            [],
            |row| {
                Ok(SummarySettings {
                    titles: row.get(0)?,
                    recaps: row.get(1)?,
                })
            },
        )
        .map_err(storage_error)
}
