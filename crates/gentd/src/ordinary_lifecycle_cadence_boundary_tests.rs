use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use async_trait::async_trait;
use gent_runtime::AgentChatReadService;
use gent_store::SqliteLedger;
use gent_types::AgentChatProvider;
use tokio::sync::{Notify, mpsc as async_mpsc};

use super::{AsyncOrdinaryLifecycleHost, OrdinaryLifecycleCadence, OrdinaryPromptIngress, pair};
use crate::ordinary_lifecycle_host::DriveFailure;
use crate::ordinary_lifecycle_router::{OrdinaryLifecycleHost, OrdinaryPublicLifecycleRouter};

type Commits = Arc<Mutex<Vec<&'static str>>>;

struct Host {
    armed: bool,
    commits: Commits,
    between: async_mpsc::UnboundedSender<()>,
    proceed: mpsc::Receiver<()>,
}

impl OrdinaryLifecycleHost for Host {
    fn provider(&self) -> AgentChatProvider {
        AgentChatProvider::Codex
    }

    fn arm_authority_recovery(&mut self) -> Result<(), ()> {
        self.armed = true;
        Ok(())
    }

    fn wake(&mut self) -> Result<(), ()> {
        Ok(())
    }

    fn drive(&mut self) -> Result<(), DriveFailure> {
        self.armed = false;
        self.commits.lock().unwrap().push("provider turn");
        self.between.send(()).unwrap();
        self.proceed.recv().unwrap();
        self.commits.lock().unwrap().push("prompt");
        Ok(())
    }

    fn needs_drive(&self) -> bool {
        self.armed
    }

    fn begin_shutdown_after_recovery(&mut self) -> Result<(), ()> {
        Ok(())
    }

    fn shutdown_complete(&self) -> bool {
        true
    }
}

#[derive(Debug)]
struct Claurst {
    driven: bool,
    commits: Commits,
    between: async_mpsc::UnboundedSender<()>,
    proceed: Arc<Notify>,
}

#[async_trait]
impl AsyncOrdinaryLifecycleHost for Claurst {
    async fn activate_recovery(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn drive_once(&mut self) -> Result<bool, DriveFailure> {
        if !std::mem::replace(&mut self.driven, true) {
            self.commits.lock().unwrap().push("provider turn");
            self.between.send(()).unwrap();
            self.proceed.notified().await;
            self.commits.lock().unwrap().push("prompt");
        }
        Ok(false)
    }

    async fn begin_shutdown_after_recovery(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn shutdown_complete(&self) -> bool {
        true
    }
}

fn cadence(
    hosts: Vec<Box<dyn OrdinaryLifecycleHost>>,
) -> (
    OrdinaryPromptIngress<SqliteLedger>,
    OrdinaryLifecycleCadence<SqliteLedger>,
) {
    let reads = AgentChatReadService::new(SqliteLedger::in_memory().unwrap());
    let router = OrdinaryPublicLifecycleRouter::new(reads, hosts).unwrap();
    let (_, ingress, cadence) = pair(Arc::new(Mutex::new(router)));
    (ingress, cadence)
}

async fn stop_lands_after_the_prompt(
    cadence: OrdinaryLifecycleCadence<SqliteLedger>,
    commits: Commits,
    mut between: async_mpsc::UnboundedReceiver<()>,
    proceed: impl FnOnce(),
) {
    let running = tokio::spawn(cadence.clone().run());
    between.recv().await.unwrap();
    let stopping = tokio::spawn({
        let commits = Arc::clone(&commits);
        async move {
            cadence
                .between_drives(move || commits.lock().unwrap().push("stopped"))
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(*commits.lock().unwrap(), ["provider turn"]);
    proceed();
    assert_eq!(stopping.await.unwrap(), Some(()));
    running.abort();
    assert_eq!(
        *commits.lock().unwrap(),
        ["provider turn", "prompt", "stopped"]
    );
}

#[tokio::test]
async fn writing_stops_only_after_a_settlement_in_progress_is_complete() {
    let commits = Commits::default();
    let (sender, between) = async_mpsc::unbounded_channel();
    let (proceed, held) = mpsc::channel();
    let (_, cadence) = cadence(vec![Box::new(Host {
        armed: false,
        commits: Arc::clone(&commits),
        between: sender,
        proceed: held,
    })]);
    stop_lands_after_the_prompt(cadence, commits, between, || proceed.send(()).unwrap()).await;
}

#[tokio::test]
async fn writing_stops_only_after_a_claurst_settlement_in_progress_is_complete() {
    let commits = Commits::default();
    let (sender, between) = async_mpsc::unbounded_channel();
    let proceed = Arc::new(Notify::new());
    let (ingress, cadence) = cadence(Vec::new());
    ingress
        .attach_async_claurst(Box::new(Claurst {
            driven: false,
            commits: Arc::clone(&commits),
            between: sender,
            proceed: Arc::clone(&proceed),
        }))
        .await
        .unwrap();
    stop_lands_after_the_prompt(cadence, commits, between, || proceed.notify_one()).await;
}

#[tokio::test(start_paused = true)]
async fn a_drive_that_never_ends_does_not_hold_the_stop_forever() {
    let (sender, mut between) = async_mpsc::unbounded_channel();
    let (ingress, cadence) = cadence(Vec::new());
    ingress
        .attach_async_claurst(Box::new(Claurst {
            driven: false,
            commits: Commits::default(),
            between: sender,
            proceed: Arc::new(Notify::new()),
        }))
        .await
        .unwrap();
    let running = tokio::spawn(cadence.clone().run());
    between.recv().await.unwrap();
    assert_eq!(cadence.between_drives(|| ()).await, None);
    running.abort();
}
