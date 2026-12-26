//! Capability-gated local attachment staging frames; they never carry source paths.

use gent_types::{AttachmentOperation, AttachmentTransfer};
use serde::{Deserialize, Serialize};

/// Negotiates local daemon-owned attachment staging, not provider injection.
pub const ATTACHMENTS_CAPABILITY: &str = "attachments-v1";
pub const ATTACHMENT_READ_CAPABILITY: &str = "attachment-read-v1";

/// Additive attachment transfer frames used after the regular hello negotiation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "type",
    content = "body",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AttachmentFrame {
    Begin {
        transfer: AttachmentTransfer,
    },
    Chunk {
        operation: AttachmentOperation,
        offset: u64,
        data_base64: String,
    },
    Commit {
        operation: AttachmentOperation,
    },
    Resume {
        attachment_id: String,
    },
    Transfer {
        transfer: AttachmentTransfer,
    },
    Error {
        code: String,
        message: String,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "type",
    content = "body",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AttachmentReadFrame {
    ReadAttachment {
        request_id: String,
        conversation_id: String,
        attachment_id: String,
    },
    AttachmentChunk {
        request_id: String,
        offset: u64,
        data_base64: String,
    },
    AttachmentRead {
        request_id: String,
        attachment_id: String,
        byte_len: u64,
        digest_sha256: String,
    },
}

#[cfg(test)]
mod tests {
    use super::{ATTACHMENTS_CAPABILITY, AttachmentFrame, AttachmentReadFrame};

    #[test]
    fn read_frames_use_the_upload_chunk_field_names() {
        let chunk = AttachmentReadFrame::AttachmentChunk {
            request_id: "read-1".into(),
            offset: 0,
            data_base64: "aGVsbG8=".into(),
        };
        let value = serde_json::to_value(&chunk).unwrap();
        assert_eq!(value["type"], "attachmentChunk");
        assert_eq!(value["body"]["dataBase64"], "aGVsbG8=");
        assert_eq!(value["body"]["offset"], 0);
        let request: AttachmentReadFrame = serde_json::from_value(serde_json::json!({
            "type": "readAttachment",
            "body": {"requestId": "read-1", "conversationId": "c", "attachmentId": "a"}
        }))
        .unwrap();
        assert!(matches!(
            request,
            AttachmentReadFrame::ReadAttachment { .. }
        ));
    }

    #[test]
    fn chunk_contract_has_no_source_path_field() {
        let frame = AttachmentFrame::Chunk {
            operation: gent_types::AttachmentOperation {
                attachment_id: "attachment-1".into(),
                transfer_receipt_id: gent_types::ReceiptId("begin-receipt-1".into()),
                transfer_idempotency_key: "begin-attachment-1".into(),
                receipt_id: gent_types::ReceiptId("receipt-1".into()),
                idempotency_key: "append-attachment-1".into(),
                host_epoch: gent_types::HostEpoch(1),
            },
            offset: 0,
            data_base64: "aGVsbG8=".into(),
        };
        let value = serde_json::to_value(&frame).unwrap();
        assert_eq!(value["type"], "chunk");
        assert!(value["body"].get("path").is_none());
        assert_eq!(value["body"]["dataBase64"], "aGVsbG8=");
        assert_eq!(
            value["body"]["operation"]["transferReceiptId"],
            "begin-receipt-1"
        );
        assert_eq!(value["body"]["operation"]["receiptId"], "receipt-1");
        assert_eq!(ATTACHMENTS_CAPABILITY, "attachments-v1");
    }
}
