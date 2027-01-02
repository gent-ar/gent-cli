use gent_ports::{
    AgentChatArchiveLedger, AgentChatReadLedger, AgentChatWorkspaceLedger, Ledger, LedgerError,
};
use gent_types::*;

use crate::{SqliteLedger, UserCommandEnd};

const CONVERSATION: &str = "conversation";

fn ledger() -> SqliteLedger {
    let ledger = SqliteLedger::in_memory().unwrap();
    ledger
        .create_agent_chat_conversation_in_workspace(
            &AgentChatConversationCreate {
                receipt_id: ReceiptId("create".into()),
                idempotency_key: "create".into(),
                host_epoch: HostEpoch(1),
                conversation_id: AgentChatConversationId(CONVERSATION.into()),
                run_id: AgentChatRunId("run".into()),
                selection: AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "fixture".into(),
                    effort: AgentChatEffort::Medium,
                    mode: AgentChatMode::Agent,
                },
            },
            &WorkspaceRecord {
                workspace_id: "user-command-fixture".into(),
                canonical_path: "/workspace/user-command-fixture".into(),
            },
        )
        .unwrap();
    ledger
}

fn start(
    ledger: &SqliteLedger,
    receipt: &str,
    command: &str,
    epoch: u64,
) -> Result<crate::UserCommandStart, LedgerError> {
    ledger.start_user_command(
        &ReceiptId(receipt.into()),
        HostEpoch(epoch),
        &AgentChatConversationId(CONVERSATION.into()),
        command,
    )
}

fn stop(
    ledger: &SqliteLedger,
    receipt: &str,
    command_id: &str,
    epoch: u64,
) -> Result<Receipt, LedgerError> {
    ledger.request_user_command_stop(
        &ReceiptId(receipt.into()),
        HostEpoch(epoch),
        &AgentChatConversationId(CONVERSATION.into()),
        command_id,
    )
}

fn facts(ledger: &SqliteLedger) -> Vec<serde_json::Value> {
    let connection = ledger.lock().unwrap();
    let mut statement = connection
        .prepare("SELECT payload FROM agent_chat_projection_events WHERE conversation_id = ?1 AND kind = 'activity' ORDER BY cursor")
        .unwrap();
    statement
        .query_map([CONVERSATION], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|payload| serde_json::from_str::<serde_json::Value>(&payload.unwrap()).unwrap())
        .filter(|payload| payload.get("turnId").is_none())
        .map(|payload| payload["activity"].clone())
        .collect()
}

fn done(output: &str) -> UserCommandEnd {
    UserCommandEnd {
        phase: WorkPhase::Done,
        exit_code: Some(0),
        output: output.into(),
        total_output_bytes: output.len() as u64,
    }
}

fn liveness(ledger: &SqliteLedger) -> ProjectionLiveness {
    ledger
        .projection_liveness(CONVERSATION, 1, u64::MAX >> 1, &[])
        .unwrap()
}

#[test]
fn a_started_command_is_one_running_fact_outside_every_turn_and_names_the_workspace() {
    let ledger = ledger();
    let started = start(&ledger, "c1", "git status", 1).unwrap();
    assert!(started.fresh);
    assert_eq!(started.command_id, "c1");
    assert_eq!(
        started.workspace_path.as_deref(),
        Some("/workspace/user-command-fixture")
    );
    assert_eq!(
        started.receipt.idempotency_key,
        "agent-chat-user-command:c1"
    );
    let [fact] = facts(&ledger).try_into().unwrap();
    assert_eq!(fact["type"], "userCommand");
    assert_eq!(fact["commandId"], "c1");
    assert_eq!(fact["command"], "git status");
    assert_eq!(fact["phase"], "running");
    assert!(fact.get("exitCode").is_none());
}

#[test]
fn a_retried_receipt_never_starts_a_second_command_and_a_reused_receipt_is_refused() {
    let ledger = ledger();
    let first = start(&ledger, "c1", "git status", 1).unwrap();
    let retry = start(&ledger, "c1", "git status", 1).unwrap();
    assert!(!retry.fresh);
    assert_eq!(retry.command_id, first.command_id);
    assert_eq!(retry.receipt, first.receipt);
    assert_eq!(facts(&ledger).len(), 1);
    assert!(start(&ledger, "c1", "rm -rf build", 1).is_err());
}

#[test]
fn a_command_for_an_unknown_or_archived_conversation_is_refused_with_its_typed_code() {
    let ledger = ledger();
    let missing = ledger.start_user_command(
        &ReceiptId("c1".into()),
        HostEpoch(1),
        &AgentChatConversationId("missing".into()),
        "ls",
    );
    assert!(matches!(
        missing,
        Err(LedgerError::Rejected(
            AgentChatRejection::ConversationNotFound
        ))
    ));
    ledger
        .archive_agent_chat_conversation(
            &ReceiptId("archive".into()),
            HostEpoch(1),
            &AgentChatConversationId(CONVERSATION.into()),
        )
        .unwrap();
    assert!(matches!(
        start(&ledger, "c2", "ls", 1),
        Err(LedgerError::Rejected(
            AgentChatRejection::ConversationArchived
        ))
    ));
}

#[test]
fn output_parts_and_the_end_are_filed_under_the_command_and_a_repeated_end_is_one_fact() {
    let ledger = ledger();
    start(&ledger, "c1", "make", 1).unwrap();
    start(&ledger, "c2", "make test", 1).unwrap();
    ledger
        .record_user_command_output(CONVERSATION, "c1", 1, "one\n")
        .unwrap();
    ledger
        .record_user_command_output(CONVERSATION, "c2", 1, "other\n")
        .unwrap();
    ledger
        .record_user_command_output(CONVERSATION, "c1", 1, "one\n")
        .unwrap();
    ledger
        .end_user_command(CONVERSATION, "c1", done("one\ntwo\n"))
        .unwrap();
    ledger
        .end_user_command(CONVERSATION, "c1", done("one\ntwo\n"))
        .unwrap();
    let facts = facts(&ledger);
    let parts: Vec<_> = facts
        .iter()
        .filter(|fact| fact["type"] == "userCommandOutput")
        .map(|fact| {
            (
                fact["commandId"].as_str().unwrap(),
                fact["text"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(parts, [("c1", "one\n"), ("c2", "other\n")]);
    let ends: Vec<_> = facts
        .iter()
        .filter(|fact| fact["type"] == "userCommand" && fact["phase"] != "running")
        .collect();
    let [end] = ends.as_slice() else {
        panic!("one end fact expected: {facts:?}");
    };
    assert_eq!(end["commandId"], "c1");
    assert_eq!(end["command"], "make");
    assert_eq!(end["phase"], "done");
    assert_eq!(end["exitCode"], 0);
    assert_eq!(end["output"], "one\ntwo\n");
    assert_eq!(end["totalOutputBytes"], 8);
}

#[test]
fn output_or_an_end_for_a_command_that_never_started_is_refused() {
    let ledger = ledger();
    assert!(
        ledger
            .record_user_command_output(CONVERSATION, "ghost", 1, "x")
            .is_err()
    );
    assert!(
        ledger
            .end_user_command(CONVERSATION, "ghost", done(""))
            .is_err()
    );
}

#[test]
fn only_a_command_running_in_this_gentd_run_can_be_stopped() {
    let ledger = ledger();
    start(&ledger, "c1", "sleep 60", 1).unwrap();
    let receipt = stop(&ledger, "s1", "c1", 1).unwrap();
    assert_eq!(stop(&ledger, "s1", "c1", 1).unwrap(), receipt);
    ledger
        .end_user_command(
            CONVERSATION,
            "c1",
            UserCommandEnd {
                phase: WorkPhase::Interrupted,
                exit_code: None,
                output: String::new(),
                total_output_bytes: 0,
            },
        )
        .unwrap();
    assert!(matches!(
        stop(&ledger, "s2", "c1", 1),
        Err(LedgerError::Rejected(
            AgentChatRejection::NothingToInterrupt
        ))
    ));
    assert!(matches!(
        stop(&ledger, "s3", "unknown", 1),
        Err(LedgerError::Rejected(
            AgentChatRejection::NothingToInterrupt
        ))
    ));
    start(&ledger, "c2", "sleep 60", 1).unwrap();
    ledger.close_ingress(HostEpoch(1)).unwrap();
    let next = ledger.fence_and_open(HostEpoch(1)).unwrap().epoch;
    assert!(matches!(
        stop(&ledger, "s4", "c2", next.0),
        Err(LedgerError::Rejected(
            AgentChatRejection::NothingToInterrupt
        ))
    ));
}

#[test]
fn liveness_lists_a_running_command_as_live_work_until_its_end() {
    let ledger = ledger();
    start(&ledger, "c1", "sleep 60", 1).unwrap();
    let live = liveness(&ledger);
    assert_eq!(
        live.live_work,
        [LiveWork {
            kind: LiveWorkKind::Command,
            run_id: "run".into(),
            turn_id: None,
            work_id: "c1".into(),
        }]
    );
    assert!(live.ended.is_empty(), "{:?}", live.ended);
    ledger
        .end_user_command(CONVERSATION, "c1", done(""))
        .unwrap();
    assert!(liveness(&ledger).live_work.is_empty());
}

#[test]
fn a_command_running_when_gentd_restarted_reads_ended_interrupted_and_not_live() {
    let ledger = ledger();
    start(&ledger, "c1", "sleep 60", 1).unwrap();
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();
    let live = liveness(&ledger);
    assert!(live.live_work.is_empty(), "{:?}", live.live_work);
    assert_eq!(
        live.ended,
        [EndedItem::Command {
            run_id: "run".into(),
            turn_id: None,
            command_id: "c1".into(),
            phase: WorkPhase::Interrupted,
            end_cursor: None,
        }]
    );
}

#[test]
fn a_running_user_command_is_background_work_until_it_ends_or_gentd_restarts() {
    let ledger = ledger();
    let commands = |ledger: &SqliteLedger| {
        ledger
            .read_agent_chat_summary(CONVERSATION)
            .unwrap()
            .background_work
            .map(|work| work.commands)
    };
    let first = start(&ledger, "first", "sleep 1", 1).unwrap();
    start(&ledger, "second", "sleep 2", 1).unwrap();
    assert_eq!(commands(&ledger), Some(2));
    ledger
        .end_user_command(
            CONVERSATION,
            &first.command_id,
            UserCommandEnd {
                phase: WorkPhase::Done,
                exit_code: Some(0),
                output: String::new(),
                total_output_bytes: 0,
            },
        )
        .unwrap();
    assert_eq!(commands(&ledger), Some(1));
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();
    assert_eq!(commands(&ledger), None);
}
