use std::sync::{Arc, Mutex};

use gent_ports::{
    AgentChatArchiveLedger, AgentChatPromptLedger, AgentChatWorkspaceLedger,
    ConversationArtifactLedger, ConversationSummaryRunner, PortError, SummaryText,
    TranscriptLedger,
};
use gent_runtime::conversation_summary_scheduler::{ConversationSummaryScheduler, summary_model};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId,
    AgentChatRunId, AgentChatSelection, ConversationArtifactKind, ConversationArtifactStatus,
    HostEpoch, NormalizedTranscriptAppend, NormalizedTranscriptKind, ReceiptId, WorkspaceRecord,
};

#[derive(Clone, Default)]
struct Writer {
    failing: Arc<Mutex<bool>>,
    asked: Arc<Mutex<Vec<&'static str>>>,
    written: Arc<Mutex<usize>>,
    renames: Arc<Mutex<Option<SqliteLedger>>>,
    models: Arc<Mutex<Vec<String>>>,
}

impl ConversationSummaryRunner for Writer {
    fn run_summary(
        &self,
        _: &str,
        _: Option<&str>,
        model: &str,
        prompt: &str,
    ) -> Result<SummaryText, PortError> {
        self.models.lock().unwrap().push(model.into());
        let mut asked = self.asked.lock().unwrap();
        asked.push(if prompt.contains("empty `title`") {
            "recap"
        } else {
            "title"
        });
        if *self.failing.lock().unwrap() {
            return Err(PortError::Provider("no answer".into()));
        }
        if let Some(ledger) = self.renames.lock().unwrap().take() {
            ledger
                .rename_agent_chat_conversation(
                    &ReceiptId("rename".into()),
                    HostEpoch(1),
                    &AgentChatConversationId("chat".into()),
                    Some("Chosen by the user"),
                )
                .unwrap();
        }
        let mut written = self.written.lock().unwrap();
        *written += 1;
        Ok(format!(r#"{{"title":"Title {written}","recap":"Recap {written}"}}"#).into())
    }
}

struct Chat {
    ledger: SqliteLedger,
    scheduler: ConversationSummaryScheduler<SqliteLedger, Writer>,
    writer: Writer,
    turns: usize,
}

impl Chat {
    fn new() -> Self {
        let ledger = SqliteLedger::in_memory().unwrap();
        ledger
            .create_agent_chat_conversation_in_workspace(
                &AgentChatConversationCreate {
                    receipt_id: ReceiptId("create".into()),
                    idempotency_key: "create".into(),
                    host_epoch: HostEpoch(1),
                    conversation_id: AgentChatConversationId("chat".into()),
                    run_id: AgentChatRunId("run".into()),
                    selection: AgentChatSelection {
                        provider: AgentChatProvider::Claude,
                        model: "opus[1m]".into(),
                        effort: AgentChatEffort::Medium,
                        mode: AgentChatMode::Agent,
                    },
                },
                &WorkspaceRecord {
                    workspace_id: "workspace".into(),
                    canonical_path: "/workspace".into(),
                },
            )
            .unwrap();
        let writer = Writer::default();
        Self {
            scheduler: ConversationSummaryScheduler::new(ledger.clone(), writer.clone()),
            ledger,
            writer,
            turns: 0,
        }
    }

    fn answer(&mut self) {
        self.turns += 1;
        let saved = self
            .ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(format!("ask-{}", self.turns)),
                receipt_id: ReceiptId(format!("ask-{}", self.turns)),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId("chat".into()),
                disposition: AgentChatPromptDisposition::Queue,
                text: format!("ask {}", self.turns),
                attachment_ids: vec![],
                tool_source_ids: vec![],
            })
            .unwrap();
        self.ledger
            .append_normalized_transcript(
                &AgentChatConversationId("chat".into()),
                &NormalizedTranscriptAppend {
                    event_id: format!("event-{}", self.turns),
                    turn_id: saved.message.turn_id,
                    run_id: saved.run_id.0,
                    kind: NormalizedTranscriptKind::AssistantMessage,
                    text: format!("answer {}", self.turns),
                    is_partial: false,
                },
            )
            .unwrap();
    }

    fn settle(&mut self) -> Vec<&'static str> {
        self.answer();
        let _ = self.scheduler.schedule("chat");
        std::mem::take(&mut *self.writer.asked.lock().unwrap())
    }

    fn fail(&self, failing: bool) {
        *self.writer.failing.lock().unwrap() = failing;
    }

    fn shown(&self, kind: ConversationArtifactKind) -> Option<String> {
        self.ledger
            .list_conversation_artifacts("chat")
            .unwrap()
            .into_iter()
            .rfind(|artifact| {
                artifact.kind == kind && artifact.status == ConversationArtifactStatus::Completed
            })
            .and_then(|artifact| artifact.text)
    }
}

#[test]
fn a_chat_is_titled_after_its_first_turn_and_recapped_every_six() {
    let mut chat = Chat::new();
    let asked = (0..12).map(|_| chat.settle()).collect::<Vec<_>>();
    let nothing: Vec<&str> = Vec::new();
    for (turn, asked) in asked.iter().enumerate() {
        let expected = match turn + 1 {
            1 => vec!["title"],
            6 | 12 => vec!["recap"],
            _ => nothing.clone(),
        };
        assert_eq!(asked, &expected, "turn {}", turn + 1);
    }
    assert!(chat.shown(ConversationArtifactKind::Title).is_some());
    assert!(chat.shown(ConversationArtifactKind::Recap).is_some());
}

#[test]
fn a_recap_whose_turn_was_never_summarized_comes_with_the_next_turn() {
    let mut chat = Chat::new();
    for _ in 0..5 {
        chat.settle();
    }
    chat.answer();
    assert_eq!(chat.settle(), ["recap"]);
    assert!(chat.settle().is_empty());
}

#[test]
fn a_failed_recap_waits_for_more_turns_and_leaves_the_previous_one_in_place() {
    let mut chat = Chat::new();
    for _ in 0..6 {
        chat.settle();
    }
    let first = chat.shown(ConversationArtifactKind::Recap).unwrap();
    for _ in 0..5 {
        chat.settle();
    }
    chat.fail(true);
    assert_eq!(chat.settle(), ["recap"]);
    assert_eq!(
        chat.shown(ConversationArtifactKind::Recap),
        Some(first.clone())
    );
    assert!(chat.settle().is_empty());
    assert!(chat.settle().is_empty());
    assert_eq!(chat.settle(), ["recap"]);
    chat.fail(false);
    assert!(chat.settle().is_empty());
    assert!(chat.settle().is_empty());
    assert_eq!(chat.settle(), ["recap"]);
    assert_ne!(chat.shown(ConversationArtifactKind::Recap), Some(first));
}

#[test]
fn a_title_that_comes_late_does_not_replace_the_one_the_user_chose_meanwhile() {
    let mut chat = Chat::new();
    *chat.writer.renames.lock().unwrap() = Some(chat.ledger.clone());
    chat.settle();
    assert_eq!(
        chat.shown(ConversationArtifactKind::Title).as_deref(),
        Some("Chosen by the user")
    );
}

#[test]
fn titles_and_recaps_use_the_smallest_model_of_the_provider() {
    let mut chat = Chat::new();
    for _ in 0..6 {
        chat.settle();
    }
    assert_eq!(*chat.writer.models.lock().unwrap(), ["haiku", "haiku"]);
    let selection = |provider, model: &str| AgentChatSelection {
        provider,
        model: model.into(),
        effort: AgentChatEffort::High,
        mode: AgentChatMode::Agent,
    };
    assert_eq!(
        [
            summary_model(&selection(AgentChatProvider::Codex, "gpt-6.3-astra")),
            summary_model(&selection(AgentChatProvider::Claurst, "local-model")),
        ],
        ["gpt-6-luna", "local-model"]
    );
}
