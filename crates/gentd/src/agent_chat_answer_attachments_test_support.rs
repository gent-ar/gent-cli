use std::path::{Path, PathBuf};

use base64::Engine;
use gent_protocol::{
    AGENT_CHAT_ANSWER_ATTACHMENTS_CAPABILITY, AGENT_CHAT_PERMISSIONS_CAPABILITY, AttachmentFrame,
};
use gent_runtime::{
    AttachmentService,
    catalog::{RuntimeCapabilityFeature, RuntimeCapabilityProfile},
};
use gent_store::FileAttachmentBlobs;
use gent_types::{AttachmentMetadata, AttachmentOperation, AttachmentState, AttachmentTransfer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::*;
use crate::{CompatibilityAssessment, RuntimeFacade, runtime_facade::DaemonCompositionState};

pub(super) const ANSWERS: [&str; 2] = [
    AGENT_CHAT_PERMISSIONS_CAPABILITY,
    AGENT_CHAT_ANSWER_ATTACHMENTS_CAPABILITY,
];
pub(super) const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

pub(super) struct Desk {
    pub(super) data: tempfile::TempDir,
    pub(super) folder: tempfile::TempDir,
    pub(super) ledger: SqliteLedger,
    pub(super) decision: PermissionDecisionResponse,
    pub(super) written: CodexResponses,
    pub(super) runtime: RuntimeFacade,
}

impl Desk {
    pub(super) fn new(provider: AgentChatProvider) -> Self {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let profile = RuntimeCapabilityProfile::new([
            RuntimeCapabilityFeature::AgentChat,
            RuntimeCapabilityFeature::AgentChatPermissions,
        ]);
        let state =
            DaemonCompositionState::open(data.path(), &profile, CompatibilityAssessment::default())
                .unwrap();
        let ledger = state.ledger().clone();
        let decision = decision_in(
            &ledger,
            provider,
            "AskUserQuestion",
            Some(json!({"questions": [
                {"id": "layout", "question": "Which layout?", "options": [{"label": "Wide"}]},
                {"id": "notes", "question": "Anything else?"},
                {"id": "count", "question": "How many?", "valueType": "number"}
            ]})),
            folder.path().to_str().unwrap(),
        );
        let written = CodexResponses::default();
        let port = port_reading(
            &ledger,
            Box::new(CodexHost(Arc::clone(&written))),
            data.path().join("attachments"),
        );
        let runtime = RuntimeFacade::answering_with(state, Arc::new(port));
        Self {
            data,
            folder,
            ledger,
            decision,
            written,
            runtime,
        }
    }

    pub(super) fn upload(&self, id: &str, name: &str, media_type: &str, bytes: &[u8]) {
        let service = AttachmentService::new(
            self.ledger.clone(),
            FileAttachmentBlobs::open(self.data.path().join("attachments")).unwrap(),
        );
        let digest = hex::encode(Sha256::digest(bytes));
        let operation = |step: &str| AttachmentOperation {
            attachment_id: id.into(),
            transfer_receipt_id: ReceiptId(format!("{id}-begin")),
            transfer_idempotency_key: format!("{id}-begin"),
            receipt_id: ReceiptId(format!("{id}-{step}")),
            idempotency_key: format!("{id}-{step}"),
            host_epoch: HostEpoch(1),
        };
        let begin = AttachmentFrame::Begin {
            transfer: AttachmentTransfer {
                metadata: AttachmentMetadata {
                    attachment_id: id.into(),
                    display_name: name.into(),
                    media_type: media_type.into(),
                    byte_len: bytes.len() as u64,
                    digest_sha256: digest.clone(),
                    storage_key: format!("sha256/{digest}"),
                },
                staging_key: format!("staging/{id}"),
                receipt_id: ReceiptId(format!("{id}-begin")),
                idempotency_key: format!("{id}-begin"),
                host_epoch: HostEpoch(1),
                state: AttachmentState::Uploading,
                received_bytes: 0,
            },
        };
        let chunk = AttachmentFrame::Chunk {
            operation: operation("chunk"),
            offset: 0,
            data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        };
        let commit = AttachmentFrame::Commit {
            operation: operation("commit"),
        };
        for frame in [begin, chunk, commit] {
            crate::attachment_api::handle(&service, HostEpoch(1), frame).unwrap();
        }
    }

    pub(super) fn respond(&self, input: Value, attachments: Value) -> Value {
        let mut response = serde_json::to_value(&self.decision).unwrap();
        response["input"] = input;
        response["answerAttachments"] = attachments;
        json!({"type": "respond", "body": {
            "requestId": "answer", "receiptId": "receipt", "response": response
        }})
    }

    pub(super) fn waiting(&self) -> bool {
        let binding = &self.decision.binding;
        self.ledger
            .pending_permission(&binding.conversation_id, &binding.run_id)
            .unwrap()
            .is_some()
    }

    pub(super) fn saved(&self) -> Vec<PathBuf> {
        files(&self.folder.path().join(".gent/attachments"))
    }
}

pub(super) fn files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flat_map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}
