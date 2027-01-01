//! Daemon mapping for provider-neutral, durable `/goal` frames.

use gent_core::GoalRejection;
use gent_ports::LedgerError;
use gent_protocol::{GoalFrame, GoalRejectionCode};
use gent_runtime::{GoalControl, GoalResult, GoalService, RuntimeError};
use gent_store::SqliteLedger;
use gent_types::{AgentChatConversationId, HostEpoch};

pub(crate) fn exchange(
    service: &GoalService<SqliteLedger>,
    host_epoch: Option<HostEpoch>,
    frame: GoalFrame,
) -> GoalFrame {
    let request_id = frame.request_id().to_owned();
    let Some(host_epoch) = host_epoch else {
        return refused(request_id, GoalRejectionCode::GoalUnavailable);
    };
    match answer(service, host_epoch, frame) {
        Ok((conversation_id, result)) => reply(request_id, conversation_id, result),
        Err(error) => {
            eprintln!("goal request {request_id} was not applied: {error}");
            refused(request_id, rejection(&error))
        }
    }
}

fn answer(
    service: &GoalService<SqliteLedger>,
    host_epoch: HostEpoch,
    frame: GoalFrame,
) -> Result<(AgentChatConversationId, GoalResult), RuntimeError> {
    let now = crate::startup::unix_seconds();
    let (conversation_id, goal_id, expected_revision, control) = match frame {
        GoalFrame::Set {
            request_id,
            conversation_id,
            objective,
            token_budget,
        } => {
            let result = service.set(
                &request_id,
                &conversation_id,
                objective,
                token_budget,
                host_epoch,
                now,
            )?;
            return Ok((conversation_id, result));
        }
        GoalFrame::Read {
            conversation_id, ..
        } => {
            let result = service.current(&conversation_id)?;
            return Ok((conversation_id, result));
        }
        GoalFrame::Report {
            goal_id,
            outcome,
            note,
            ..
        } => {
            let result = service.report(&goal_id, outcome, note, host_epoch, now)?;
            let conversation_id = match &result {
                GoalResult::Goal(Some(goal)) => goal.binding.conversation_id.clone(),
                _ => AgentChatConversationId(String::new()),
            };
            return Ok((conversation_id, result));
        }
        GoalFrame::Pause {
            conversation_id,
            goal_id,
            expected_revision,
            ..
        } => (
            conversation_id,
            goal_id,
            expected_revision,
            GoalControl::Pause,
        ),
        GoalFrame::Resume {
            conversation_id,
            goal_id,
            expected_revision,
            ..
        } => (
            conversation_id,
            goal_id,
            expected_revision,
            GoalControl::Resume,
        ),
        GoalFrame::Complete {
            conversation_id,
            goal_id,
            expected_revision,
            ..
        } => (
            conversation_id,
            goal_id,
            expected_revision,
            GoalControl::Complete,
        ),
        GoalFrame::Clear {
            conversation_id,
            goal_id,
            expected_revision,
            ..
        } => (
            conversation_id,
            goal_id,
            expected_revision,
            GoalControl::Clear,
        ),
        GoalFrame::Goal { .. } | GoalFrame::Rejected { .. } => {
            return Ok((
                AgentChatConversationId(String::new()),
                GoalResult::Rejected(GoalRejection::InvalidValue),
            ));
        }
    };
    let result = service.control(
        &conversation_id,
        &goal_id,
        expected_revision,
        control,
        host_epoch,
        now,
    )?;
    Ok((conversation_id, result))
}

fn reply(
    request_id: String,
    conversation_id: AgentChatConversationId,
    result: GoalResult,
) -> GoalFrame {
    match result {
        GoalResult::Goal(goal) => GoalFrame::Goal {
            request_id,
            conversation_id,
            goal,
        },
        GoalResult::Rejected(rejection) => refused(request_id, code(rejection)),
        GoalResult::DeniedObserver => refused(request_id, GoalRejectionCode::GoalObserverDisabled),
    }
}

const fn refused(request_id: String, code: GoalRejectionCode) -> GoalFrame {
    GoalFrame::Rejected { request_id, code }
}

pub(crate) const fn rejection(error: &RuntimeError) -> GoalRejectionCode {
    match error {
        RuntimeError::Ledger(LedgerError::Rejected(
            gent_types::AgentChatRejection::ConversationNotFound
            | gent_types::AgentChatRejection::ConversationArchived,
        )) => GoalRejectionCode::GoalConversationMissing,
        _ => GoalRejectionCode::GoalUnavailable,
    }
}

const fn code(rejection: GoalRejection) -> GoalRejectionCode {
    match rejection {
        GoalRejection::InvalidValue => GoalRejectionCode::GoalInvalid,
        GoalRejection::Missing => GoalRejectionCode::GoalMissing,
        GoalRejection::RevisionMismatch => GoalRejectionCode::GoalRevisionMismatch,
        GoalRejection::NotActive => GoalRejectionCode::GoalNotActive,
        GoalRejection::NotResumable => GoalRejectionCode::GoalNotResumable,
        GoalRejection::BudgetExhausted => GoalRejectionCode::GoalBudgetExhausted,
        GoalRejection::NoActiveTurn => GoalRejectionCode::GoalNoActiveTurn,
    }
}

#[cfg(test)]
#[path = "goal_api_tests.rs"]
mod tests;
