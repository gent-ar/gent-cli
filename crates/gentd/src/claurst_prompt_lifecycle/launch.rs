use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use gent_ports::{ClaurstPromptAttachment, ClaurstSourceId, PrivateClaurstBridge};
use gent_runtime::AgentChatPromptDispatchResult;
use gent_types::{AgentChatPromptSaved, AgentChatProvider};
use tokio::sync::oneshot::{self, error::TryRecvError};
use tokio::task::JoinHandle;

use super::compaction::Work;
use super::{ActivePrompt, ClaurstLifecycleLedger, ClaurstPromptLifecycle, display};
use crate::{
    claurst_runtime_factory::ClaurstRuntimeFactory, ordinary_lifecycle_host::DriveFailure,
};

#[derive(Debug)]
pub(super) struct Launch {
    pub(super) attachments: Vec<ClaurstPromptAttachment>,
    pub(super) without_attachments: bool,
}

#[derive(Debug)]
pub(super) struct Launching {
    launch: Launch,
    runtime: oneshot::Receiver<Result<(), String>>,
}

struct Delivery<T>(Option<oneshot::Sender<T>>);

impl<T> Drop for Delivery<T> {
    fn drop(&mut self) {
        self.0.take();
        gent_drivers::provider_activity::signal();
    }
}

pub(super) fn signalled<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
) -> (JoinHandle<()>, oneshot::Receiver<T>) {
    let (sender, receiver) = oneshot::channel();
    let delivery = Delivery(Some(sender));
    let task = tokio::spawn(async move {
        let mut delivery = delivery;
        let output = work.await;
        if let Some(sender) = delivery.0.take() {
            let _ = sender.send(output);
        }
    });
    (task, receiver)
}

impl<L, B, F> ClaurstPromptLifecycle<L, B, F>
where
    L: ClaurstLifecycleLedger,
    B: PrivateClaurstBridge,
    F: ClaurstRuntimeFactory,
{
    pub(super) async fn claim_and_start(&mut self) -> Result<bool, DriveFailure>
    where
        L: 'static,
    {
        let running = self
            .active
            .values()
            .map(|active| active.saved.run_id.clone())
            .collect::<Vec<_>>();
        let coordinator_id = self.coordinator_id.clone();
        let host_epoch = self.host_epoch;
        let result = crate::transport::off_runtime(&self.dispatches, move |dispatches| {
            dispatches.claim_excluding_runs(
                &coordinator_id,
                host_epoch,
                AgentChatProvider::Claurst,
                &running,
            )
        })
        .await
        .map_err(|error| DriveFailure::Failed(display(error)))?;
        match result {
            Err(gent_runtime::RuntimeError::Ledger(gent_ports::LedgerError::Busy(_))) => {
                // Retry the unclaimed work without blocking IPC or stopping the cadence.
                tokio::time::sleep(crate::ordinary_lifecycle_cadence::ACTIVE_POLL_INTERVAL).await;
                Ok(true)
            }
            Err(error) => Err(error.into()),
            Ok(AgentChatPromptDispatchResult::Empty) if self.dispatches.holds_launches() => {
                tokio::time::sleep(crate::ordinary_lifecycle_cadence::ACTIVE_POLL_INTERVAL).await;
                Ok(true)
            }
            Ok(
                AgentChatPromptDispatchResult::DeniedObserver
                | AgentChatPromptDispatchResult::Empty,
            ) => Ok(false),
            Ok(AgentChatPromptDispatchResult::Claimed(saved)) => {
                let result = self.start_claimed((*saved).clone()).await;
                if matches!(result, Err(DriveFailure::StorageFull)) {
                    self.storage_blocked = Some(*saved);
                }
                result
            }
        }
    }

    pub(super) fn attachment_prompt(
        &self,
        saved: &AgentChatPromptSaved,
        text: &str,
        attachments: &[ClaurstPromptAttachment],
        summarizer: Option<&Arc<dyn crate::claurst_runtime_factory::ContextSummarizer>>,
    ) -> Result<String, DriveFailure> {
        let workspace = self
            .ledger
            .agent_chat_workspace_for_run(&saved.message.conversation_id, &saved.run_id.0)
            .map_err(DriveFailure::from)?;
        let history_input_bytes = summarizer.map_or(
            gent_drivers::conversation_context_input::MAX_FRESH_CONTEXT_INPUT_BYTES,
            |summarizer| summarizer.window().history_input_bytes,
        );
        crate::provider_attachments::prompt_with_files(
            text,
            attachments.iter().map(|attachment| {
                (
                    attachment.display_name.as_str(),
                    attachment.media_type.as_str(),
                    attachment.bytes.as_slice(),
                )
            }),
            std::path::Path::new(&workspace.canonical_path),
            history_input_bytes / 2,
        )
        .map_err(DriveFailure::from)
    }

    pub(super) async fn launch_runtime(
        &mut self,
        saved: AgentChatPromptSaved,
        source_id: ClaurstSourceId,
        launch: Launch,
    ) -> Result<bool, DriveFailure> {
        let runtime = Arc::clone(&self.runtime);
        let busy = self.busy_conversations();
        let prompt = saved.clone();
        let mut ensure = Box::pin(async move { runtime.ensure_for_prompt(&prompt, &busy).await });
        let ready = ensure
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        if let Poll::Ready(launched) = ready {
            return self
                .start_launched(saved, source_id, launch, launched)
                .await;
        }
        let (_, runtime) = signalled(ensure);
        self.active.insert(
            source_id,
            ActivePrompt {
                saved,
                work: Work::Launching(Launching { launch, runtime }),
            },
        );
        Ok(true)
    }

    pub(super) async fn drain_launch(
        &mut self,
        source_id: &ClaurstSourceId,
    ) -> Result<bool, DriveFailure> {
        let received = match self
            .active
            .get_mut(source_id)
            .map(|active| &mut active.work)
        {
            Some(Work::Launching(launching)) => launching.runtime.try_recv(),
            _ => return Ok(false),
        };
        if matches!(received, Err(TryRecvError::Empty)) {
            return Ok(false);
        }
        let Some(ActivePrompt {
            saved,
            work: Work::Launching(Launching { launch, .. }),
        }) = self.active.remove(source_id)
        else {
            return Err("finished Claurst launch is no longer active".into());
        };
        let launched = received
            .unwrap_or_else(|_| Err("local Claurst startup worker stopped unexpectedly".into()));
        self.start_launched(saved, source_id.clone(), launch, launched)
            .await
    }
}

impl<L, B, F> ClaurstPromptLifecycle<L, B, F>
where
    L: ClaurstLifecycleLedger,
{
    #[must_use]
    pub(crate) fn with_launch_observer(
        mut self,
        observer: std::sync::Arc<dyn gent_runtime::PromptLaunchObserver>,
    ) -> Self {
        self.dispatches = self.dispatches.observed_by(observer);
        self
    }
}
