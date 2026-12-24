use std::collections::BTreeSet;

use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatQueuedPromptLedger,
    AgentChatSelectionLedger, ConversationActivityLedger, ConversationLedger,
    PendingPermissionLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationId, AgentChatPromptCreate, AgentChatPromptDisposition,
    AgentChatPromptSaved, AgentChatProvider, AgentChatRequestId, AgentChatRunId,
    AgentChatSelectionSwitch, Command, ContextPolicy, DurableTurnPhase, HostEpoch, ReceiptId,
};

#[path = "unswept_restart/support.rs"]
mod support;
use support::{OWNER, conversation, crash, left_running, prompt, selection, start};

const NAMES: [&str; 7] = [
    "claimed",
    "launching",
    "started",
    "withdrawn",
    "switched",
    "awaiting",
    "pending",
];

fn unreleased(ledger: &SqliteLedger, name: &str) -> AgentChatPromptSaved {
    ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId(name.into()),
            receipt_id: ReceiptId(format!("receipt-{name}")),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId(name.into()),
            disposition: AgentChatPromptDisposition::Send,
            text: format!("text-{name}"),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap()
}

fn queued(ledger: &SqliteLedger, conversation: &str, name: &str) -> AgentChatPromptSaved {
    prompt(
        ledger,
        conversation,
        name,
        AgentChatPromptDisposition::Queue,
        1,
    )
}

fn join(ledger: &SqliteLedger, running: &AgentChatPromptSaved) -> String {
    ledger
        .claim_steered_agent_chat_prompt_for_turn(
            OWNER,
            HostEpoch(1),
            &running.run_id,
            &running.message.turn_id,
        )
        .unwrap()
        .unwrap()
        .message
        .message_id
}

fn stop(ledger: &SqliteLedger, conversation: &str) {
    ledger
        .stop_agent_chat_conversation(
            &Command {
                receipt_id: ReceiptId(format!("stop-{conversation}")),
                idempotency_key: format!("agent-chat-interrupt:{conversation}"),
                host_epoch: HostEpoch(1),
                kind: "agentChatInterrupt".into(),
                payload: serde_json::json!({"conversationId": conversation, "runId": format!("run-{conversation}")}),
            },
            &AgentChatConversationId(conversation.into()),
        )
        .unwrap();
}

fn running(ledger: &SqliteLedger, name: &str) -> AgentChatPromptSaved {
    prompt(ledger, name, name, AgentChatPromptDisposition::Send, 1);
    let started = start(ledger, AgentChatProvider::Codex);
    assert_eq!(started.message.conversation_id, name);
    started
}

fn drain(ledger: &SqliteLedger, provider: AgentChatProvider) -> Vec<String> {
    let mut delivered = Vec::new();
    while let Some(claimed) = ledger
        .claim_agent_chat_prompt_dispatch("successor", HostEpoch(2), provider)
        .unwrap()
    {
        let message = &claimed.message.message_id;
        ledger
            .begin_agent_chat_prompt_launch(message, "successor", HostEpoch(2))
            .unwrap();
        ledger
            .confirm_agent_chat_prompt_started(message, "successor", HostEpoch(2))
            .unwrap();
        ledger
            .settle_agent_chat_prompt_terminal(
                message,
                "successor",
                HostEpoch(2),
                DurableTurnPhase::Completed,
            )
            .unwrap();
        delivered.push(message.clone());
    }
    delivered
}

fn phase(ledger: &SqliteLedger, saved: &AgentChatPromptSaved) -> DurableTurnPhase {
    ledger
        .find_turn(&saved.message.turn_id)
        .unwrap()
        .unwrap()
        .phase
}

fn withdrawn(ledger: &SqliteLedger, saved: &AgentChatPromptSaved) -> usize {
    ledger
        .read_conversation_activity_page(
            &saved.message.conversation_id,
            &saved.run_id.0,
            0,
            gent_ports::MAX_CONVERSATION_ACTIVITY_PAGE_FACTS,
        )
        .unwrap()
        .facts
        .iter()
        .filter(|fact| {
            matches!(fact, gent_types::ConversationActivityFact::PromptWithdrawn { message_id, .. } if message_id == &saved.message.message_id)
        })
        .count()
}

fn rows(path: &std::path::Path) -> Vec<String> {
    let connection = rusqlite::Connection::open(path).unwrap();
    let tables: Vec<String> = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT IN ('host_state', 'agent_chat_projection_events', 'sqlite_sequence') ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut rows = Vec::new();
    for table in tables {
        let mut statement = connection
            .prepare(&format!("SELECT * FROM \"{table}\""))
            .unwrap();
        let width = statement.column_count();
        let mut cursor = statement.query([]).unwrap();
        while let Some(row) = cursor.next().unwrap() {
            let values: Vec<String> = (0..width)
                .map(|index| format!("{:?}", row.get_ref(index).unwrap()))
                .collect();
            rows.push(format!("{table}:{}", values.join("|")));
        }
    }
    rows
}

#[test]
fn a_kill_in_every_dispatch_state_delivers_each_queued_prompt_once_and_nothing_old_again() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    for name in NAMES {
        conversation(&ledger, name);
    }
    let claimed = prompt(
        &ledger,
        "claimed",
        "claimed",
        AgentChatPromptDisposition::Send,
        1,
    );
    ledger
        .claim_agent_chat_prompt_dispatch(OWNER, HostEpoch(1), AgentChatProvider::Codex)
        .unwrap()
        .unwrap();
    let launching = prompt(
        &ledger,
        "launching",
        "launching",
        AgentChatPromptDisposition::Send,
        1,
    );
    ledger
        .claim_agent_chat_prompt_dispatch(OWNER, HostEpoch(1), AgentChatProvider::Codex)
        .unwrap()
        .unwrap();
    ledger
        .begin_agent_chat_prompt_launch(&launching.message.message_id, OWNER, HostEpoch(1))
        .unwrap();
    let started = running(&ledger, "started");
    let stopped = running(&ledger, "withdrawn");
    let switching = running(&ledger, "switched");
    let steered = queued(&ledger, "started", "steered");
    let behind = queued(&ledger, "started", "behind");
    let marked = queued(&ledger, "withdrawn", "marked");
    let deferred = queued(&ledger, "switched", "deferred");
    assert_eq!(join(&ledger, &started), steered.message.message_id);
    left_running(&ledger, &started);
    assert_eq!(join(&ledger, &stopped), marked.message.message_id);
    stop(&ledger, "withdrawn");
    assert_eq!(withdrawn(&ledger, &marked), 0);
    ledger
        .switch_agent_chat_selection(&AgentChatSelectionSwitch {
            account_id: None,
            receipt_id: ReceiptId("switch".into()),
            idempotency_key: "switch".into(),
            host_epoch: HostEpoch(1),
            conversation_id: AgentChatConversationId("switched".into()),
            parent_run_id: switching.run_id.clone(),
            run_id: AgentChatRunId("run-switched-claude".into()),
            selection: selection(AgentChatProvider::Claude),
            context_policy: ContextPolicy::Preserve,
        })
        .unwrap();
    let awaiting = unreleased(&ledger, "awaiting");
    let pending = prompt(
        &ledger,
        "pending",
        "pending",
        AgentChatPromptDisposition::Send,
        1,
    );

    let before = rows(&path);
    let pushed_through = ledger
        .agent_chat_summary_changes(0, 100)
        .unwrap()
        .through_cursor;
    crash(&ledger);
    assert_eq!(rows(&path), before);
    assert_eq!(
        ledger
            .agent_chat_summary_changes(pushed_through, 100)
            .unwrap()
            .changes
            .into_iter()
            .map(|change| change.conversation_id)
            .collect::<BTreeSet<_>>(),
        ["claimed", "launching", "started", "switched", "withdrawn"]
            .map(String::from)
            .into()
    );
    for name in NAMES {
        assert_eq!(ledger.live_turn(name).unwrap(), None, "{name}");
    }
    for (saved, expected) in [
        (&launching, DurableTurnPhase::Interrupted),
        (&started, DurableTurnPhase::Interrupted),
        (&stopped, DurableTurnPhase::Interrupted),
        (&switching, DurableTurnPhase::Interrupted),
    ] {
        assert_eq!(
            phase(&ledger, saved),
            expected,
            "{}",
            saved.message.message_id
        );
    }
    assert_eq!(
        ledger
            .pending_permission(&AgentChatConversationId("started".into()), &started.run_id)
            .unwrap(),
        None
    );

    ledger
        .release_agent_chat_prompt_after_readiness(
            &awaiting.message.message_id,
            &awaiting.run_id,
            HostEpoch(2),
        )
        .unwrap();
    let codex = drain(&ledger, AgentChatProvider::Codex);
    let claude = drain(&ledger, AgentChatProvider::Claude);
    let delivered: Vec<&String> = codex.iter().chain(&claude).collect();
    let unique: BTreeSet<&String> = delivered.iter().copied().collect();
    assert_eq!(unique.len(), delivered.len(), "{delivered:?}");
    assert_eq!(
        unique,
        [&claimed, &steered, &behind, &awaiting, &pending, &deferred]
            .into_iter()
            .map(|saved| &saved.message.message_id)
            .collect::<BTreeSet<_>>()
    );
    assert_eq!(claude, std::slice::from_ref(&deferred.message.message_id));
    assert_eq!(withdrawn(&ledger, &marked), 1);
    assert!(drain(&ledger, AgentChatProvider::Codex).is_empty());
    assert!(drain(&ledger, AgentChatProvider::Claude).is_empty());
}
