use gent_ports::{
    AgentChatCheckpointLedger, AgentChatForkLedger, AgentChatProjectionLedger,
    AgentChatPromptLedger, AgentChatSelectionLedger, ConversationActivityLedger,
    ConversationContentReader, ConversationDelegationLedger, ConversationHistoryLedger,
    NormalizedSessionBatchLedger, TranscriptLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatCheckpointFileRestore, AgentChatCheckpointFiles,
    AgentChatCheckpointRestore, AgentChatConversationId, AgentChatEffort, AgentChatFork,
    AgentChatMode, AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, AgentChatSelectionSwitch,
    AgentChatTurnCheckpointCapture, ContextPolicy, ConversationActivityFact,
    NormalizedLifecycleSignal, NormalizedSessionBatch, NormalizedSessionLifecycle,
    NormalizedTranscriptAppend, NormalizedTranscriptKind, ReceiptId, TurnPhase,
};

#[allow(dead_code)]
#[path = "support/delegation.rs"]
mod support;

#[path = "support/restored_recaps.rs"]
mod recaps;

#[path = "support/restored_turn_ends.rs"]
mod turn_ends;

use support::{EPOCH, arm, conversation, end, id, link, prompt_turn, scope, start};

struct Chat {
    ledger: SqliteLedger,
    id: AgentChatConversationId,
    turns: Vec<String>,
}

fn chat(turns: &[&str]) -> Chat {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "main", 1);
    let mut chat = Chat {
        ledger,
        id: AgentChatConversationId(id("main")),
        turns: Vec::new(),
    };
    for text in turns {
        chat.turn(text);
    }
    chat
}

impl Chat {
    fn turn(&mut self, text: &str) -> String {
        self.turn_ending(text, TurnPhase::Ready)
    }

    fn turn_ending(&mut self, text: &str, phase: TurnPhase) -> String {
        let saved = self
            .ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(format!("ask-{text}")),
                receipt_id: ReceiptId(format!("receipt-{text}")),
                host_epoch: EPOCH,
                conversation_id: self.id.clone(),
                disposition: AgentChatPromptDisposition::Send,
                text: format!("ask {text}"),
                attachment_ids: vec![],
                tool_source_ids: vec![],
            })
            .unwrap();
        let turn = saved.message.turn_id;
        self.capture(&turn, AgentChatCheckpointBoundary::TurnStart, text);
        self.ledger
            .append_normalized_transcript(
                &self.id,
                &NormalizedTranscriptAppend {
                    event_id: format!("answer-{text}"),
                    turn_id: turn.clone(),
                    run_id: saved.run_id.0.clone(),
                    kind: NormalizedTranscriptKind::AssistantMessage,
                    text: format!("answer {text}"),
                    is_partial: false,
                },
            )
            .unwrap();
        if saved.run_id.0 == "run-main" {
            start(&self.ledger, "main");
            end(&self.ledger, "main", &turn, phase, None);
        }
        self.capture(&turn, AgentChatCheckpointBoundary::TurnEnd, text);
        self.turns.push(turn);
        saved.message.message_id
    }

    fn tool_output(&self, turn: &str, name: &str) {
        self.ledger
            .append_normalized_session_batch(&NormalizedSessionBatch {
                coordinator_id: "daemon".into(),
                conversation_id: self.id.0.clone(),
                run_id: "run-main".into(),
                turn_id: turn.into(),
                host_epoch: EPOCH,
                lifecycle_event_id: format!("tool-lifecycle-{name}"),
                lifecycle: NormalizedSessionLifecycle::Signal {
                    signal: NormalizedLifecycleSignal::AttentionCleared,
                },
                transcript: None,
                activity_event_id: Some(format!("tool-activity-{name}")),
                activity: Some(ConversationActivityFact::ToolOutput {
                    scope: scope("main", turn, EPOCH.0),
                    tool_use_id: name.into(),
                    text: "done".into(),
                    is_partial: false,
                    source_lifecycle_event_id: None,
                }),
            })
            .unwrap();
    }

    fn capture(&self, turn: &str, boundary: AgentChatCheckpointBoundary, text: &str) {
        self.ledger
            .save_turn_checkpoint(
                &AgentChatTurnCheckpointCapture {
                    checkpoint_id: format!("{}-{text}", boundary.as_str()),
                    host_epoch: EPOCH,
                    conversation_id: self.id.clone(),
                    run_id: AgentChatRunId("run-main".into()),
                    turn_id: Some(turn.to_owned()),
                    boundary,
                    during_turn_id: None,
                    restoring_checkpoint_id: None,
                    changed_files: vec![],
                    changed_files_truncated: false,
                    created_at_unix_ms: u64::try_from(self.turns.len()).unwrap(),
                },
                50,
            )
            .unwrap();
    }

    fn restore(&self, checkpoint: &str) -> AgentChatRunId {
        self.ledger
            .settle_checkpoint_restore(
                &AgentChatCheckpointRestore {
                    request_id: AgentChatRequestId(format!("restore-{checkpoint}")),
                    receipt_id: ReceiptId(format!("restore-{checkpoint}")),
                    host_epoch: EPOCH,
                    conversation_id: self.id.clone(),
                    checkpoint_id: checkpoint.into(),
                    restore_files: false,
                    restore_files_confirmation: None,
                },
                &format!("restore-{checkpoint}"),
                &AgentChatRunId(format!("restored-{checkpoint}")),
                &AgentChatCheckpointFiles::untouched(AgentChatCheckpointFileRestore::NotRequested),
            )
            .unwrap()
            .run_id
            .unwrap()
    }

    fn page(&self, after: u64) -> Vec<gent_types::AgentChatProjectionEvent> {
        self.ledger
            .agent_chat_projection_page(&self.id, after, 100)
            .unwrap()
            .events
    }

    fn projected(&self) -> Vec<String> {
        distinct(self.page(0).iter().filter_map(|event| {
            (event.kind == "transcript")
                .then(|| event.payload["turnId"].as_str())
                .flatten()
        }))
    }

    fn tail(&self) -> Vec<String> {
        let tail = self
            .ledger
            .agent_chat_projection_tail(&self.id, 100, 100)
            .unwrap();
        distinct(
            tail.transcript
                .iter()
                .filter_map(|event| event.payload["turnId"].as_str()),
        )
    }

    fn cursors(&self) -> Vec<String> {
        let mut turns: Vec<String> = self
            .ledger
            .conversation_turn_cursors(&self.id.0, None, 32)
            .unwrap()
            .turns
            .into_iter()
            .map(|turn| turn.turn_id)
            .collect();
        turns.reverse();
        turns
    }

    fn transcript(&self) -> Vec<String> {
        self.ledger
            .normalized_transcript_page(&self.id, 0, 100)
            .unwrap()
            .events
            .into_iter()
            .map(|event| event.text)
            .collect()
    }

    fn history(&self) -> Vec<String> {
        self.ledger
            .conversation_history_page(&self.id.0, None, 100_000)
            .unwrap()
            .entries
            .into_iter()
            .map(|entry| entry.text)
            .collect()
    }

    fn content(&self, conversation: &str) -> Vec<String> {
        let mut texts: Vec<String> = self
            .ledger
            .read_conversation_content(conversation, None, 100)
            .unwrap()
            .entries
            .into_iter()
            .map(|entry| entry.text)
            .collect();
        texts.reverse();
        texts
    }
}

fn distinct<'a>(turns: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for turn in turns {
        if !seen.iter().any(|known| known == turn) {
            seen.push(turn.to_owned());
        }
    }
    seen
}

#[test]
fn every_projection_reader_drops_the_turns_a_restore_hid() {
    let chat = chat(&["one", "two", "three"]);
    chat.restore("turnEnd-one");
    let visible = vec![chat.turns[0].clone()];
    assert_eq!(chat.projected(), visible, "page");
    assert_eq!(chat.tail(), visible, "tail");
    assert_eq!(chat.cursors(), visible, "window");
    assert_eq!(
        chat.ledger
            .projection_window_carry(&chat.id.0, u64::from(u32::MAX))
            .unwrap()
            .last_turn
            .map(|turn| turn.turn_id),
        Some(chat.turns[0].clone()),
        "last turn"
    );
}

#[test]
fn text_readers_drop_the_turns_a_restore_hid() {
    let chat = chat(&["one", "two", "three"]);
    chat.restore("turnEnd-one");
    assert_eq!(chat.transcript(), ["ask one", "answer one"], "transcript");
    assert_eq!(chat.history(), ["ask one", "answer one"], "history");
    assert_eq!(chat.content(&chat.id.0), ["ask one"], "content");
}

#[test]
fn the_activity_page_drops_the_tools_of_hidden_turns_and_pages_past_them() {
    let chat = chat(&["one", "two", "three"]);
    for (name, turn) in [("two", 1), ("three", 2), ("one", 0)] {
        chat.tool_output(&chat.turns[turn], name);
    }
    let tools = |limit: usize| {
        let (mut after, mut found) = (0, Vec::new());
        loop {
            let page = chat
                .ledger
                .read_conversation_activity_page(&chat.id.0, "run-main", after, limit)
                .unwrap();
            found.extend(page.facts.into_iter().filter_map(|fact| match fact {
                ConversationActivityFact::ToolOutput { tool_use_id, .. } => Some(tool_use_id),
                _ => None,
            }));
            match page.next_after_cursor {
                Some(next) => after = next,
                None => return found,
            }
        }
    };
    chat.capture(
        "restore",
        AgentChatCheckpointBoundary::TurnEnd,
        "everything",
    );
    assert_eq!(tools(64), ["two", "three", "one"]);

    chat.restore("turnEnd-one");
    assert_eq!(tools(64), ["one"]);
    assert_eq!(tools(1), ["one"]);

    chat.restore("turnStart-one");
    assert_eq!(tools(64), Vec::<String>::new());

    chat.restore("turnEnd-everything");
    assert_eq!(tools(64), ["two", "three", "one"]);
}

#[test]
fn a_model_switch_and_a_fork_after_a_restore_never_carry_hidden_prompts() {
    let mut chat = chat(&["one", "two", "three"]);
    let run = chat.restore("turnEnd-one");
    chat.ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            account_id: None,
            receipt_id: ReceiptId("switch".into()),
            idempotency_key: "switch".into(),
            host_epoch: EPOCH,
            conversation_id: chat.id.clone(),
            parent_run_id: run,
            run_id: AgentChatRunId("switched".into()),
            selection: AgentChatSelection {
                provider: AgentChatProvider::Claude,
                model: "claude-haiku".into(),
                effort: AgentChatEffort::Low,
                mode: AgentChatMode::Agent,
            },
            context_policy: ContextPolicy::Preserve,
        })
        .unwrap();
    let after = chat.turn("four");
    assert_eq!(chat.content(&chat.id.0), ["ask one", "ask four"]);

    chat.ledger
        .fork_agent_chat_conversation(
            &AgentChatFork {
                request_id: AgentChatRequestId("fork".into()),
                receipt_id: ReceiptId("fork".into()),
                host_epoch: EPOCH,
                source_conversation_id: chat.id.clone(),
                fork_through_message_id: after,
            },
            &AgentChatConversationId("fork".into()),
            &AgentChatRunId("fork-run".into()),
        )
        .unwrap();
    assert_eq!(chat.content("fork"), ["ask one", "ask four"]);
}

#[test]
fn a_follower_learns_the_whole_hidden_set_from_one_live_fact() {
    let chat = chat(&["one", "two", "three"]);
    let seen = chat.page(0).last().unwrap().cursor;
    chat.restore("turnEnd-one");
    let live = chat.page(seen);
    let restored = &live[0].payload["activity"];
    let mut hidden = chat.turns[1..].to_vec();
    hidden.sort();
    assert_eq!(restored["type"], "checkpointRestored");
    assert_eq!(restored["checkpointId"], "turnEnd-one");
    assert_eq!(restored["visibleThroughOrdinal"], 1);
    assert_eq!(restored["hiddenTurnIds"], serde_json::json!(hidden));
    assert_eq!(live[1].kind, "summary");
    assert_eq!(live[1].payload["runId"], restored["runId"]);
}

#[test]
fn a_chat_restored_to_before_its_only_turn_still_reports_the_restore_to_a_reader() {
    let chat = chat(&["one"]);
    chat.restore("turnStart-one");
    assert!(chat.projected().is_empty());
    let restores = chat
        .page(0)
        .into_iter()
        .filter(|event| event.payload["activity"]["type"] == "checkpointRestored")
        .count();
    assert_eq!(restores, 1);
}

#[test]
fn restoring_a_later_checkpoint_brings_its_turns_back() {
    let chat = chat(&["one", "two", "three"]);
    chat.restore("turnEnd-one");
    chat.capture("restore", AgentChatCheckpointBoundary::TurnEnd, "hidden");
    chat.restore("turnEnd-two");
    assert_eq!(chat.projected(), chat.turns[..2]);
    chat.restore("turnEnd-hidden");
    assert_eq!(chat.projected(), chat.turns[..1]);
    chat.restore("turnEnd-three");
    assert_eq!(chat.projected(), chat.turns);
}

#[test]
fn a_restore_keeps_earlier_turns_hidden_when_the_checkpoint_was_taken_after_it() {
    let mut chat = chat(&["one", "two", "three"]);
    chat.restore("turnEnd-one");
    chat.turn("four");
    chat.capture(
        &chat.turns[3],
        AgentChatCheckpointBoundary::TurnEnd,
        "after",
    );
    assert_eq!(
        chat.projected(),
        [chat.turns[0].clone(), chat.turns[3].clone()]
    );
}

#[test]
fn a_restore_forgets_the_wakes_its_hidden_turns_asked_for() {
    let mut chat = chat(&["one"]);
    for child in ["kept", "asked-again"] {
        link(&chat.ledger, "main", child, &chat.turns[0]);
    }
    arm(&chat.ledger, "kept");
    chat.turn("two");
    link(&chat.ledger, "main", "hidden", &chat.turns[1]);
    arm(&chat.ledger, "hidden");
    chat.turn("three");
    arm(&chat.ledger, "asked-again");
    for child in ["kept", "asked-again", "hidden"] {
        let turn = prompt_turn(&chat.ledger, child);
        end(&chat.ledger, child, &turn, TurnPhase::Ready, None);
    }
    let due = |chat: &Chat| {
        let mut children: Vec<String> = chat
            .ledger
            .due_conversation_wakes()
            .unwrap()
            .into_iter()
            .flat_map(|wake| wake.settled)
            .map(|child| child.conversation_id)
            .collect();
        children.sort();
        children
    };
    assert_eq!(due(&chat), [id("asked-again"), id("hidden"), id("kept")]);
    chat.restore("turnStart-two");
    assert_eq!(due(&chat), [id("kept")]);
    chat.restore("turnEnd-three");
    assert_eq!(due(&chat), [id("kept")]);
}
