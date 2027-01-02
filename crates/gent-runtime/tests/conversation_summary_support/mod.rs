use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

use gent_ports::{
    AgentChatArchiveLedger, AgentChatPromptLedger, AgentChatWorkspaceLedger,
    ConversationArtifactLedger, ConversationSummaryLedger, ConversationSummaryRunner, PortError,
    SummarySettings, SummaryText, TranscriptLedger,
};
use gent_runtime::conversation_summary_scheduler::{CompletedTurn, ConversationSummaryScheduler};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptOrigin, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, AgentChatSelection, ConversationArtifactKind,
    ConversationArtifactStatus, HostEpoch, NormalizedTranscriptAppend, NormalizedTranscriptKind,
    ReceiptId, WorkspaceRecord,
};

pub const CHAT: &str = "chat";
pub const EPOCH: HostEpoch = HostEpoch(1);

fn chat_id() -> AgentChatConversationId {
    AgentChatConversationId(CHAT.into())
}

#[derive(Default)]
struct Written {
    prompts: Vec<String>,
    models: BTreeSet<String>,
    answer: Option<String>,
    renames: Option<SqliteLedger>,
}

#[derive(Clone, Default)]
pub struct Writer(Arc<Mutex<Written>>);

impl Writer {
    pub fn answer(&self, answer: &str) {
        self.0.lock().unwrap().answer = Some(answer.into());
    }

    pub fn recover(&self) {
        self.0.lock().unwrap().answer = None;
    }

    pub fn rename_meanwhile(&self, ledger: &SqliteLedger) {
        self.0.lock().unwrap().renames = Some(ledger.clone());
    }

    pub fn models(&self) -> BTreeSet<String> {
        self.0.lock().unwrap().models.clone()
    }
}

impl ConversationSummaryRunner for Writer {
    fn run_summary(
        &self,
        _: &str,
        _: Option<&str>,
        model: &str,
        prompt: &str,
    ) -> Result<SummaryText, PortError> {
        let mut written = self.0.lock().unwrap();
        written.models.insert(model.into());
        written.prompts.push(prompt.into());
        if let Some(ledger) = written.renames.take() {
            ledger
                .rename_agent_chat_conversation(
                    &ReceiptId("meanwhile".into()),
                    EPOCH,
                    &chat_id(),
                    Some("Chosen meanwhile"),
                )
                .unwrap();
        }
        let count = written.prompts.len();
        Ok(written
            .answer
            .clone()
            .unwrap_or_else(|| format!(r#"{{"title":"Title {count}","recap":"Recap {count}"}}"#))
            .into())
    }
}

pub struct Chat {
    pub ledger: SqliteLedger,
    pub scheduler: ConversationSummaryScheduler<SqliteLedger>,
    pub writer: Writer,
    said: usize,
}

impl Chat {
    pub fn new() -> Self {
        Self::placed(false)
    }

    pub fn temporary() -> Self {
        Self::placed(true)
    }

    fn placed(temporary: bool) -> Self {
        let ledger = SqliteLedger::in_memory().unwrap();
        ledger
            .create_agent_chat_conversation_placed(
                &AgentChatConversationCreate {
                    receipt_id: ReceiptId("create".into()),
                    idempotency_key: "create".into(),
                    host_epoch: EPOCH,
                    conversation_id: chat_id(),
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
                None,
                None,
                temporary,
            )
            .unwrap();
        Self {
            scheduler: ConversationSummaryScheduler::new(ledger.clone()),
            ledger,
            writer: Writer::default(),
            said: 0,
        }
    }

    pub fn turn(&mut self, ask: &str, answer: &str) -> Vec<String> {
        let turn = self.say(ask, answer);
        self.complete(&turn)
    }

    pub fn say(&mut self, ask: &str, answer: &str) -> String {
        self.say_from(
            &AgentChatPromptOrigin::User {
                client_request_id: None,
            },
            ask,
            answer,
        )
    }

    pub fn say_from(&mut self, origin: &AgentChatPromptOrigin, ask: &str, answer: &str) -> String {
        self.said += 1;
        let saved = self
            .ledger
            .save_agent_chat_prompt_with_origin(
                &AgentChatPromptCreate {
                    request_id: AgentChatRequestId(format!("ask-{}", self.said)),
                    receipt_id: ReceiptId(format!("ask-{}", self.said)),
                    host_epoch: EPOCH,
                    conversation_id: chat_id(),
                    disposition: AgentChatPromptDisposition::Queue,
                    text: ask.into(),
                    attachment_ids: vec![],
                    tool_source_ids: vec![],
                },
                origin,
            )
            .unwrap();
        let turn_id = saved.message.turn_id;
        self.ledger
            .append_normalized_transcript(
                &chat_id(),
                &NormalizedTranscriptAppend {
                    event_id: format!("answer-{}", self.said),
                    turn_id: turn_id.clone(),
                    run_id: saved.run_id.0,
                    kind: NormalizedTranscriptKind::AssistantMessage,
                    text: answer.into(),
                    is_partial: false,
                },
            )
            .unwrap();
        turn_id
    }

    pub fn complete(&self, turn_id: &str) -> Vec<String> {
        let before = self.prompts().len();
        let _ = self.scheduler.update(
            &CompletedTurn {
                conversation_id: CHAT.into(),
                turn_id: turn_id.into(),
            },
            &self.writer,
        );
        self.prompts()[before..]
            .iter()
            .map(|prompt| {
                ["title", "recap"]
                    .into_iter()
                    .filter(|kind| prompt.contains(&format!("\"{kind}\": ")))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    pub fn prompts(&self) -> Vec<String> {
        self.writer.0.lock().unwrap().prompts.clone()
    }

    pub fn rename(&self, title: Option<&str>) {
        self.ledger
            .rename_agent_chat_conversation(
                &ReceiptId(format!("rename-{title:?}")),
                EPOCH,
                &chat_id(),
                title,
            )
            .unwrap();
    }

    pub fn switch(&self, titles: Option<bool>, recaps: Option<bool>) -> SummarySettings {
        self.ledger.change_summary_settings(titles, recaps).unwrap()
    }

    pub fn shown(&self, kind: ConversationArtifactKind) -> Option<String> {
        self.ledger
            .list_conversation_artifacts(CHAT)
            .unwrap()
            .into_iter()
            .rfind(|artifact| {
                artifact.kind == kind && artifact.status == ConversationArtifactStatus::Completed
            })
            .and_then(|artifact| artifact.text)
    }
}
