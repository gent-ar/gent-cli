use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use gent_protocol::{AgentChatProjectionDelta, ProjectionCursor, WireFrame, read_frame};
use gent_types::HostEpoch;
use tokio::io::duplex;

#[derive(Clone)]
struct Owner {
    epoch: Arc<AtomicU64>,
    commits: Arc<tokio::sync::watch::Sender<u64>>,
    catalogs: Arc<tokio::sync::watch::Sender<u64>>,
}

impl super::ProjectionFollowPort for Owner {
    fn wakes(&self, _: &str) -> tokio::sync::watch::Receiver<u64> {
        self.commits.subscribe()
    }

    fn host_epoch(&self) -> Result<HostEpoch, String> {
        Ok(HostEpoch(self.epoch.load(Ordering::SeqCst)))
    }

    fn command_catalogs(&self) -> tokio::sync::watch::Receiver<u64> {
        self.catalogs.subscribe()
    }

    fn projection_deltas(
        &self,
        _: &str,
        _: &ProjectionCursor,
        _: Option<&mut super::bounded::BoundedOutput>,
    ) -> Result<Vec<AgentChatProjectionDelta>, String> {
        Ok(Vec::new())
    }
}

fn follow(owner: &Owner, requested: Option<HostEpoch>) -> tokio::io::DuplexStream {
    let (client, server) = duplex(64 * 1024);
    tokio::spawn(super::serve(
        server,
        owner.clone(),
        "follow".into(),
        "conversation".into(),
        ProjectionCursor { value: 7 },
        None,
        requested,
    ));
    client
}

fn owner(epoch: u64) -> Owner {
    Owner {
        epoch: Arc::new(AtomicU64::new(epoch)),
        commits: Arc::new(tokio::sync::watch::channel(0).0),
        catalogs: Arc::new(tokio::sync::watch::channel(0).0),
    }
}

async fn ended(client: &mut tokio::io::DuplexStream) -> String {
    let WireFrame::Error { code, .. } =
        tokio::time::timeout(Duration::from_secs(5), read_frame(client))
            .await
            .unwrap()
            .unwrap()
    else {
        panic!("a follow whose owner restarted must end with a typed error frame");
    };
    code
}

#[tokio::test]
async fn a_follow_pinned_to_an_earlier_owner_ends_before_streaming_anything() {
    let mut client = follow(&owner(2), Some(HostEpoch(1)));
    assert_eq!(ended(&mut client).await, "projectionOwnerRestarted");
}

#[tokio::test]
async fn a_follow_ends_when_its_owner_restarts_even_though_no_cursor_moved() {
    let owner = owner(1);
    let mut client = follow(&owner, None);
    tokio::task::yield_now().await;
    owner.epoch.store(2, Ordering::SeqCst);
    owner.commits.send_modify(|revision| *revision += 1);
    assert_eq!(ended(&mut client).await, "projectionOwnerRestarted");
}
