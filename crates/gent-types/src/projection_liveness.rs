use serde::{Deserialize, Serialize};

use crate::{
    AgentChatFailureCode, DecisionOutcome, DurableTurnPhase, HostEpoch, ToolPhase, TurnPhase,
    TurnTerminalCause, WorkPhase,
};

pub const GENTD_RESTARTED_TURN_NOTICE: &str =
    "Gentd restarted while this turn was running. Send the prompt again to continue.";
pub const GENTD_RESTARTED_COMMAND_NOTICE: &str =
    "Gentd restarted, which stopped a background command this turn had started.";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectionLiveness {
    pub owner_epoch: HostEpoch,
    pub live_turn: Option<LiveTurn>,
    pub live_work: Vec<LiveWork>,
    pub ended: Vec<EndedItem>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LiveTurn {
    pub run_id: String,
    pub turn_id: String,
    pub state: LiveTurnState,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LiveTurnState {
    Running,
    WaitingPermission,
    WaitingQuestion,
    Compacting,
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LiveWork {
    pub kind: LiveWorkKind,
    pub run_id: String,
    pub turn_id: Option<String>,
    pub work_id: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LiveWorkKind {
    Tool,
    Child,
    Command,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EndNotice {
    pub failure_code: AgentChatFailureCode,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SteerEndOutcome {
    Requeued,
    Rejected,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum EndedItem {
    Turn {
        run_id: String,
        turn_id: String,
        phase: TurnPhase,
        cause: Option<TurnTerminalCause>,
        notice: Option<EndNotice>,
        end_cursor: Option<u64>,
    },
    Tool {
        run_id: String,
        turn_id: String,
        tool_use_id: String,
        phase: ToolPhase,
        notice: Option<EndNotice>,
        end_cursor: Option<u64>,
    },
    Child {
        run_id: String,
        turn_id: Option<String>,
        child_id: String,
        phase: WorkPhase,
        end_cursor: Option<u64>,
    },
    Command {
        run_id: String,
        turn_id: Option<String>,
        command_id: String,
        phase: WorkPhase,
        end_cursor: Option<u64>,
    },
    Decision {
        run_id: String,
        turn_id: String,
        decision_id: String,
        outcome: DecisionOutcome,
        end_cursor: Option<u64>,
    },
    Steer {
        run_id: String,
        turn_id: String,
        message_id: String,
        receipt_id: String,
        outcome: SteerEndOutcome,
        reason: Option<String>,
    },
    LinkedConversation {
        child_conversation_id: String,
        phase: DurableTurnPhase,
    },
}
