use gent_ports::LedgerError;
use gent_protocol::{GoalFrame, GoalRejectionCode};
use gent_runtime::{GoalAuthority, GoalService, RuntimeError};
use gent_store::SqliteLedger;
use gent_types::{AgentChatConversationId, AgentChatRejection, HostEpoch};

use super::{exchange, rejection};

fn set(conversation: &str) -> GoalFrame {
    GoalFrame::Set {
        request_id: "set-1".into(),
        conversation_id: AgentChatConversationId(conversation.into()),
        objective: "Ship it".into(),
        token_budget: None,
    }
}

fn rejected(code: GoalRejectionCode) -> GoalFrame {
    GoalFrame::Rejected {
        request_id: "set-1".into(),
        code,
    }
}

#[test]
fn goal_e1_an_observer_answers_with_a_typed_refusal() {
    let service = GoalService::new(SqliteLedger::in_memory().unwrap(), GoalAuthority::Observer);
    assert_eq!(
        exchange(&service, Some(HostEpoch(1)), set("conversation-1")),
        rejected(GoalRejectionCode::GoalObserverDisabled)
    );
}

#[test]
fn goal_e2_a_conversation_gentd_does_not_know_is_a_typed_refusal() {
    let service = GoalService::new(SqliteLedger::in_memory().unwrap(), GoalAuthority::Approved);
    assert_eq!(
        exchange(&service, Some(HostEpoch(1)), set("conversation-missing")),
        rejected(GoalRejectionCode::GoalConversationMissing)
    );
}

#[test]
fn goal_e4_an_unknown_host_epoch_is_a_typed_refusal() {
    let service = GoalService::new(SqliteLedger::in_memory().unwrap(), GoalAuthority::Approved);
    assert_eq!(
        exchange(&service, None, set("conversation-1")),
        rejected(GoalRejectionCode::GoalUnavailable)
    );
}

#[test]
fn goal_e_ledger_failures_map_by_variant_never_by_message() {
    for (error, code) in [
        (
            LedgerError::Rejected(AgentChatRejection::ConversationNotFound),
            GoalRejectionCode::GoalConversationMissing,
        ),
        (
            LedgerError::Rejected(AgentChatRejection::ConversationArchived),
            GoalRejectionCode::GoalConversationMissing,
        ),
        (
            LedgerError::IngressClosed {
                epoch: HostEpoch(1),
            },
            GoalRejectionCode::GoalUnavailable,
        ),
        (
            LedgerError::StaleEpoch {
                command: HostEpoch(1),
                active: HostEpoch(2),
            },
            GoalRejectionCode::GoalUnavailable,
        ),
        (
            LedgerError::Busy("x".into()),
            GoalRejectionCode::GoalUnavailable,
        ),
        (
            LedgerError::storage_full(),
            GoalRejectionCode::GoalUnavailable,
        ),
        (
            LedgerError::Invariant("goal conversation".into()),
            GoalRejectionCode::GoalUnavailable,
        ),
    ] {
        assert_eq!(rejection(&RuntimeError::Ledger(error)), code);
    }
}
