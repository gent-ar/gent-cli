use gent_ports::LedgerError;
use gent_types::{DecisionOutcome, EndedItem, SteerEndOutcome};
use rusqlite::{OptionalExtension, params};

use super::super::super::queries::storage_error;
use super::super::super::{conversations::decode_phase, liveness};
use super::super::page::Opened;
use super::{Ends, decode};

const DECISION_SETTLED: &str = "SELECT cursor, json_extract(payload, '$.outcome') FROM conversation_activity_facts WHERE conversation_id = ?1 AND run_id = ?2 AND json_extract(payload, '$.turnId') = ?3 AND json_extract(payload, '$.type') = 'decisionSettled' AND json_extract(payload, '$.decisionId') = ?4 LIMIT 1";

impl Ends<'_> {
    pub(super) fn decision(
        &self,
        decision_id: &str,
        opened: &Opened,
    ) -> Result<Option<EndedItem>, LedgerError> {
        let turn_id = opened.turn_id.clone().unwrap_or_default();
        let settled = self
            .connection
            .query_row(
                DECISION_SETTLED,
                params![self.conversation_id, opened.run_id, turn_id, decision_id],
                |row| Ok((row.get::<_, u64>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .optional()
            .map_err(storage_error)?;
        let (outcome, end_cursor) = match settled {
            Some((cursor, outcome)) => match self.after_page(cursor)? {
                Some(end_cursor) => (
                    outcome
                        .map(|outcome| decode(&outcome))
                        .transpose()?
                        .unwrap_or(DecisionOutcome::Cancelled),
                    Some(end_cursor),
                ),
                None => return Ok(None),
            },
            None if self.decision_pending(decision_id, &opened.run_id)? => return Ok(None),
            None => (DecisionOutcome::Cancelled, None),
        };
        Ok(Some(EndedItem::Decision {
            run_id: opened.run_id.clone(),
            turn_id,
            decision_id: decision_id.into(),
            outcome,
            end_cursor,
        }))
    }

    fn decision_pending(&self, decision_id: &str, run_id: &str) -> Result<bool, LedgerError> {
        self.connection
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM pending_provider_permissions p WHERE p.conversation_id = ?1 AND p.run_id = ?2 AND p.decision_id = ?3 AND {})",
                    liveness::permission_live("p")
                ),
                params![self.conversation_id, run_id, decision_id],
                |row| row.get(0),
            )
            .map_err(storage_error)
    }

    pub(super) fn steer(
        &self,
        message_id: &str,
        opened: &Opened,
    ) -> Result<Option<EndedItem>, LedgerError> {
        let state = self
            .connection
            .query_row(
                "SELECT d.state, d.host_epoch, s.state FROM agent_chat_prompt_dispatches d LEFT JOIN agent_chat_steer_targets s ON s.message_id = d.message_id WHERE d.message_id = ?1",
                [message_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<u64>>(1)?, row.get::<_, Option<String>>(2)?)),
            )
            .optional()
            .map_err(storage_error)?;
        let Some((dispatch, epoch, target)) = state else {
            return Ok(None);
        };
        let earlier = epoch.is_some_and(|epoch| epoch < self.bounds.epoch.0);
        let outcome = match (dispatch.as_str(), target.as_deref()) {
            ("claimed", _) if earlier => SteerEndOutcome::Requeued,
            ("launching" | "started", Some("claimed" | "requested")) if earlier => {
                SteerEndOutcome::Rejected
            }
            ("pending" | "awaiting_readiness", None) if opened.epoch < self.bounds.epoch.0 => {
                SteerEndOutcome::Requeued
            }
            _ => return Ok(None),
        };
        Ok(Some(EndedItem::Steer {
            run_id: opened.run_id.clone(),
            turn_id: opened.turn_id.clone().unwrap_or_default(),
            message_id: message_id.into(),
            receipt_id: opened.receipt_id.clone().unwrap_or_default(),
            outcome,
            reason: (outcome == SteerEndOutcome::Rejected).then(|| "deliveryUnprovable".into()),
        }))
    }

    pub(super) fn linked(
        &self,
        child: &str,
        opened: &Opened,
    ) -> Result<Option<EndedItem>, LedgerError> {
        if !opened.phase.as_deref().is_some_and(|phase| {
            matches!(phase, "active" | "waitingPermission" | "waitingQuestion")
        }) {
            return Ok(None);
        }
        let reported = self
            .connection
            .query_row(
                super::super::super::linked_conversation_state::REPORTED,
                params![self.conversation_id, child],
                |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(storage_error)?;
        if let Some((_, phase)) = reported.filter(|(cursor, _)| *cursor > self.bounds.through) {
            let phase = decode_phase(&phase).map_err(storage_error)?;
            return Ok(phase.is_terminal().then(|| EndedItem::LinkedConversation {
                child_conversation_id: child.into(),
                phase,
            }));
        }
        let derived = self
            .connection
            .query_row(
                &format!(
                    "SELECT {} FROM turns t WHERE t.conversation_id = ?1 ORDER BY t.rowid DESC LIMIT 1",
                    liveness::turn_phase("t")
                ),
                [child],
                |row| decode_phase(&row.get::<_, String>(0)?),
            )
            .optional()
            .map_err(storage_error)?;
        Ok(derived
            .filter(|phase| phase.is_terminal())
            .map(|phase| EndedItem::LinkedConversation {
                child_conversation_id: child.into(),
                phase,
            }))
    }
}
