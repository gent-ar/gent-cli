use std::time::Duration;

use gent_ports::ConversationStateLedger;
use gent_runtime::{RuntimeError, UsageLimitResumeService};
use gent_store::SqliteLedger;
use gent_types::HostEpoch;

use crate::goal_pursuit_host::IngressAdmission;
use crate::ordinary_lifecycle_cadence::OrdinaryPromptIngress;
use crate::ordinary_lifecycle_control::OrdinaryLifecycleControl;
use crate::startup::unix_millis;
use crate::workspace_git_gate::occupancy;

const COMMIT_SETTLE: Duration = Duration::from_millis(250);
const MIN_WAIT_MS: u64 = 1_000;
const MAX_WAIT_MS: u64 = 60_000;

#[derive(Clone, Debug)]
pub(crate) struct ConversationClockHost {
    ledger: SqliteLedger,
    resumes: UsageLimitResumeService<SqliteLedger>,
    ingress: OrdinaryPromptIngress<SqliteLedger>,
    host_epoch: HostEpoch,
}

impl ConversationClockHost {
    pub(crate) fn new(
        ledger: SqliteLedger,
        ingress: OrdinaryPromptIngress<SqliteLedger>,
        host_epoch: HostEpoch,
    ) -> Self {
        Self {
            resumes: UsageLimitResumeService::new(ledger.clone()),
            ledger,
            ingress,
            host_epoch,
        }
    }

    pub(crate) async fn run(self, control: OrdinaryLifecycleControl) {
        if control.wait_until_ready().await.is_err() {
            return;
        }
        let mut commits = self.ledger.commits();
        loop {
            commits.borrow_and_update();
            let host = self.clone();
            let deadline = match tokio::task::spawn_blocking(move || host.tick(unix_millis())).await
            {
                Ok(Ok(deadline)) => deadline,
                Ok(Err(error)) => {
                    eprintln!("conversation clock tick failed: {error}");
                    Some(0)
                }
                Err(_) => {
                    eprintln!("conversation clock task failed");
                    Some(0)
                }
            };
            let wait = clock_wait(deadline, unix_millis());
            tokio::select! {
                () = control.shutdown_requested() => return,
                changed = commits.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    tokio::time::sleep(COMMIT_SETTLE).await;
                }
                () = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {}
            }
        }
    }

    pub(crate) fn tick(&self, now_unix_ms: u64) -> Result<Option<u64>, RuntimeError> {
        self.ledger.wake_expired_snoozes(now_unix_ms)?;
        if let Ok(_permit) = self.ingress.acquire_prompt() {
            let mut admission = IngressAdmission(self.ingress.clone());
            for failure in self.resumes.tick(
                self.host_epoch,
                now_unix_ms,
                &mut admission,
                |conversation_id| occupancy::admit_conversation(&self.ledger, conversation_id),
            )? {
                eprintln!("a usage limit resume was dropped: {failure}");
            }
        }
        Ok(self.ledger.next_conversation_deadline()?)
    }
}

fn clock_wait(deadline: Option<u64>, now_unix_ms: u64) -> Option<Duration> {
    deadline.map(|deadline| {
        Duration::from_millis(
            deadline
                .saturating_sub(now_unix_ms)
                .clamp(MIN_WAIT_MS, MAX_WAIT_MS),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_far_deadline_is_rechecked_against_the_wall_clock_every_minute() {
        assert_eq!(clock_wait(None, 5), None);
        assert_eq!(
            clock_wait(Some(86_400_000), 0),
            Some(Duration::from_secs(60))
        );
        assert_eq!(clock_wait(Some(30_000), 0), Some(Duration::from_secs(30)));
        assert_eq!(clock_wait(Some(1), 500_000), Some(Duration::from_secs(1)));
    }
}
