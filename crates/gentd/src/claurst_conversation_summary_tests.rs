use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use gent_ports::{
    AgentChatPromptLedger, AgentChatReadLedger, AgentChatWorkspaceLedger, ConversationLedger,
};
use gent_types::{
    AgentChatConversationCreate, AgentChatConversationId, AgentChatEffort, AgentChatMode,
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatRequestId,
    AgentChatRunId, AgentChatSelection, ContextCompactionFailure, DurableTurnPhase, HostEpoch,
    ReceiptId, WorkspaceRecord,
};
use tokio::time::timeout;

use super::*;
use crate::claurst_runtime_factory::{ContextSummarizer, ContextSummary, LocalContextWindow};

#[derive(Clone, Debug)]
enum Answer {
    Text(&'static str),
    Never,
}

#[derive(Debug, Default)]
struct Model {
    answers: Mutex<Vec<Answer>>,
    requests: Mutex<Vec<SummaryRequest>>,
    runs_to_the_end: bool,
}

#[async_trait]
impl ContextSummarizer for Model {
    fn window(&self) -> LocalContextWindow {
        LocalContextWindow {
            history_input_bytes: 0,
            summary_input_bytes: 0,
        }
    }

    fn stops_when_dropped(&self) -> bool {
        !self.runs_to_the_end
    }

    async fn summarize(
        &self,
        request: SummaryRequest,
    ) -> Result<ContextSummary, ContextCompactionFailure> {
        self.requests.lock().unwrap().push(request);
        let answer = self.answers.lock().unwrap().remove(0);
        match answer {
            Answer::Text(text) => Ok(ContextSummary {
                text: text.into(),
                tokens: 1,
            }),
            Answer::Never => std::future::pending().await,
        }
    }
}

#[derive(Debug)]
struct Runtime(Option<Arc<Model>>);

#[async_trait]
impl ClaurstRuntimeFactory for Runtime {
    async fn ensure_for_prompt(
        &self,
        _: &AgentChatPromptSaved,
        _: &[String],
    ) -> Result<(), String> {
        panic!("a summary never loads a model")
    }

    async fn context_summarizer(&self, _: &str) -> Option<Arc<dyn ContextSummarizer>> {
        self.0
            .clone()
            .map(|model| model as Arc<dyn ContextSummarizer>)
    }
}

fn chat() -> SqliteLedger {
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
                    provider: AgentChatProvider::Claurst,
                    model: "local".into(),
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
    ledger
}

fn ask(ledger: &SqliteLedger, text: &str) -> CompletedTurn {
    let saved = ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(text.into()),
            receipt_id: ReceiptId(text.into()),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId("chat".into()),
            disposition: AgentChatPromptDisposition::Queue,
            text: text.into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    CompletedTurn {
        conversation_id: "chat".into(),
        turn_id: saved.message.turn_id,
    }
}

fn complete(ledger: &SqliteLedger, turn: &CompletedTurn) {
    let phase = ledger.find_turn(&turn.turn_id).unwrap().unwrap().phase;
    ledger
        .replace_turn_phase(&turn.turn_id, phase, DurableTurnPhase::Completed)
        .unwrap();
}

fn model(answers: &[Answer]) -> Arc<Model> {
    Arc::new(Model {
        answers: Mutex::new(answers.to_vec()),
        requests: Mutex::default(),
        runs_to_the_end: false,
    })
}

fn title(ledger: &SqliteLedger) -> Option<String> {
    ledger.read_agent_chat_summary("chat").unwrap().title
}

async fn requests(model: &Model, count: usize) {
    timeout(Duration::from_secs(20), async {
        while model.requests.lock().unwrap().len() < count {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn the_loaded_model_writes_the_title_in_few_tokens() {
    let ledger = chat();
    let turn = ask(&ledger, "add a login");
    complete(&ledger, &turn);
    let model = model(&[Answer::Text(r#"{"title":"Login page"}"#)]);
    update(&ledger, &Runtime(Some(Arc::clone(&model))), &turn)
        .await
        .unwrap();
    assert_eq!(title(&ledger).as_deref(), Some("Login page"));
    let requests = model.requests.lock().unwrap();
    assert_eq!((requests.len(), requests[0].max_tokens), (1, MAX_TOKENS));
}

#[tokio::test]
async fn without_a_loaded_model_or_a_usable_answer_a_missing_title_is_the_first_request() {
    for model in [None, Some(model(&[Answer::Text("I cannot do that")]))] {
        let ledger = chat();
        let turn = ask(&ledger, "add a login");
        complete(&ledger, &turn);
        assert!(update(&ledger, &Runtime(model), &turn).await.is_err());
        assert_eq!(title(&ledger).as_deref(), Some("add a login"));
    }
}

#[tokio::test]
async fn a_summary_waits_while_a_turn_runs() {
    let ledger = chat();
    let turn = ask(&ledger, "first");
    complete(&ledger, &turn);
    let running = ask(&ledger, "second");
    let model = model(&[Answer::Text(r#"{"title":"Later"}"#)]);
    let runtime = Runtime(Some(Arc::clone(&model)));
    let waiting = timeout(Duration::from_millis(300), update(&ledger, &runtime, &turn)).await;
    assert!(waiting.is_err() && model.requests.lock().unwrap().is_empty());
    complete(&ledger, &running);
    update(&ledger, &runtime, &turn).await.unwrap();
    assert_eq!(title(&ledger).as_deref(), Some("Later"));
}

#[tokio::test]
async fn a_user_message_stops_the_summary_which_starts_over_afterwards() {
    let ledger = chat();
    let turn = ask(&ledger, "first");
    complete(&ledger, &turn);
    let model = model(&[Answer::Never, Answer::Text(r#"{"title":"Both"}"#)]);
    let writing = tokio::spawn({
        let (ledger, runtime) = (ledger.clone(), Runtime(Some(Arc::clone(&model))));
        async move { update(&ledger, &runtime, &turn).await }
    });
    requests(&model, 1).await;
    let message = ask(&ledger, "second");
    tokio::time::sleep(PREEMPT_CHECK * 3).await;
    assert!(!writing.is_finished());
    complete(&ledger, &message);
    timeout(Duration::from_secs(20), writing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(title(&ledger).as_deref(), Some("Both"));
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].content.contains("user: second"));
}

#[tokio::test]
async fn a_model_that_cannot_stop_early_is_never_asked_for_a_summary() {
    let ledger = chat();
    let turn = ask(&ledger, "add a login");
    complete(&ledger, &turn);
    let model = Arc::new(Model {
        runs_to_the_end: true,
        ..Model::default()
    });
    update(&ledger, &Runtime(Some(Arc::clone(&model))), &turn)
        .await
        .unwrap();
    assert_eq!(title(&ledger).as_deref(), Some("add a login"));
    assert!(model.requests.lock().unwrap().is_empty());
}
