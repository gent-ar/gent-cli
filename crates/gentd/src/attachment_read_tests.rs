use base64::Engine;
use gent_ports::AgentChatPromptLedger;
use gent_protocol::{
    ATTACHMENT_READ_CAPABILITY, AgentChatIntentFrame, AttachmentFrame, Hello, WireFrame,
    read_frame, read_json_frame, write_frame, write_json_frame,
};
use gent_runtime::catalog::{RuntimeCapabilityFeature, RuntimeCapabilityProfile};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationId, AgentChatEffort, AgentChatMode, AgentChatPromptCreate,
    AgentChatPromptDisposition, AgentChatProvider, AgentChatRequestId, AgentChatSelection,
    AttachmentMetadata, AttachmentOperation, AttachmentState, AttachmentTransfer, CapabilitySet,
    PROTOCOL_MAX, PROTOCOL_MIN, ReceiptId,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{DuplexStream, duplex};

use crate::{
    CompatibilityAssessment, RuntimeFacade, api::RuntimeApi, attachment_api,
    runtime_facade::DaemonCompositionState,
};

const CHUNK: usize = 256 * 1024;

struct Desk {
    data: tempfile::TempDir,
    workspace: tempfile::TempDir,
    ledger: SqliteLedger,
    runtime: RuntimeFacade,
}

impl Desk {
    fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let state = DaemonCompositionState::open(
            data.path(),
            &RuntimeCapabilityProfile::new([RuntimeCapabilityFeature::AgentChat]),
            CompatibilityAssessment::default(),
        )
        .unwrap();
        let ledger = state.ledger().clone();
        let runtime = RuntimeFacade::from_state(state, None).unwrap();
        Self {
            data,
            workspace: tempfile::tempdir().unwrap(),
            ledger,
            runtime,
        }
    }

    fn conversation(&self, key: &str) -> AgentChatConversationId {
        let created = self
            .runtime
            .agent_chat_intent(AgentChatIntentFrame::CreateConversation {
                account_id: None,
                temporary: false,
                request_id: AgentChatRequestId(format!("create-{key}")),
                receipt_id: ReceiptId(format!("create-receipt-{key}")),
                workspace_path: self.workspace.path().display().to_string(),
                selection: Some(AgentChatSelection {
                    provider: AgentChatProvider::Codex,
                    model: "gpt-5.6".into(),
                    effort: AgentChatEffort::High,
                    mode: AgentChatMode::Agent,
                }),
            })
            .unwrap();
        let [
            AgentChatIntentFrame::Created {
                conversation_id, ..
            },
        ] = created.as_slice()
        else {
            panic!("conversation creation must return its identity");
        };
        conversation_id.clone()
    }

    fn upload(&self, id: &str, bytes: &[u8]) -> String {
        let attachments = self.runtime.attachments().unwrap();
        let epoch = self.runtime.status().unwrap().host_epoch;
        let digest = hex::encode(Sha256::digest(bytes));
        let operation = |step: String| AttachmentOperation {
            attachment_id: id.into(),
            transfer_receipt_id: ReceiptId(format!("{id}-begin")),
            transfer_idempotency_key: format!("{id}-begin"),
            receipt_id: ReceiptId(format!("{id}-{step}")),
            idempotency_key: format!("{id}-{step}"),
            host_epoch: epoch,
        };
        let begin = AttachmentFrame::Begin {
            transfer: AttachmentTransfer {
                metadata: AttachmentMetadata {
                    attachment_id: id.into(),
                    display_name: "shot.png".into(),
                    media_type: "image/png".into(),
                    byte_len: bytes.len() as u64,
                    digest_sha256: digest.clone(),
                    storage_key: format!("sha256/{digest}"),
                },
                staging_key: format!("staging/{id}"),
                receipt_id: ReceiptId(format!("{id}-begin")),
                idempotency_key: format!("{id}-begin"),
                host_epoch: epoch,
                state: AttachmentState::Uploading,
                received_bytes: 0,
            },
        };
        attachment_api::handle(attachments, epoch, begin).unwrap();
        for (index, chunk) in bytes.chunks(CHUNK).enumerate() {
            let frame = AttachmentFrame::Chunk {
                operation: operation(format!("chunk-{index}")),
                offset: (index * CHUNK) as u64,
                data_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
            };
            attachment_api::handle(attachments, epoch, frame).unwrap();
        }
        let commit = AttachmentFrame::Commit {
            operation: operation("commit".into()),
        };
        attachment_api::handle(attachments, epoch, commit).unwrap();
        digest
    }

    fn send(&self, conversation_id: &AgentChatConversationId, attachment_id: &str) {
        self.ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(format!("prompt-{attachment_id}")),
                receipt_id: ReceiptId(format!("prompt-receipt-{attachment_id}")),
                host_epoch: self.runtime.status().unwrap().host_epoch,
                conversation_id: conversation_id.clone(),
                disposition: AgentChatPromptDisposition::Send,
                text: "look".into(),
                attachment_ids: vec![attachment_id.into()],
                tool_source_ids: vec![],
            })
            .unwrap();
    }

    async fn client(&self) -> DuplexStream {
        let (mut client, server) = duplex(4 * 1024 * 1024);
        tokio::spawn(crate::transport::serve_connection(
            server,
            self.runtime.clone(),
        ));
        let capabilities = CapabilitySet(vec![ATTACHMENT_READ_CAPABILITY.into()]);
        let hello = Hello {
            protocol_min: PROTOCOL_MIN,
            protocol_max: PROTOCOL_MAX,
            capabilities: capabilities.clone(),
        };
        write_frame(&mut client, &WireFrame::Hello(hello))
            .await
            .unwrap();
        let WireFrame::Negotiated(negotiated) = read_frame(&mut client).await.unwrap() else {
            panic!("expected a negotiation");
        };
        assert_eq!(negotiated.capabilities, capabilities);
        client
    }
}

fn read_request(conversation_id: &AgentChatConversationId, attachment_id: &str) -> Value {
    json!({"type": "readAttachment", "body": {
        "requestId": "read-1", "conversationId": conversation_id.0, "attachmentId": attachment_id
    }})
}

async fn read_all(client: &mut DuplexStream, request: &Value) -> (Vec<Value>, Value) {
    write_json_frame(client, request).await.unwrap();
    let mut chunks = Vec::new();
    loop {
        let frame: Value = read_json_frame(client).await.unwrap();
        if frame["type"] != "attachmentChunk" {
            return (chunks, frame);
        }
        chunks.push(frame);
    }
}

fn decoded(chunks: &[Value]) -> Vec<Vec<u8>> {
    chunks
        .iter()
        .map(|chunk| {
            base64::engine::general_purpose::STANDARD
                .decode(chunk["body"]["dataBase64"].as_str().unwrap())
                .unwrap()
        })
        .collect()
}

#[test]
fn an_agent_chat_runtime_advertises_attachment_reads() {
    let desk = Desk::new();
    let capabilities = desk.runtime.capabilities().unwrap();
    assert!(
        capabilities
            .0
            .iter()
            .any(|item| item == "attachment-read-v1")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sent_attachment_reads_back_as_its_exact_bytes() {
    let desk = Desk::new();
    let chat = desk.conversation("owner");
    let bytes = b"\x89PNG\r\n\x1a\nimage".to_vec();
    let digest = desk.upload("shot-1", &bytes);
    desk.send(&chat, "shot-1");
    let mut client = desk.client().await;

    let (chunks, end) = read_all(&mut client, &read_request(&chat, "shot-1")).await;

    assert_eq!(decoded(&chunks), vec![bytes.clone()]);
    assert_eq!(chunks[0]["body"]["offset"], 0);
    assert_eq!(chunks[0]["body"]["requestId"], "read-1");
    assert_eq!(
        end,
        json!({"type": "attachmentRead", "body": {
            "requestId": "read-1", "attachmentId": "shot-1",
            "byteLen": bytes.len(), "digestSha256": digest
        }})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blob_larger_than_one_chunk_streams_in_upload_sized_chunks() {
    let desk = Desk::new();
    let chat = desk.conversation("owner");
    let bytes: Vec<u8> = (0..CHUNK * 2 + 1000)
        .map(|index| u8::try_from(index % 251).unwrap())
        .collect();
    desk.upload("large", &bytes);
    desk.send(&chat, "large");
    let mut client = desk.client().await;

    let (chunks, end) = read_all(&mut client, &read_request(&chat, "large")).await;

    let offsets: Vec<_> = chunks
        .iter()
        .map(|chunk| chunk["body"]["offset"].clone())
        .collect();
    assert_eq!(offsets, [json!(0), json!(CHUNK), json!(CHUNK * 2)]);
    let parts = decoded(&chunks);
    assert!(parts.iter().all(|part| part.len() <= CHUNK));
    assert_eq!(parts.concat(), bytes);
    assert_eq!(end["body"]["byteLen"], bytes.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_are_refused_outside_the_conversation_and_for_unknown_ids() {
    let desk = Desk::new();
    let owner = desk.conversation("owner");
    let other = desk.conversation("other");
    desk.upload("shot-1", b"owner image");
    desk.send(&owner, "shot-1");
    let mut client = desk.client().await;

    let (chunks, foreign) = read_all(&mut client, &read_request(&other, "shot-1")).await;
    assert_eq!(chunks, Vec::<Value>::new());
    assert_eq!(foreign["type"], "error");
    assert_eq!(foreign["body"]["code"], "attachmentNotInConversation");

    let (chunks, missing) = read_all(&mut client, &read_request(&owner, "nothing")).await;
    assert_eq!(chunks, Vec::<Value>::new());
    assert_eq!(missing["body"]["code"], "attachmentNotFound");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blob_that_no_longer_matches_its_digest_is_refused() {
    let desk = Desk::new();
    let chat = desk.conversation("owner");
    let digest = desk.upload("shot-1", b"original image");
    desk.send(&chat, "shot-1");
    let blob = desk.data.path().join("attachments/blobs").join(&digest);
    std::fs::write(blob, b"tampered image").unwrap();
    let mut client = desk.client().await;

    let (chunks, end) = read_all(&mut client, &read_request(&chat, "shot-1")).await;

    assert_eq!(chunks, Vec::<Value>::new());
    assert_eq!(end["body"]["code"], "attachmentUnverified");
}
