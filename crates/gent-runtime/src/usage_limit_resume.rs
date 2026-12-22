use gent_core::usage_limit_resume_prompt;
use gent_ports::{GoalLedger, LedgerError, UsageLimitResumeLedger};
use gent_types::{DueUsageLimitResume, GoalStatus, HostEpoch};

use crate::{
    GoalAuthority, GoalContinuationAdmission, GoalContinuationWake, GoalControl, GoalService,
    RuntimeError,
};

#[derive(Clone, Debug)]
pub struct UsageLimitResumeService<L> {
    goals: GoalService<L>,
    ledger: L,
}

impl<L: Clone> UsageLimitResumeService<L> {
    #[must_use]
    pub fn new(ledger: L) -> Self {
        Self {
            goals: GoalService::new(ledger.clone(), GoalAuthority::Approved),
            ledger,
        }
    }
}

impl<L: GoalLedger + UsageLimitResumeLedger> UsageLimitResumeService<L> {
    pub fn tick<H>(
        &self,
        host_epoch: HostEpoch,
        now_unix_ms: u64,
        admission: &mut dyn GoalContinuationAdmission,
        hold_workspace: impl Fn(&str) -> Result<H, LedgerError>,
    ) -> Result<Vec<String>, RuntimeError> {
        self.ledger.schedule_usage_limit_resumes(now_unix_ms)?;
        let mut failures = Vec::new();
        for due in self.ledger.due_usage_limit_resumes(now_unix_ms)? {
            let _workspace = hold_workspace(&due.conversation_id.0)?;
            match self.resume(&due, host_epoch, now_unix_ms, admission) {
                Ok(()) => {}
                Err(
                    error @ RuntimeError::Ledger(
                        LedgerError::IngressClosed { .. } | LedgerError::Busy(_),
                    ),
                ) => return Err(error),
                Err(error) => {
                    self.ledger.cancel_usage_limit_resume(&due)?;
                    failures.push(error.to_string());
                }
            }
        }
        Ok(failures)
    }

    fn resume(
        &self,
        due: &DueUsageLimitResume,
        host_epoch: HostEpoch,
        now_unix_ms: u64,
        admission: &mut dyn GoalContinuationAdmission,
    ) -> Result<(), RuntimeError> {
        let goal = self.ledger.current_goal(&due.conversation_id.0)?;
        match goal {
            Some(goal) if goal.status == GoalStatus::UsageLimited => {
                self.goals.control(
                    &due.conversation_id,
                    &goal.binding.goal_id,
                    goal.revision,
                    GoalControl::Resume,
                    host_epoch,
                    now_unix_ms / 1_000,
                )?;
                Ok(self.ledger.cancel_usage_limit_resume(due)?)
            }
            goal if due.goal_id.is_some()
                || goal
                    .as_ref()
                    .is_some_and(|goal| goal.status == GoalStatus::Active) =>
            {
                Ok(self.ledger.cancel_usage_limit_resume(due)?)
            }
            _ => {
                let Some(saved) = self.ledger.submit_usage_limit_resume(
                    due,
                    host_epoch,
                    usage_limit_resume_prompt(),
                )?
                else {
                    return Ok(());
                };
                admission
                    .admit(&GoalContinuationWake {
                        conversation_id: due.conversation_id.clone(),
                        run_id: saved.run_id,
                        receipt_id: saved.receipt.receipt_id,
                        message_id: saved.message.message_id,
                    })
                    .map_err(|reason| RuntimeError::Ledger(LedgerError::Invariant(reason)))
            }
        }
    }
}
