use gent_ports::{Ledger, NormalizedSessionBatchLedger, RunLifecycleFactLedger};
use gent_store::SqliteLedger;
use gent_types::{
    ConversationWorkStatus, HostEpoch, NormalizedLifecycleSignal, NormalizedProviderEvent,
    NormalizedSessionBatch, NormalizedSessionLifecycle, WorkPhase,
};

use super::support::{OLD, conversation, ended, lease, live, prompt_turn, recency, written};

fn lifecycle(
    ledger: &SqliteLedger,
    name: &str,
    turn: &str,
    epoch: u64,
    id: &str,
    lifecycle: NormalizedSessionLifecycle,
) {
    ledger
        .append_normalized_session_batch(&NormalizedSessionBatch {
            coordinator_id: "daemon".into(),
            conversation_id: format!("conversation-{name}"),
            run_id: format!("run-{name}"),
            turn_id: turn.into(),
            host_epoch: HostEpoch(epoch),
            lifecycle_event_id: format!("lifecycle-{name}-{id}"),
            lifecycle,
            transcript: None,
            activity_event_id: None,
            activity: None,
        })
        .unwrap();
}

fn child_started(child_id: &str) -> NormalizedSessionLifecycle {
    NormalizedSessionLifecycle::Event {
        event: NormalizedProviderEvent::ChildStarted {
            child_id: child_id.into(),
            parent_tool_use_id: format!("spawn-{child_id}"),
        },
    }
}

fn work(ledger: &SqliteLedger, name: &str) -> (ConversationWorkStatus, ConversationWorkStatus) {
    let status = ledger
        .run_live_status(&format!("run-{name}"))
        .unwrap()
        .unwrap()
        .status;
    (status.subagent_work, status.command_work)
}

fn interrupted_terminals(ledger: &SqliteLedger, name: &str) -> Vec<(String, u64)> {
    ledger
        .read_run_lifecycle_fact_page(&format!("run-{name}"), 0, 128)
        .unwrap()
        .facts
        .into_iter()
        .filter_map(|fact| match fact.lifecycle {
            NormalizedSessionLifecycle::Event {
                event:
                    NormalizedProviderEvent::ChildTerminal {
                        child_id: id,
                        phase: WorkPhase::Interrupted,
                    }
                    | NormalizedProviderEvent::CommandTerminal {
                        command_id: id,
                        phase: WorkPhase::Interrupted,
                    },
            } => Some((id, fact.host_epoch.0)),
            _ => None,
        })
        .collect()
}

#[test]
fn restart_derives_the_end_of_lifecycle_work_a_previous_gentd_left_running_and_never_live_work() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gent.db");
    let ledger = SqliteLedger::open(&path).unwrap();
    conversation(&ledger, "stale", 1);
    let turn = prompt_turn(&ledger, "stale");
    lifecycle(&ledger, "stale", &turn, 1, "a", child_started("agent"));
    lifecycle(
        &ledger,
        "stale",
        &turn,
        1,
        "b",
        NormalizedSessionLifecycle::Signal {
            signal: NormalizedLifecycleSignal::ChildPhase {
                child_id: "agent".into(),
                phase: WorkPhase::Running,
            },
        },
    );
    lifecycle(&ledger, "stale", &turn, 1, "c", child_started("finished"));
    lifecycle(
        &ledger,
        "stale",
        &turn,
        1,
        "d",
        NormalizedSessionLifecycle::Event {
            event: NormalizedProviderEvent::ChildTerminal {
                child_id: "finished".into(),
                phase: WorkPhase::Done,
            },
        },
    );
    lifecycle(
        &ledger,
        "stale",
        &turn,
        1,
        "e",
        NormalizedSessionLifecycle::Signal {
            signal: NormalizedLifecycleSignal::CommandPhase {
                command_id: "watch".into(),
                phase: WorkPhase::Running,
            },
        },
    );
    conversation(&ledger, "live", 1);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE agent_chat_conversations SET updated_at_unix_ms = ?1",
            [OLD],
        )
        .unwrap();
    assert_ne!(work(&ledger, "stale").0, ConversationWorkStatus::None);
    assert_ne!(work(&ledger, "stale").1, ConversationWorkStatus::None);
    let before = written(&path);
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();

    assert_eq!(written(&path), before);
    assert_eq!(
        work(&ledger, "stale"),
        (ConversationWorkStatus::None, ConversationWorkStatus::None)
    );
    assert!(interrupted_terminals(&ledger, "stale").is_empty());
    assert_eq!(
        ended(&ledger, "stale"),
        [
            ("agent".to_owned(), "Interrupted".to_owned()),
            ("watch".to_owned(), "Interrupted".to_owned()),
        ]
    );
    for name in ["stale", "live"] {
        assert_eq!(recency(&ledger, name), OLD as u64, "{name}");
        assert!(live(&ledger, name).is_empty(), "{name}");
    }

    lease(&ledger, "live", 2);
    let live_turn = ledger
        .start_provider_turn("conversation-live", "run-live", HostEpoch(2))
        .unwrap();
    lifecycle(&ledger, "live", &live_turn, 2, "a", child_started("helper"));
    assert_ne!(work(&ledger, "live").0, ConversationWorkStatus::None);
    assert!(ended(&ledger, "live").is_empty());
    assert_eq!(
        live(&ledger, "live"),
        [(gent_types::LiveWorkKind::Child, "helper".to_owned())]
    );
}
