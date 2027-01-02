use gent_ports::{Ledger, NormalizedSessionBatchLedger};
use gent_store::SqliteLedger;
use gent_types::{ConversationActivityFact, HostEpoch, LiveWorkKind, ToolPhase, TurnPhase};

#[path = "restart_settlement/support.rs"]
mod support;

#[path = "restart_settlement/background_work.rs"]
mod background_work;

#[path = "restart_settlement/lifecycle_work.rs"]
mod lifecycle_work;

#[path = "restart_settlement/turn_boundaries.rs"]
mod turn_boundaries;
use support::{
    OLD, child, child_done, conversation, ended, latest, lease, live, prompt_turn, recency, record,
    scope, tool, written,
};

#[test]
fn restart_writes_only_the_idle_summaries_and_derives_the_end_of_the_work_a_previous_gentd_left_open()
 {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    conversation(&ledger, "ended", 1);
    let first = prompt_turn(&ledger, "ended");
    record(
        &ledger,
        "ended",
        &first,
        1,
        vec![
            tool("ended", &first, 1, "command", ToolPhase::Started),
            tool("ended", &first, 1, "asking", ToolPhase::WaitingPermission),
            tool("ended", &first, 1, "finished", ToolPhase::Started),
            tool("ended", &first, 1, "finished", ToolPhase::Completed),
            tool("ended", &first, 1, "server", ToolPhase::Background),
            tool("ended", &first, 1, "exec", ToolPhase::Background),
            child("ended", &first, "child"),
            child("ended", &first, "child"),
            child("ended", &first, "returned"),
            child_done("ended", &first, "returned"),
            ConversationActivityFact::Terminal {
                scope: scope("ended", &first, 1),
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
    let before = written(&path);
    let open = latest(&ledger, "ended");
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();

    let (events, facts, projected) = before;
    assert_eq!(written(&path), (events, facts, projected + 2));
    assert_eq!(latest(&ledger, "ended"), open);
    assert_eq!(
        ended(&ledger, "ended"),
        [
            ("asking".into(), "Failed".into()),
            ("child".into(), "Interrupted".into()),
            ("server".into(), "Failed+notice".into()),
        ]
    );
    assert_eq!(
        ended(&ledger, "unprompted"),
        [
            ("command".to_owned(), "Failed".to_owned()),
            (unprompted.clone(), "Interrupted".to_owned()),
        ]
    );
    let phase: String = raw
        .query_row(
            "SELECT phase FROM turns WHERE turn_id = ?1",
            [&unprompted],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(phase, "active");
    for name in ["ended", "unprompted", "live"] {
        assert_eq!(recency(&ledger, name), OLD as u64, "{name}");
        assert!(live(&ledger, name).is_empty(), "{name}");
    }

    lease(&ledger, "live", 2);
    let live_turn = ledger
        .start_provider_turn("conversation-live", "run-live", HostEpoch(2))
        .unwrap();
    record(
        &ledger,
        "live",
        &live_turn,
        2,
        vec![
            tool("live", &live_turn, 2, "command", ToolPhase::Started),
            tool("live", &live_turn, 2, "watch", ToolPhase::Background),
        ],
    );
    assert!(ended(&ledger, "live").is_empty());
    assert_eq!(
        live(&ledger, "live"),
        [
            (LiveWorkKind::Tool, "command".to_owned()),
            (LiveWorkKind::Tool, "watch".to_owned())
        ]
    );
}
