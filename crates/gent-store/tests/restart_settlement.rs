use gent_ports::{AgentChatPromptDispatchLedger, Ledger, NormalizedSessionBatchLedger};
use gent_store::SqliteLedger;
use gent_types::{ConversationActivityFact, HostEpoch, ToolPhase, TurnPhase};

#[path = "restart_settlement/support.rs"]
mod support;

#[path = "restart_settlement/lifecycle_work.rs"]
mod lifecycle_work;

#[path = "restart_settlement/turn_boundaries.rs"]
mod turn_boundaries;
use support::{
    OLD, child, child_done, conversation, facts, latest, lease, prompt_turn, recency, record,
    scope, tool,
};

#[test]
fn restart_closes_the_work_a_previous_gentd_left_open_without_touching_live_work_or_recency() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    conversation(&ledger, "ended", 1);
    let ended = prompt_turn(&ledger, "ended");
    record(
        &ledger,
        "ended",
        &ended,
        1,
        vec![
            tool("ended", &ended, 1, "command", ToolPhase::Started),
            tool("ended", &ended, 1, "asking", ToolPhase::WaitingPermission),
            tool("ended", &ended, 1, "finished", ToolPhase::Started),
            tool("ended", &ended, 1, "finished", ToolPhase::Completed),
            tool("ended", &ended, 1, "server", ToolPhase::Background),
            tool("ended", &ended, 1, "exec", ToolPhase::Background),
            child("ended", &ended, "child"),
            child("ended", &ended, "child"),
            child("ended", &ended, "returned"),
            child_done("ended", &ended, "returned"),
            ConversationActivityFact::Terminal {
                scope: scope("ended", &ended, 1),
                phase: TurnPhase::Ready,
                cause: None,
            },
        ],
    );
    let later = ledger
        .start_provider_turn("conversation-ended", "run-ended", HostEpoch(1))
        .unwrap();
    record(
        &ledger,
        "ended",
        &later,
        1,
        vec![
            tool("ended", &later, 1, "command", ToolPhase::Completed),
            tool("ended", &later, 1, "exec", ToolPhase::Background),
            tool("ended", &later, 1, "exec", ToolPhase::Completed),
            ConversationActivityFact::Terminal {
                scope: scope("ended", &later, 1),
                phase: TurnPhase::Ready,
                cause: None,
            },
        ],
    );
    conversation(&ledger, "unprompted", 1);
    let unprompted = ledger
        .start_provider_turn("conversation-unprompted", "run-unprompted", HostEpoch(1))
        .unwrap();
    record(
        &ledger,
        "unprompted",
        &unprompted,
        1,
        vec![
            ConversationActivityFact::TurnStarted {
                scope: scope("unprompted", &unprompted, 1),
            },
            tool("unprompted", &unprompted, 1, "command", ToolPhase::Started),
        ],
    );
    conversation(&ledger, "live", 1);
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute(
        "UPDATE agent_chat_conversations SET updated_at_unix_ms = ?1",
        [OLD],
    )
    .unwrap();
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();

    ledger
        .recover_agent_chat_prompt_dispatches(HostEpoch(2))
        .unwrap();

    assert_eq!(
        latest(&ledger, "ended"),
        [
            ("asking".into(), "Interrupted".into()),
            ("child".into(), "Interrupted".into()),
            ("command".into(), "Interrupted".into()),
            ("exec".into(), "Interrupted".into()),
            ("finished".into(), "Completed".into()),
            ("returned".into(), "Done".into()),
            ("server".into(), "Failed".into()),
        ]
    );
    assert_eq!(
        latest(&ledger, "unprompted"),
        [("command".to_owned(), "Failed".to_owned())]
    );
    let phase: String = raw
        .query_row(
            "SELECT phase FROM turns WHERE turn_id = ?1",
            [&unprompted],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(phase, "failed");
    for name in ["ended", "unprompted", "live"] {
        assert_eq!(recency(&ledger, name), OLD as u64, "{name}");
    }

    lease(&ledger, "live", 2);
    let live = ledger
        .start_provider_turn("conversation-live", "run-live", HostEpoch(2))
        .unwrap();
    record(
        &ledger,
        "live",
        &live,
        2,
        vec![
            tool("live", &live, 2, "command", ToolPhase::Started),
            tool("live", &live, 2, "watch", ToolPhase::Background),
        ],
    );
    let before = facts(&path);
    ledger
        .recover_agent_chat_prompt_dispatches(HostEpoch(2))
        .unwrap();
    assert_eq!(facts(&path), before);
    assert_eq!(
        latest(&ledger, "live"),
        [
            ("command".to_owned(), "Started".to_owned()),
            ("watch".to_owned(), "Background".to_owned())
        ]
    );
}
