use gent_ports::AgentChatWorkspaceLedger;
use gent_types::*;

use super::*;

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
                    provider: AgentChatProvider::Claude,
                    model: "fixture".into(),
                    effort: AgentChatEffort::Low,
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

fn snooze(until_unix_ms: u64) -> ConversationStateFrame {
    ConversationStateFrame::ChangeConversationState {
        request_id: "request".into(),
        receipt_id: ReceiptId(format!("snooze-{until_unix_ms}")),
        conversation_id: AgentChatConversationId("conversation".into()),
        change: AgentChatConversationStateChange::Snooze { until_unix_ms },
    }
}

#[test]
fn a_snooze_answers_with_the_new_state_and_a_past_one_with_its_code() {
    let ledger = ledger();
    let reply = exchange(&ledger, HostEpoch(1), snooze(4_000_000_000_000)).unwrap();
    let ConversationStateFrame::ConversationStateChanged { state, .. } = reply else {
        panic!("unexpected reply {reply:?}");
    };
    assert_eq!(state.snoozed_until_unix_ms, Some(4_000_000_000_000));
    let refused = exchange(&ledger, HostEpoch(1), snooze(5)).unwrap_err();
    assert_eq!(refused.code, "snoozeTimePassed");
}

#[test]
fn the_summary_switches_start_on_and_change_one_at_a_time() {
    let ledger = ledger();
    let settings = |titles, recaps| ConversationStateFrame::ConversationSummarySettings {
        request_id: "settings".into(),
        titles,
        recaps,
    };
    let change = |titles, recaps| ConversationStateFrame::ChangeConversationSummarySettings {
        request_id: "settings".into(),
        titles,
        recaps,
    };
    let read = ConversationStateFrame::ReadConversationSummarySettings {
        request_id: "settings".into(),
    };
    for (request, reply) in [
        (read.clone(), settings(true, true)),
        (change(None, Some(false)), settings(true, false)),
        (change(Some(false), None), settings(false, false)),
        (change(Some(true), None), settings(true, false)),
        (read, settings(true, false)),
    ] {
        assert_eq!(exchange(&ledger, HostEpoch(1), request).unwrap(), reply);
    }
    assert!(exchange(&ledger, HostEpoch(1), settings(true, true)).is_err());
}

#[test]
fn the_meter_reads_the_latest_recorded_limits() {
    let ledger = ledger();
    let limit = ProviderRateLimit {
        window: "primary".into(),
        window_minutes: Some(300),
        used_percent: Some(12),
        resets_at: Some(4_000_000_000),
        exhausted: false,
    };
    ledger
        .record_provider_rate_limit(AgentChatProvider::Codex, "run", &limit)
        .unwrap();
    let request = ConversationStateFrame::ReadProviderUsage {
        request_id: "usage".into(),
    };
    let reply = exchange(&ledger, HostEpoch(1), request).unwrap();
    let ConversationStateFrame::ProviderUsage { providers, .. } = &reply else {
        panic!("unexpected reply {reply:?}");
    };
    assert_eq!(providers[0].limits, [limit]);
    assert!(exchange(&ledger, HostEpoch(1), reply).is_err());
}
