use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatQueuedPromptLedger,
    AgentChatReadLedger, GoalLedger, Ledger,
};
use gent_types::*;

use crate::SqliteLedger;
use crate::sqlite::normalized_session_ledger_tests::prepare;

const CONVERSATION: &str = "conversation-a";

struct Chat {
    ledger: SqliteLedger,
    turn: String,
}

impl Chat {
    fn answered(text: &str) -> Self {
        let ledger = SqliteLedger::in_memory().unwrap();
        let turn = prepare(&ledger);
        let chat = Self { ledger, turn };
        chat.say(text, false);
        chat.phase("completed");
        chat
    }

    fn sql(&self, statement: &str) {
        self.ledger
            .lock()
            .unwrap()
            .execute_batch(statement)
            .unwrap();
    }

    fn say(&self, text: &str, partial: bool) {
        self.ledger
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial) SELECT 'conversation-a', MAX(cursor) + 1, 'answer-' || MAX(cursor), ?1, 'run-a', 'assistantMessage', ?2, ?3 FROM agent_chat_transcript_events",
                rusqlite::params![self.turn, text, partial],
            )
            .unwrap();
    }

    fn phase(&self, phase: &str) {
        self.sql(&format!(
            "UPDATE turns SET phase = '{phase}', host_epoch = 1 WHERE turn_id = '{}'",
            self.turn
        ));
    }

    fn prompt(&mut self, key: &str) {
        self.turn = self
            .ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(key.into()),
                receipt_id: ReceiptId(key.into()),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId(CONVERSATION.into()),
                disposition: AgentChatPromptDisposition::Send,
                text: "next".into(),
                attachment_ids: vec![],
                tool_source_ids: vec![],
            })
            .unwrap()
            .message
            .turn_id;
    }

    fn asks(&self) -> bool {
        self.ledger
            .read_agent_chat_summary(CONVERSATION)
            .unwrap()
            .asks_user
    }

    fn cause(&self) -> Option<TurnTerminalCause> {
        self.ledger
            .read_agent_chat_summary(CONVERSATION)
            .unwrap()
            .last_turn_cause
    }

    fn ended(&self) -> Option<AgentChatTurnEnd> {
        self.ledger
            .read_agent_chat_summary(CONVERSATION)
            .unwrap()
            .last_turn_ended
    }

    fn settle(&self, phase: DurableTurnPhase) {
        let mut connection = self.ledger.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        assert!(
            crate::sqlite::turn_terminal::settle(&transaction, &self.turn, HostEpoch(1), phase)
                .unwrap()
        );
        transaction.commit().unwrap();
    }

    fn stop(&self) {
        self.sql("UPDATE agent_chat_prompt_dispatches SET state = 'started', host_epoch = 1");
        self.ledger
            .stop_agent_chat_conversation(
                &Command {
                    receipt_id: ReceiptId("stop".into()),
                    idempotency_key: "agent-chat-interrupt:stop".into(),
                    host_epoch: HostEpoch(1),
                    kind: "agentChatInterrupt".into(),
                    payload: serde_json::json!({}),
                },
                &AgentChatConversationId(CONVERSATION.into()),
            )
            .unwrap();
    }

    fn deltas(&self) -> u64 {
        self.ledger
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM agent_chat_projection_events WHERE kind = 'summary'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }
}

#[test]
fn only_a_completed_turn_that_ends_in_a_question_asks_the_user() {
    let chat = Chat::answered("Done. Shall I deploy it?");
    assert!(chat.asks());
    let wire = serde_json::to_value(chat.ledger.read_agent_chat_summary(CONVERSATION).unwrap());
    assert_eq!(wire.unwrap()["asksUser"], true);
    for phase in ["active", "interrupted", "failed"] {
        chat.phase(phase);
        assert!(!chat.asks(), "{phase}");
    }
    let silent = Chat::answered("Done.");
    assert!(!silent.asks());
    let wire = serde_json::to_value(silent.ledger.read_agent_chat_summary(CONVERSATION).unwrap());
    assert!(wire.unwrap().get("asksUser").is_none());
}

#[test]
fn a_reply_kept_only_as_streamed_fragments_asks_too() {
    let chat = Chat::answered("Working on it.");
    chat.say("Shall I ", true);
    chat.say("deploy it?", true);
    assert!(chat.asks());
}

#[test]
fn a_waiting_prompt_answers_the_question_and_a_withdrawn_one_does_not() {
    let mut chat = Chat::answered("Shall I deploy it?");
    let before = chat.deltas();
    chat.prompt("waiting");
    assert!(!chat.asks());
    assert!(chat.deltas() > before);
    let before = chat.deltas();
    chat.phase("cancelled");
    assert!(chat.asks());
    assert!(chat.deltas() > before);
    chat.prompt("answered");
    chat.say("Deployed.", false);
    chat.phase("completed");
    assert!(!chat.asks());
}

#[test]
fn a_restored_away_turn_uncovers_the_question_before_it() {
    let mut chat = Chat::answered("Shall I deploy it?");
    chat.prompt("later");
    chat.say("Deployed.", false);
    chat.phase("completed");
    assert!(!chat.asks());
    chat.sql(&format!(
        "INSERT INTO agent_chat_hidden_turns (turn_id, conversation_id) VALUES ('{}', 'conversation-a')",
        chat.turn
    ));
    assert!(chat.asks());
}

#[test]
fn an_answer_recorded_after_its_turn_ended_still_appends_a_summary() {
    let chat = Chat::answered("Done.");
    let before = chat.deltas();
    chat.say("Shall I deploy it?", false);
    assert!(chat.asks());
    assert_eq!(chat.deltas(), before + 1);
}

#[test]
fn an_active_goal_answers_for_the_user_and_a_paused_one_does_not() {
    let chat = Chat::answered("Shall I deploy it?");
    let goal = gent_core::create_goal(
        gent_core::GoalDraft {
            goal_id: "goal".into(),
            conversation_id: AgentChatConversationId(CONVERSATION.into()),
            objective: "Ship".into(),
            token_budget: None,
            accounted_through_ordinal: 0,
        },
        100,
    )
    .unwrap();
    chat.ledger
        .create_goal(None, None, &goal, HostEpoch(1))
        .unwrap();
    assert!(!chat.asks());
    let paused = GoalRecord {
        status: GoalStatus::Paused,
        reason: GoalStatusReason::UserPaused,
        revision: goal.revision + 1,
        active_since: None,
        ..goal.clone()
    };
    chat.ledger
        .replace_goal(&goal, &paused, HostEpoch(1))
        .unwrap();
    assert!(chat.asks());
}

#[test]
fn a_read_costs_the_same_after_a_long_history() {
    let steps = |turns: u64| {
        let chat = Chat::answered("Done.");
        chat.sql(&format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {turns}) INSERT INTO turns (turn_id, conversation_id, run_id, sequence, phase, host_epoch) SELECT 'turn-' || i, 'conversation-a', 'run-a', i + 10, 'completed', 1 FROM n;
             INSERT INTO agent_chat_transcript_events (conversation_id, cursor, event_id, turn_id, run_id, kind, text, is_partial) SELECT 'conversation-a', sequence + 100, turn_id, turn_id, 'run-a', 'assistantMessage', 'Next?', 0 FROM turns WHERE sequence > 10;"
        ));
        assert!(chat.asks());
        let connection = chat.ledger.lock().unwrap();
        [
            super::last_turn("last.run_id, last.turn_id, last.phase").as_str(),
            super::ANSWER,
            super::PROMPTED_SINCE,
        ]
        .map(|query| {
            let statement = connection.prepare_cached(query).unwrap();
            statement.get_status(rusqlite::StatementStatus::VmStep)
        })
    };
    let short = steps(10);
    assert!(short.iter().all(|steps| *steps > 0));
    assert_eq!(short, steps(2_000));
}

#[test]
fn a_turn_ended_without_proof_of_delivery_shows_its_cause_until_the_next_turn() {
    let mut chat = Chat::answered("Done.");
    assert_eq!(chat.cause(), None);
    chat.prompt("lost");
    chat.sql(&format!(
        "UPDATE turns SET host_epoch = 1, phase = 'active' WHERE turn_id = '{0}';
         UPDATE agent_chat_prompt_dispatches SET state = 'unprovable' WHERE message_id = (SELECT message_id FROM conversation_messages WHERE turn_id = '{0}')",
        chat.turn
    ));
    assert_eq!(chat.cause(), None);
    let before = chat.deltas();
    chat.settle(DurableTurnPhase::Failed);
    assert_eq!(chat.cause(), Some(TurnTerminalCause::DeliveryUnprovable));
    assert!(chat.deltas() > before);
    let wire = serde_json::to_value(chat.ledger.read_agent_chat_summary(CONVERSATION).unwrap());
    assert_eq!(wire.unwrap()["lastTurnCause"], "deliveryUnprovable");
    chat.prompt("next");
    assert_eq!(chat.cause(), None);
    let wire = serde_json::to_value(chat.ledger.read_agent_chat_summary(CONVERSATION).unwrap());
    assert!(wire.unwrap().get("lastTurnCause").is_none());
}

#[test]
fn a_turn_cut_by_a_restart_shows_its_cause() {
    let chat = Chat::answered("Working.");
    chat.phase("active");
    assert_eq!(chat.cause(), None);
    chat.sql("UPDATE agent_chat_prompt_dispatches SET state = 'started', host_epoch = 1; UPDATE host_state SET epoch = 2 WHERE singleton = 1");
    assert_eq!(chat.cause(), Some(TurnTerminalCause::GentdRestarted));
    chat.sql("UPDATE turns SET host_epoch = NULL");
    assert_eq!(chat.cause(), Some(TurnTerminalCause::GentdRestarted));
}

#[test]
fn an_interrupted_turn_names_the_provider_unless_the_user_ended_it() {
    let cut = Chat::answered("Working.");
    cut.phase("active");
    cut.settle(DurableTurnPhase::Interrupted);
    assert_eq!(cut.cause(), Some(TurnTerminalCause::ProviderInterrupted));
    let stopped = Chat::answered("Working.");
    stopped.phase("active");
    stopped.stop();
    stopped.settle(DurableTurnPhase::Interrupted);
    assert_eq!(stopped.cause(), None);
    let steered = Chat::answered("Working.");
    steered.phase("active");
    steered.sql(&format!(
        "INSERT INTO receipts (receipt_id, idempotency_key, status, host_epoch, kind, payload_digest) VALUES ('send-now', 'agent-chat-steer-interrupt:{}', 'settled', 1, 'interrupt', 'digest')",
        steered.turn
    ));
    steered.settle(DurableTurnPhase::Interrupted);
    assert_eq!(steered.cause(), Some(TurnTerminalCause::Steered));
}

#[test]
fn a_missing_provider_session_shows_its_cause() {
    let chat = Chat::answered("Working.");
    chat.phase("active");
    chat.sql(&format!(
        "INSERT INTO agent_chat_projection_events (conversation_id, source_event_id, kind, payload) VALUES ('conversation-a', 'session-gone', 'lifecycle', json_object('turnId', '{}', 'lifecycle', json_object('event', json_object('type', 'providerFailure', 'classification', 'sessionUnavailable'))))",
        chat.turn
    ));
    chat.settle(DurableTurnPhase::Failed);
    assert_eq!(
        chat.cause(),
        Some(TurnTerminalCause::ProviderSessionUnavailable)
    );
}

#[test]
fn a_turn_the_user_stopped_before_it_began_has_no_cause() {
    let mut chat = Chat::answered("Done.");
    chat.prompt("waiting");
    chat.ledger
        .interrupt_unstarted_agent_chat_prompt("run-a", None, HostEpoch(1))
        .unwrap();
    assert_eq!(chat.cause(), None);
}

#[test]
fn a_full_disk_is_named_unless_the_user_stopped_first() {
    for (stop, expected) in [(false, Some(TurnTerminalCause::StorageFull)), (true, None)] {
        let chat = Chat::answered("Working.");
        chat.phase("active");
        if stop {
            chat.stop();
        }
        chat.sql("UPDATE agent_chat_prompt_dispatches SET state = 'started', coordinator_id = 'daemon-a', host_epoch = 1");
        let message: String = chat
            .ledger
            .lock()
            .unwrap()
            .query_row(
                "SELECT message_id FROM conversation_messages WHERE turn_id = ?1",
                [&chat.turn],
                |row| row.get(0),
            )
            .unwrap();
        chat.ledger
            .interrupt_agent_chat_prompt_for_storage(&message, "daemon-a", HostEpoch(1))
            .unwrap();
        assert_eq!(chat.cause(), expected);
    }
}

#[test]
fn an_interruption_stored_without_a_cause_still_reads_as_the_users_own() {
    let chat = Chat::answered("Working.");
    chat.phase("active");
    chat.settle(DurableTurnPhase::Interrupted);
    chat.sql("UPDATE conversation_activity_facts SET payload = json_remove(payload, '$.cause', '$.current') WHERE json_extract(payload, '$.type') = 'terminal'");
    assert_eq!(chat.cause(), None);
}

#[test]
fn a_completed_running_or_waiting_last_turn_has_no_ending() {
    let mut chat = Chat::answered("Working.");
    chat.phase("active");
    assert_eq!(chat.ended(), None);
    chat.settle(DurableTurnPhase::Completed);
    assert_eq!(chat.ended(), None);
    let wire = serde_json::to_value(chat.ledger.read_agent_chat_summary(CONVERSATION).unwrap());
    assert!(wire.unwrap().get("lastTurnEnded").is_none());
    chat.phase("interrupted");
    assert_eq!(chat.ended(), Some(AgentChatTurnEnd::Interrupted));
    chat.prompt("waiting");
    assert_eq!(chat.ended(), None);
    chat.phase("cancelled");
    assert_eq!(chat.ended(), Some(AgentChatTurnEnd::Interrupted));
}

#[test]
fn a_turn_the_user_stopped_reads_interrupted_without_a_cause() {
    let chat = Chat::answered("Working.");
    chat.phase("active");
    chat.stop();
    let before = chat.deltas();
    chat.settle(DurableTurnPhase::Interrupted);
    assert!(chat.deltas() > before);
    assert_eq!(chat.ended(), Some(AgentChatTurnEnd::Interrupted));
    assert_eq!(chat.cause(), None);
    let wire = serde_json::to_value(chat.ledger.read_agent_chat_summary(CONVERSATION).unwrap());
    assert_eq!(wire.unwrap()["lastTurnEnded"], "interrupted");
}

#[test]
fn a_turn_cut_by_a_restart_reads_interrupted() {
    let chat = Chat::answered("Working.");
    chat.phase("active");
    chat.sql("UPDATE agent_chat_prompt_dispatches SET state = 'started', host_epoch = 1");
    let before = chat.deltas();
    chat.ledger.close_ingress(HostEpoch(1)).unwrap();
    chat.ledger.fence_and_open(HostEpoch(1)).unwrap();
    assert!(chat.deltas() > before);
    assert_eq!(chat.ended(), Some(AgentChatTurnEnd::Interrupted));
    assert_eq!(chat.cause(), Some(TurnTerminalCause::GentdRestarted));
}

#[test]
fn a_failed_turn_reads_failed() {
    let chat = Chat::answered("Working.");
    chat.phase("active");
    let before = chat.deltas();
    chat.settle(DurableTurnPhase::Failed);
    assert!(chat.deltas() > before);
    assert_eq!(chat.ended(), Some(AgentChatTurnEnd::Failed));
    let wire = serde_json::to_value(chat.ledger.read_agent_chat_summary(CONVERSATION).unwrap());
    assert_eq!(wire.unwrap()["lastTurnEnded"], "failed");
}

#[test]
fn an_interruption_an_older_version_stored_reads_interrupted() {
    let chat = Chat::answered("Working.");
    chat.phase("active");
    chat.settle(DurableTurnPhase::Interrupted);
    chat.sql("UPDATE conversation_activity_facts SET payload = json_remove(payload, '$.cause', '$.current') WHERE json_extract(payload, '$.type') = 'terminal'; UPDATE turns SET host_epoch = NULL");
    assert_eq!(chat.ended(), Some(AgentChatTurnEnd::Interrupted));
    chat.sql("DELETE FROM conversation_activity_facts WHERE json_extract(payload, '$.type') = 'terminal'");
    assert_eq!(chat.ended(), Some(AgentChatTurnEnd::Interrupted));
    assert_eq!(chat.cause(), None);
}
