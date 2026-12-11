use gent_ports::{
    AgentChatArchiveLedger, AgentChatProjectionLedger, AgentChatReadLedger,
    AgentChatWorkspaceLedger, ConversationArtifactLedger, LedgerError,
};
use gent_types::*;

use crate::SqliteLedger;

fn ledger() -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create".into()),
                idempotency_key: "create".into(),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId("conversation".into()),
                run_id: AgentChatRunId("run".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "fixture".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "rename-fixture".into(),
                canonical_path: "/workspace/rename-fixture".into(),
            },
        )
        .unwrap();
    ledger
}

fn rename(
    ledger: &SqliteLedger,
    receipt: &str,
    title: Option<&str>,
) -> Result<Receipt, LedgerError> {
    ledger.rename_agent_chat_conversation(
        &ReceiptId(receipt.into()),
        HostEpoch(1),
        &AgentChatConversationId("conversation".into()),
        title,
    )
}

fn generated(ledger: &SqliteLedger, id: &str, text: &str) -> Result<(), LedgerError> {
    let supersedes = ledger
        .list_conversation_artifacts("conversation")
        .unwrap()
        .into_iter()
        .rev()
        .find(|artifact| artifact.kind == ConversationArtifactKind::Title)
        .map(|artifact| artifact.artifact_id);
    generated_over(ledger, id, text, supersedes)
}

fn generated_over(
    ledger: &SqliteLedger,
    id: &str,
    text: &str,
    supersedes: Option<String>,
) -> Result<(), LedgerError> {
    ledger.create_conversation_artifact(&ConversationArtifact {
        artifact_id: id.into(),
        conversation_id: "conversation".into(),
        kind: ConversationArtifactKind::Title,
        source_turn_ids: vec!["turn-1".into()],
        provider: "codex".into(),
        model_version: "fixture".into(),
        input_digest: "digest".into(),
        status: ConversationArtifactStatus::Completed,
        text: Some(text.into()),
        supersedes_artifact_id: supersedes,
    })
}

fn title(ledger: &SqliteLedger) -> Option<String> {
    ledger
        .read_agent_chat_summary("conversation")
        .unwrap()
        .title
}

fn summaries(ledger: &SqliteLedger) -> usize {
    ledger
        .agent_chat_projection_page(&AgentChatConversationId("conversation".into()), 0, 100)
        .unwrap()
        .events
        .iter()
        .filter(|event| event.kind == "summary")
        .count()
}

#[test]
fn a_chosen_title_replaces_the_generated_one_once_and_appends_one_summary() {
    let ledger = ledger();
    generated(&ledger, "summary:1", "Generated").unwrap();
    assert_eq!(title(&ledger).as_deref(), Some("Generated"));
    let before = summaries(&ledger);
    let first = rename(&ledger, "rename-1", Some("Chosen")).unwrap();
    assert_eq!(rename(&ledger, "rename-1", Some("Chosen")).unwrap(), first);
    assert_eq!(title(&ledger).as_deref(), Some("Chosen"));
    assert_eq!(summaries(&ledger), before + 1);
    assert!(rename(&ledger, "rename-1", Some("Other")).is_err());
}

#[test]
fn a_title_generated_before_the_rename_cannot_replace_the_chosen_title() {
    let ledger = ledger();
    rename(&ledger, "rename-1", Some("Chosen")).unwrap();
    assert!(matches!(
        generated_over(&ledger, "summary:late", "Generated", None),
        Err(LedgerError::Invariant(_))
    ));
    assert_eq!(title(&ledger).as_deref(), Some("Chosen"));
}

#[test]
fn clearing_a_chosen_title_lets_the_next_generated_title_show() {
    let ledger = ledger();
    rename(&ledger, "rename-1", Some("Chosen")).unwrap();
    let before = summaries(&ledger);
    rename(&ledger, "clear-1", None).unwrap();
    assert_eq!(title(&ledger), None);
    assert_eq!(summaries(&ledger), before + 1);
    generated(&ledger, "summary:2", "Generated again").unwrap();
    assert_eq!(title(&ledger).as_deref(), Some("Generated again"));
}

#[test]
fn clearing_without_a_chosen_title_keeps_the_generated_title() {
    let ledger = ledger();
    generated(&ledger, "summary:1", "Generated").unwrap();
    let before = summaries(&ledger);
    rename(&ledger, "clear-1", None).unwrap();
    assert_eq!(title(&ledger).as_deref(), Some("Generated"));
    assert_eq!(summaries(&ledger), before);
}

#[test]
fn renaming_an_unknown_conversation_is_rejected() {
    let ledger = ledger();
    assert!(matches!(
        ledger.rename_agent_chat_conversation(
            &ReceiptId("rename-missing".into()),
            HostEpoch(1),
            &AgentChatConversationId("missing".into()),
            Some("Chosen"),
        ),
        Err(LedgerError::Rejected(
            AgentChatRejection::ConversationNotFound
        ))
    ));
}
