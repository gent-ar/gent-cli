use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use gent_drivers::{
    interrupt::{ProcessTreeControl, ProcessTreeError, ProcessTreeSignal},
    supervisor::{ProcessLauncher, ProviderLaunch, ProviderProcess, SupervisorError},
};
use gent_ports::{
    AgentChatPromptLedger, AgentChatWorkspaceLedger, ConversationArtifactLedger,
    ConversationSummaryRunner, PortError, PublicProviderResolver, PublicProviderRunError,
    SummaryText, TranscriptLedger,
};
use gent_runtime::conversation_summary_scheduler::{CompletedTurn, ConversationSummaryScheduler};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId,
    AgentChatRunId, AgentChatSelection, HostEpoch, NormalizedTranscriptAppend,
    NormalizedTranscriptKind, ReceiptId, RunVersionLock, WorkspaceRecord,
};
use serde_json::{Value, json};

use super::CodexSummaryRunner;
use crate::text_only_run::{Requester, TextOnlyRun};

#[derive(Debug, Default)]
pub(crate) struct Wire {
    output: VecDeque<Vec<u8>>,
    received: Vec<Value>,
    pub(crate) turn: Vec<Value>,
    signals: usize,
    directory: Option<PathBuf>,
}

#[derive(Clone, Default, Debug)]
pub(crate) struct Codex(pub(crate) Arc<Mutex<Wire>>);

impl ProcessTreeControl for Codex {
    fn signal_tree(&self, _: ProcessTreeSignal) -> Result<(), ProcessTreeError> {
        self.0.lock().unwrap().signals += 1;
        Ok(())
    }
}

impl ProviderProcess for Codex {
    fn write_frame(&self, frame: &[u8]) -> Result<(), ProcessTreeError> {
        let frame: Value = serde_json::from_slice(frame).unwrap();
        let mut wire = self.0.lock().unwrap();
        let mut replies = match frame["method"].as_str() {
            Some("initialize") => vec![json!({"id": frame["id"], "result": {}})],
            Some("config/read") => vec![
                json!({"id": frame["id"], "result": {"config": {"mcp_servers": {"files": {}}}}}),
            ],
            Some("thread/start") => {
                vec![json!({"id": frame["id"], "result": {"thread": {"id": "thread"}}})]
            }
            Some("turn/start") => {
                let mut replies =
                    vec![json!({"id": frame["id"], "result": {"turn": {"id": "turn"}}})];
                replies.append(&mut wire.turn);
                replies
            }
            _ => Vec::new(),
        };
        for reply in &mut replies {
            wire.output.push_back(format!("{reply}\n").into_bytes());
        }
        wire.received.push(frame);
        Ok(())
    }

    fn close_stdin(&self) -> Result<(), ProcessTreeError> {
        Ok(())
    }

    fn next_stdout_chunk(&self) -> Result<Option<Vec<u8>>, ProcessTreeError> {
        Ok(self.0.lock().unwrap().output.pop_front())
    }
}

impl ProcessLauncher for Codex {
    type Process = Self;

    fn launch(&self, launch: &ProviderLaunch) -> Result<Self, SupervisorError> {
        self.0.lock().unwrap().directory = launch.workspace_root.clone();
        Ok(self.clone())
    }
}

struct Resolver(RunVersionLock);

impl PublicProviderResolver for Resolver {
    fn resolve(&self, _: &str) -> Result<RunVersionLock, PublicProviderRunError> {
        Ok(self.0.clone())
    }
}

fn runner(codex: &Codex, root: &Path) -> CodexSummaryRunner<Codex> {
    let executable = root.join("codex");
    std::fs::write(&executable, "fake codex").unwrap();
    let lock = gent_drivers::lock::capture("codex", &executable, "0.170.0", "text").unwrap();
    CodexSummaryRunner::new(
        codex.clone(),
        Arc::new(Resolver(lock)),
        root.join("workspace"),
        None,
    )
}

fn run(
    codex: &Codex,
    turn: Vec<Value>,
    requester: Option<Requester>,
) -> Result<SummaryText, PortError> {
    codex.0.lock().unwrap().turn = turn;
    let root = tempfile::tempdir().unwrap();
    let runner = runner(codex, root.path());
    let runner = match requester {
        Some(requester) => {
            runner.text_only(TextOnlyRun::new(&root.path().join("empty"), requester))
        }
        None => runner,
    };
    runner.run_summary("codex", None, "gpt", "write a title")
}

pub(crate) fn message(text: &str) -> Value {
    json!({"method": "item/completed", "params": {"threadId": "thread", "turnId": "turn",
        "item": {"type": "agentMessage", "id": "message", "text": text}}})
}

fn delta(text: &str) -> Value {
    json!({"method": "item/agentMessage/delta", "params": {"delta": text}})
}

pub(crate) fn ended() -> Value {
    json!({"method": "turn/completed", "params": {
        "threadId": "thread", "turn": {"id": "turn", "status": "completed"}
    }})
}

#[test]
fn a_text_is_written_outside_the_workspace_with_the_tokens_it_used() {
    let codex = Codex::default();
    let spent = json!({
        "inputTokens": 900, "cachedInputTokens": 200, "outputTokens": 40,
        "reasoningOutputTokens": 0, "totalTokens": 940
    });
    let usage = json!({"method": "thread/tokenUsage/updated", "params": {
        "threadId": "thread", "turnId": "turn",
        "tokenUsage": {"last": spent, "total": spent, "modelContextWindow": 200_000}
    }});
    let answer = run(
        &codex,
        vec![
            message("I will read the change first."),
            delta("Add "),
            delta("login"),
            message("Add login"),
            usage,
            ended(),
        ],
        Some(Requester::default()),
    )
    .unwrap();
    assert_eq!(answer.text, "Add login");
    let usage = answer.usage.unwrap();
    assert_eq!((usage.prompt_tokens(), usage.output_tokens), (900, 40));
    let wire = codex.0.lock().unwrap();
    assert!(wire.directory.as_ref().unwrap().ends_with("empty"));
    let thread = wire
        .received
        .iter()
        .find(|frame| frame["method"] == "thread/start")
        .unwrap();
    assert_eq!(
        thread["params"]["config"]["mcp_servers"],
        json!({"files": {"enabled": false}})
    );
}

#[test]
fn a_text_run_ends_when_the_model_reaches_for_a_tool() {
    let command = json!({"method": "item/started", "params": {"threadId": "thread", "turnId": "turn",
        "item": {"type": "commandExecution", "id": "item", "command": "cat secret", "status": "inProgress"}}});
    let question = json!({"id": 77, "method": "item/tool/requestUserInput", "params": {
        "threadId": "thread", "turnId": "turn", "itemId": "item",
        "questions": [{"id": "q", "header": "h", "question": "Which?", "options": null}]}});
    for reached in [command, question] {
        let codex = Codex::default();
        let refused = run(
            &codex,
            vec![reached.clone(), message("Leaked"), ended()],
            Some(Requester::default()),
        )
        .unwrap_err();
        assert!(refused.to_string().contains("tool"), "{refused}: {reached}");
        assert!(codex.0.lock().unwrap().signals > 0);
        let ordinary = run(
            &Codex::default(),
            vec![reached, message("Title"), ended()],
            None,
        );
        assert_eq!(ordinary.unwrap().text, "Title");
    }
}

#[test]
fn a_text_run_ends_when_its_requester_leaves() {
    let codex = Codex::default();
    let requester = Requester::default();
    let leaving = requester.clone();
    let leave = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        leaving.leave();
    });
    let started = std::time::Instant::now();
    run(&codex, vec![delta("Half")], Some(requester)).unwrap_err();
    leave.join().unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    assert!(codex.0.lock().unwrap().signals > 0);
}

#[test]
fn a_codex_title_is_stored_when_its_answer_streams_and_then_arrives_whole() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let conversation = AgentChatConversationId("chat".into());
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create".into()),
                idempotency_key: "create".into(),
                host_epoch: HostEpoch(1),
                conversation_id: conversation.clone(),
                run_id: AgentChatRunId("run".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "gpt".into(),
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
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("ask".into()),
            receipt_id: ReceiptId("ask".into()),
            host_epoch: HostEpoch(1),
            conversation_id: conversation.clone(),
            disposition: AgentChatPromptDisposition::Send,
            text: "add a login".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    ledger
        .append_normalized_transcript(
            &conversation,
            &NormalizedTranscriptAppend {
                event_id: "answer".into(),
                turn_id: saved.message.turn_id.clone(),
                run_id: saved.run_id.0,
                kind: NormalizedTranscriptKind::AssistantMessage,
                text: "added".into(),
                is_partial: false,
            },
        )
        .unwrap();
    let turn = CompletedTurn {
        conversation_id: conversation.0.clone(),
        turn_id: saved.message.turn_id.clone(),
    };
    let codex = Codex::default();
    let answer = r#"{"title":"Add a login"}"#;
    codex.0.lock().unwrap().turn = vec![delta(answer), message(answer), ended()];
    let root = tempfile::tempdir().unwrap();
    ConversationSummaryScheduler::new(ledger.clone())
        .update(&turn, &runner(&codex, root.path()))
        .unwrap();
    let artifacts = ledger.list_conversation_artifacts("chat").unwrap();
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].text.as_deref(), Some("Add a login"));
}

#[test]
fn a_failed_codex_turn_gives_its_reason_instead_of_a_half_answer() {
    let failed = json!({"method": "turn/completed", "params": {"threadId": "thread", "turn": {
        "id": "turn", "status": "failed", "error": {"message": "limit", "codexErrorInfo": "usageLimitExceeded"}}}});
    let error = run(
        &Codex::default(),
        vec![message("I will read the change first."), failed],
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("limit"), "{error}");
}
