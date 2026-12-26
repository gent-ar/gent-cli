use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use gent_ports::{
    AgentChatReadLedger, Ledger, NormalizedSessionBatchLedger, RunLease, RunSessionBinding,
};
use gent_protocol::{
    AgentChatProjectionDelta, AgentChatProjectionFrame, AgentChatTurnFollowFrame, ProjectionCursor,
    read_json_frame,
};
use gent_runtime::{TurnFollowRead, TurnFollowRequest};
use gent_types::{
    AgentChatConversationId, AgentChatRequestId, AgentChatRunId, HostEpoch,
    NormalizedProviderEvent, NormalizedSessionBatch, NormalizedSessionLifecycle,
    NormalizedTranscriptAppend, NormalizedTranscriptKind,
};
use tokio::io::duplex;

use super::{conversation, runtime};
use crate::{
    agent_chat_projection_transport::{self, ProjectionFollowPort, bounded::BoundedOutput},
    agent_chat_turn_follow::{self, TurnFollowPort},
    api::RuntimeApi,
    runtime_facade::RuntimeFacade,
};

#[derive(Clone)]
struct Counted {
    runtime: RuntimeFacade,
    reads: Arc<AtomicU64>,
}

impl ProjectionFollowPort for Counted {
    fn wakes(&self, conversation_id: &str) -> tokio::sync::watch::Receiver<u64> {
        ProjectionFollowPort::wakes(&self.runtime, conversation_id)
    }

    fn host_epoch(&self) -> Result<HostEpoch, String> {
        ProjectionFollowPort::host_epoch(&self.runtime)
    }

    fn projection_deltas(
        &self,
        conversation_id: &str,
        after_cursor: &ProjectionCursor,
        bounded: Option<&mut BoundedOutput>,
    ) -> Result<Vec<AgentChatProjectionDelta>, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.runtime
            .projection_deltas(conversation_id, after_cursor, bounded)
    }
}

impl TurnFollowPort for Counted {
    fn wakes(&self, conversation_id: &str) -> tokio::sync::watch::Receiver<u64> {
        TurnFollowPort::wakes(&self.runtime, conversation_id)
    }

    fn host_epoch(&self) -> Result<HostEpoch, String> {
        TurnFollowPort::host_epoch(&self.runtime)
    }

    fn read(&self, request: TurnFollowRequest) -> Result<TurnFollowRead, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let read = self.runtime.agent_chat_turn_follow(request);
        assert!(read.is_ok(), "{read:?}");
        read
    }
}

pub(super) struct LiveChat {
    pub(super) id: AgentChatConversationId,
    run_id: String,
    turn_id: String,
}

pub(super) fn live_chat(
    runtime: &RuntimeFacade,
    index: usize,
    workspace: &std::path::Path,
) -> LiveChat {
    let ledger = &runtime.transcript_import_ledger;
    let id = conversation(runtime, &format!("live-{index}"), workspace);
    let host_epoch = ledger.host_ingress().unwrap().epoch;
    let run_id = ledger.read_agent_chat_detail(&id.0).unwrap().current_run_id;
    ledger
        .claim_run_lease(&RunLease {
            run_id: run_id.clone(),
            coordinator_id: "daemon".into(),
            host_epoch,
        })
        .unwrap();
    ledger
        .save_run_session_binding(&RunSessionBinding {
            run_id: run_id.clone(),
            provider_session_id: format!("session-{index}"),
        })
        .unwrap();
    let turn_id = ledger
        .start_provider_turn(&id.0, &run_id, host_epoch)
        .unwrap();
    LiveChat {
        id,
        run_id,
        turn_id,
    }
}

pub(super) fn say(runtime: &RuntimeFacade, chat: &LiveChat, piece: &str) {
    let ledger = &runtime.transcript_import_ledger;
    let text = format!("piece {piece} ");
    ledger
        .append_normalized_session_batches(&[NormalizedSessionBatch {
            coordinator_id: "daemon".into(),
            conversation_id: chat.id.0.clone(),
            run_id: chat.run_id.clone(),
            turn_id: chat.turn_id.clone(),
            host_epoch: ledger.host_ingress().unwrap().epoch,
            lifecycle_event_id: format!("lifecycle-{}-{piece}", chat.id.0),
            lifecycle: NormalizedSessionLifecycle::Event {
                event: NormalizedProviderEvent::Output {
                    text: text.clone(),
                    is_partial: true,
                },
            },
            transcript: Some(NormalizedTranscriptAppend {
                event_id: format!("transcript-{}-{piece}", chat.id.0),
                turn_id: chat.turn_id.clone(),
                run_id: chat.run_id.clone(),
                kind: NormalizedTranscriptKind::AssistantMessage,
                text,
                is_partial: true,
            }),
            activity_event_id: None,
            activity: None,
        }])
        .unwrap();
}

fn follow_projection(port: &Counted, chat: &LiveChat) -> tokio::task::JoinHandle<String> {
    let (mut client, server) = duplex(1024 * 1024);
    tokio::spawn(agent_chat_projection_transport::serve(
        server,
        port.clone(),
        "projection".into(),
        chat.id.0.clone(),
        ProjectionCursor { value: 0 },
        None,
        None,
    ));
    tokio::spawn(async move {
        let mut text = String::new();
        while !text.ends_with("piece last ") {
            if let AgentChatProjectionFrame::Delta {
                delta: AgentChatProjectionDelta::Transcript { event, .. },
                ..
            } = read_json_frame(&mut client).await.unwrap()
            {
                text.push_str(&event.text);
            }
        }
        text
    })
}

fn follow_turn(port: &Counted, chat: &LiveChat) -> tokio::task::JoinHandle<String> {
    let (mut client, server) = duplex(1024 * 1024);
    tokio::spawn(agent_chat_turn_follow::serve(
        server,
        port.clone(),
        AgentChatRequestId("turn".into()),
        chat.id.clone(),
        AgentChatRunId(chat.run_id.clone()),
        chat.turn_id.clone(),
        0,
    ));
    tokio::spawn(async move {
        let mut text = String::new();
        while !text.ends_with("piece last ") {
            match read_json_frame(&mut client).await.unwrap() {
                AgentChatTurnFollowFrame::Event { event, .. } => text.push_str(&event.text),
                other => panic!("the turn follow ended after {text:?}: {other:?}"),
            }
        }
        text
    })
}

struct Fanout {
    commits: u64,
    reads: u64,
    spent: Duration,
}

async fn stream_to_followers(chats: usize, pieces: usize) -> Fanout {
    let directory = tempfile::tempdir().unwrap();
    let runtime = runtime(directory.path());
    let live = (0..chats)
        .map(|index| live_chat(&runtime, index, directory.path()))
        .collect::<Vec<_>>();
    let port = Counted {
        runtime: runtime.clone(),
        reads: Arc::default(),
    };
    let followers = live
        .iter()
        .flat_map(|chat| [follow_projection(&port, chat), follow_turn(&port, chat)])
        .collect::<Vec<_>>();
    while port.reads.load(Ordering::SeqCst) < 2 * chats as u64 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let before = (
        runtime.transcript_import_ledger.commit_count(),
        port.reads.load(Ordering::SeqCst),
    );
    let started = Instant::now();
    let writer = runtime.clone();
    let commits = tokio::task::spawn_blocking(move || {
        for index in 0..pieces {
            for chat in &live {
                say(&writer, chat, &index.to_string());
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let commits = writer.transcript_import_ledger.commit_count();
        for chat in &live {
            say(&writer, chat, "last");
        }
        commits
    })
    .await
    .unwrap();
    for follower in followers {
        let text = tokio::time::timeout(Duration::from_secs(60), follower)
            .await
            .expect("every follower receives its own conversation to the end")
            .unwrap();
        assert!(text.contains(&format!("piece {} ", pieces - 1)));
    }
    Fanout {
        commits: commits - before.0,
        reads: port.reads.load(Ordering::SeqCst) - before.1,
        spent: started.elapsed(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_is_read_only_by_the_followers_of_its_own_conversation() {
    let fanout = stream_to_followers(12, 10).await;
    println!(
        "follow fan-out: 12 live chats, {} commits, {} follower reads in {:?}",
        fanout.commits, fanout.reads, fanout.spent
    );
    assert!(
        fanout.reads <= 5 * (fanout.commits + 12),
        "{} commits caused {} follower reads",
        fanout.commits,
        fanout.reads
    );
}
