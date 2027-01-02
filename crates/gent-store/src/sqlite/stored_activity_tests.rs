use gent_types::*;
use serde::Deserialize;

use super::*;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum ReleasedCause {
    Steered,
    DeliveryUnprovable,
    ProviderSessionUnavailable,
    GentdRestarted,
}

#[derive(Debug, Deserialize)]
struct ReleasedTerminal {
    cause: Option<ReleasedCause>,
}

const RELEASED_STATUSES: [&str; 7] = [
    "active",
    "paused",
    "blocked",
    "usageLimited",
    "budgetLimited",
    "complete",
    "cleared",
];
const RELEASED_REASONS: [&str; 16] = [
    "userSet",
    "userPaused",
    "userStopped",
    "userResumed",
    "userCleared",
    "userReplaced",
    "modelCompleted",
    "modelBlocked",
    "providerFailed",
    "providerAuthentication",
    "providerUsageLimit",
    "providerContextLimit",
    "admissionHeld",
    "tokenBudgetExhausted",
    "noProgressLimit",
    "turnInterrupted",
];

fn scope() -> ConversationActivityScope {
    ConversationActivityScope {
        conversation_id: "conversation".into(),
        run_id: "run".into(),
        turn_id: "turn".into(),
        host_epoch: HostEpoch(1),
        cursor: 4,
    }
}

fn goal(status: GoalStatus, reason: GoalStatusReason) -> GoalRecord {
    GoalRecord {
        schema_version: GOAL_SCHEMA_VERSION,
        binding: GoalBinding {
            goal_id: "goal".into(),
            conversation_id: AgentChatConversationId("conversation".into()),
        },
        revision: 3,
        status,
        reason,
        objective: "Ship it".into(),
        note: None,
        time_used_seconds: 0,
        active_since: (status == GoalStatus::Active).then_some(1),
        tokens_used: 0,
        token_budget: None,
        turns_without_progress: 0,
        accounted_through_ordinal: 0,
        created_at: 1,
        updated_at: 1,
    }
}

fn round_trips(fact: &ConversationActivityFact) {
    let stored = text(fact).unwrap();
    assert_eq!(&super::fact(&stored).unwrap(), fact);
    let wrapped = serde_json::json!({ "activity": value(fact).unwrap() }).to_string();
    assert_eq!(
        payload(&wrapped).unwrap()["activity"],
        serde_json::to_value(fact).unwrap()
    );
}

#[test]
fn every_stored_terminal_keeps_a_cause_the_released_version_can_read() {
    use TurnTerminalCause::*;
    for cause in [
        None,
        Some(Steered),
        Some(DeliveryUnprovable),
        Some(ProviderSessionUnavailable),
        Some(GentdRestarted),
        Some(StorageFull),
        Some(ProviderInterrupted),
    ] {
        let fact = ConversationActivityFact::Terminal {
            scope: scope(),
            phase: TurnPhase::Interrupted,
            cause,
        };
        let released: ReleasedTerminal = serde_json::from_str(&text(&fact).unwrap()).unwrap();
        assert_eq!(
            released.cause.is_none(),
            matches!(cause, None | Some(StorageFull | ProviderInterrupted))
        );
        round_trips(&fact);
    }
}

#[test]
fn every_stored_goal_keeps_a_status_and_reason_the_released_version_can_read() {
    for (status, reason) in [
        (GoalStatus::Active, GoalStatusReason::UserSet),
        (GoalStatus::Active, GoalStatusReason::ModelResumed),
        (GoalStatus::Paused, GoalStatusReason::NoProgressLimit),
        (GoalStatus::SetAside, GoalStatusReason::UserContinued),
        (GoalStatus::Cleared, GoalStatusReason::UserContinued),
        (GoalStatus::Complete, GoalStatusReason::UserCompleted),
    ] {
        let fact = ConversationActivityFact::GoalUpdated {
            scope: scope(),
            goal: goal(status, reason),
        };
        let stored: Value = serde_json::from_str(&text(&fact).unwrap()).unwrap();
        let goal = &stored["goal"];
        assert!(RELEASED_STATUSES.contains(&goal["status"].as_str().unwrap()));
        assert!(RELEASED_REASONS.contains(&goal["reason"].as_str().unwrap()));
        serde_json::from_value::<GoalRecord>(goal.clone())
            .unwrap()
            .validate()
            .unwrap();
        round_trips(&fact);
    }
}

#[test]
fn a_fact_written_before_the_split_is_still_read() {
    let fact = ConversationActivityFact::Terminal {
        scope: scope(),
        phase: TurnPhase::Interrupted,
        cause: Some(TurnTerminalCause::ProviderInterrupted),
    };
    let written = serde_json::to_string(&fact).unwrap();
    assert_eq!(super::fact(&written).unwrap(), fact);
}
