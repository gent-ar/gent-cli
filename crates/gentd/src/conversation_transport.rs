//! Capability-gated, content-free conversation read extensions.

use gent_protocol::{
    CONVERSATION_CONTENT_CAPABILITY, CONVERSATION_INDEX_CAPABILITY, CONVERSATION_STATUS_CAPABILITY,
    CONVERSATION_TIMELINE_CAPABILITY, ConversationContentFrame, ConversationIndexFrame,
    ConversationStatusFrame, ConversationTimelineFrame, write_json_frame,
};
use gent_types::CapabilitySet;
use serde::Serialize;
use serde_json::Value;
use tokio::io::AsyncWrite;

use crate::api::RuntimeApi;
use crate::transport::{off_runtime, write_error};

pub(crate) mod state;

pub(crate) async fn dispatch<S, R>(
    stream: &mut S,
    runtime: &R,
    capabilities: &CapabilitySet,
    raw: &Value,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    R: RuntimeApi,
{
    if supports(capabilities, CONVERSATION_CONTENT_CAPABILITY) {
        if let Ok(ConversationContentFrame::Request {
            conversation_id,
            before,
            limit,
        }) = serde_json::from_value(raw.clone())
        {
            return answer(stream, runtime, move |runtime| {
                runtime
                    .conversation_content(&conversation_id, before, limit)
                    .map(ConversationContentFrame::Page)
            })
            .await;
        }
    }
    if supports(capabilities, CONVERSATION_STATUS_CAPABILITY) {
        if let Ok(ConversationStatusFrame::Request { conversation_id }) =
            serde_json::from_value(raw.clone())
        {
            return answer(stream, runtime, move |runtime| {
                runtime
                    .conversation_status(&conversation_id)
                    .map(ConversationStatusFrame::Status)
            })
            .await;
        }
    }
    if supports(capabilities, CONVERSATION_TIMELINE_CAPABILITY) {
        if let Ok(ConversationTimelineFrame::TimelineRequest { conversation_id }) =
            serde_json::from_value(raw.clone())
        {
            return answer(stream, runtime, move |runtime| {
                runtime
                    .conversation_timeline(&conversation_id)
                    .map(ConversationTimelineFrame::Timeline)
            })
            .await;
        }
    }
    if supports(capabilities, CONVERSATION_INDEX_CAPABILITY)
        && matches!(
            serde_json::from_value(raw.clone()),
            Ok(ConversationIndexFrame::Request)
        )
    {
        return answer(stream, runtime, |runtime| {
            runtime.conversations().map(ConversationIndexFrame::Index)
        })
        .await;
    }
    Ok(false)
}

async fn answer<S, R, F>(
    stream: &mut S,
    runtime: &R,
    read: impl FnOnce(R) -> Result<F, String> + Send + 'static,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>>
where
    S: AsyncWrite + Unpin,
    R: RuntimeApi,
    F: Serialize + Send + 'static,
{
    match off_runtime(runtime, read).await? {
        Ok(frame) => write_json_frame(stream, &frame).await?,
        Err(message) => write_error(stream, "invalidRequest", &message).await?,
    }
    Ok(true)
}

fn supports(capabilities: &CapabilitySet, capability: &str) -> bool {
    capabilities.0.iter().any(|item| item == capability)
}

#[cfg(test)]
mod collision_tests;

#[cfg(test)]
mod tests {
    use gent_protocol::{
        CONVERSATION_CONTENT_CAPABILITY, CONVERSATION_INDEX_CAPABILITY,
        CONVERSATION_STATUS_CAPABILITY, CONVERSATION_TIMELINE_CAPABILITY, ConversationContentFrame,
        ConversationIndexFrame, ConversationStatusFrame, ConversationTimelineFrame,
        DecisionRecoveryEvidence, DecisionSubmission, DependencyActionRequest,
        DependencyActionResult, DependencyPlan, DependencyPlanRequest, Hello,
        PublicRunInterruptRequest, PublicRunResponse, PublicRunResumeRequest,
        PublicRunStartRequest, WireFrame, read_frame, read_json_frame, write_frame,
        write_json_frame,
    };
    use gent_types::{
        CapabilitySet, Command, ConversationListItem, ConversationStatus, ConversationTimeline,
        DecisionCommand, DecisionSettlement, DoctorReport, EventPage, HostStatus, PROTOCOL_MAX,
        PROTOCOL_MIN, Receipt,
    };
    use std::{
        sync::{Arc, Mutex},
        thread::ThreadId,
    };

    use tokio::io::duplex;

    use crate::api::RuntimeApi;
    use crate::transport::serve_connection;

    #[derive(Clone, Default)]
    struct IndexRuntime {
        unavailable: bool,
        readers: Arc<Mutex<Vec<ThreadId>>>,
    }

    impl IndexRuntime {
        fn reading(&self) {
            self.readers
                .lock()
                .unwrap()
                .push(std::thread::current().id());
        }
    }

    impl RuntimeApi for IndexRuntime {
        fn capabilities(&self) -> Result<CapabilitySet, String> {
            Ok(CapabilitySet(vec![CONVERSATION_INDEX_CAPABILITY.into()]))
        }
        fn status(&self) -> Result<HostStatus, String> {
            Err("not used".into())
        }
        fn submit(&self, _: Command) -> Result<Receipt, String> {
            Err("not used".into())
        }
        fn read_event_page(&self, _: u64, _: usize) -> Result<EventPage, String> {
            Err("not used".into())
        }
        fn doctor(&self) -> DoctorReport {
            DoctorReport::empty()
        }
        fn dependency_plan(&self, _: DependencyPlanRequest) -> DependencyPlan {
            unreachable!()
        }
        fn dependency_action(
            &self,
            _: DependencyActionRequest,
        ) -> Result<DependencyActionResult, String> {
            unreachable!()
        }
        fn submit_decision(&self, _: DecisionCommand) -> Result<DecisionSubmission, String> {
            Err("not used".into())
        }
        fn apply_decision_recovery(
            &self,
            _: String,
            _: DecisionRecoveryEvidence,
        ) -> Result<DecisionSettlement, String> {
            Err("not used".into())
        }
        fn start_public_run(&self, _: PublicRunStartRequest) -> Result<PublicRunResponse, String> {
            Err("not used".into())
        }
        fn resume_public_run(
            &self,
            _: PublicRunResumeRequest,
        ) -> Result<PublicRunResponse, String> {
            Err("not used".into())
        }
        fn interrupt_public_run(
            &self,
            _: PublicRunInterruptRequest,
        ) -> Result<PublicRunResponse, String> {
            Err("not used".into())
        }
        fn conversation_status(&self, _: &str) -> Result<ConversationStatus, String> {
            self.reading();
            Err("not used".into())
        }
        fn conversations(&self) -> Result<Vec<ConversationListItem>, String> {
            self.reading();
            if self.unavailable {
                return Err("ledger unavailable".into());
            }
            Ok(vec![ConversationListItem {
                conversation_id: "conversation-1".into(),
                run_count: 1,
            }])
        }
        fn conversation_timeline(&self, _: &str) -> Result<ConversationTimeline, String> {
            self.reading();
            Err("not used".into())
        }
        fn conversation_content(
            &self,
            _: &str,
            _: Option<gent_types::ConversationContentCursor>,
            _: u16,
        ) -> Result<gent_types::ConversationContentPage, String> {
            self.reading();
            Err("not used".into())
        }
    }

    fn hello(capabilities: Vec<&str>) -> WireFrame {
        WireFrame::Hello(Hello {
            protocol_min: PROTOCOL_MIN,
            protocol_max: PROTOCOL_MAX,
            capabilities: CapabilitySet(capabilities.into_iter().map(str::to_owned).collect()),
        })
    }

    #[tokio::test]
    async fn index_is_negotiated_and_returns_only_content_free_items() {
        let (mut client, server) = duplex(1024);
        let task = tokio::spawn(serve_connection(server, IndexRuntime::default()));
        write_frame(&mut client, &hello(vec![CONVERSATION_INDEX_CAPABILITY]))
            .await
            .unwrap();
        assert!(matches!(
            read_frame(&mut client).await.unwrap(),
            WireFrame::Negotiated(answer) if answer.capabilities.0 == vec![CONVERSATION_INDEX_CAPABILITY]
        ));
        write_json_frame(&mut client, &ConversationIndexFrame::Request)
            .await
            .unwrap();
        assert!(matches!(
            read_json_frame::<_, ConversationIndexFrame>(&mut client).await.unwrap(),
            ConversationIndexFrame::Index(items)
                if items == vec![ConversationListItem { conversation_id: "conversation-1".into(), run_count: 1 }]
        ));
        drop(client);
        assert!(task.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn every_conversation_read_leaves_the_async_worker_free() {
        let capabilities = CapabilitySet(
            [
                CONVERSATION_CONTENT_CAPABILITY,
                CONVERSATION_STATUS_CAPABILITY,
                CONVERSATION_TIMELINE_CAPABILITY,
            ]
            .map(str::to_owned)
            .to_vec(),
        );
        let index = CapabilitySet(vec![CONVERSATION_INDEX_CAPABILITY.into()]);
        let conversation_id = "conversation-1".to_owned();
        for (capabilities, request) in [
            (
                &capabilities,
                serde_json::to_value(ConversationContentFrame::Request {
                    conversation_id: conversation_id.clone(),
                    before: None,
                    limit: 10,
                }),
            ),
            (
                &capabilities,
                serde_json::to_value(ConversationStatusFrame::Request {
                    conversation_id: conversation_id.clone(),
                }),
            ),
            (
                &capabilities,
                serde_json::to_value(ConversationTimelineFrame::TimelineRequest {
                    conversation_id,
                }),
            ),
            (
                &index,
                serde_json::to_value(ConversationIndexFrame::Request),
            ),
        ] {
            let request = request.unwrap();
            let runtime = IndexRuntime::default();
            let (_client, mut server) = duplex(1024);
            assert!(
                super::dispatch(&mut server, &runtime, capabilities, &request)
                    .await
                    .unwrap()
            );
            let readers = runtime.readers.lock().unwrap();
            assert_eq!(readers.len(), 1, "{request}");
            assert_ne!(readers[0], std::thread::current().id(), "{request}");
        }
    }

    #[tokio::test]
    async fn index_request_without_negotiated_capability_is_rejected() {
        let (mut client, server) = duplex(1024);
        let task = tokio::spawn(serve_connection(server, IndexRuntime::default()));
        write_frame(&mut client, &hello(Vec::new())).await.unwrap();
        let _ = read_frame(&mut client).await.unwrap();
        write_json_frame(&mut client, &ConversationIndexFrame::Request)
            .await
            .unwrap();
        assert!(matches!(
            read_frame(&mut client).await.unwrap(),
            WireFrame::Error { code, .. } if code == "invalidCommand"
        ));
        drop(client);
        assert!(task.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn index_runtime_failure_returns_a_protocol_error_without_side_effects() {
        let (mut client, server) = duplex(1024);
        let task = tokio::spawn(serve_connection(
            server,
            IndexRuntime {
                unavailable: true,
                ..IndexRuntime::default()
            },
        ));
        write_frame(&mut client, &hello(vec![CONVERSATION_INDEX_CAPABILITY]))
            .await
            .unwrap();
        let _ = read_frame(&mut client).await.unwrap();
        write_json_frame(&mut client, &ConversationIndexFrame::Request)
            .await
            .unwrap();
        assert!(matches!(
            read_frame(&mut client).await.unwrap(),
            WireFrame::Error { code, message } if code == "invalidRequest" && message == "ledger unavailable"
        ));
        drop(client);
        assert!(task.await.unwrap().is_ok());
    }
}
