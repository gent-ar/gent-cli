use gent_ports::Ledger;
use gent_runtime::AttachmentService;
use gent_store::{FileAttachmentBlobs, SqliteLedger};
use gent_types::{
    AttachmentMetadata, AttachmentOperation, AttachmentState, AttachmentTransfer, Command, Event,
    HostEpoch, ReceiptId,
};
use sha2::{Digest, Sha256};

#[test]
fn staging_retries_then_commits_only_verified_content() {
    let directory = tempfile::tempdir().unwrap();
    let digest = format!("{:x}", Sha256::digest(b"hello"));
    let transfer = AttachmentTransfer {
        metadata: AttachmentMetadata {
            attachment_id: "attachment-1".into(),
            display_name: "notes.txt".into(),
            media_type: "text/plain".into(),
            byte_len: 5,
            digest_sha256: digest.clone(),
            storage_key: format!("sha256/{digest}"),
        },
        staging_key: "staging/attachment-1".into(),
        receipt_id: ReceiptId("receipt-1".into()),
        idempotency_key: "attachment-1".into(),
        host_epoch: HostEpoch(1),
        state: AttachmentState::Uploading,
        received_bytes: 0,
    };
    let ledger = SqliteLedger::in_memory().unwrap();
    let service = AttachmentService::new(
        ledger.clone(),
        FileAttachmentBlobs::open(directory.path()).unwrap(),
    );
    service.begin(&transfer).unwrap();
    let append_operation = operation(&transfer, "append");
    let mut wrong_operation = append_operation.clone();
    wrong_operation.transfer_receipt_id = ReceiptId("wrong-receipt".into());
    assert!(service.append(&wrong_operation, 0, b"hello").is_err());
    service.append(&append_operation, 0, b"hello").unwrap();
    service.append(&append_operation, 0, b"hello").unwrap();
    assert_eq!(
        service
            .commit(&operation(&transfer, "commit"))
            .unwrap()
            .state,
        AttachmentState::Available
    );
    assert_eq!(
        service
            .commit(&operation(&transfer, "commit"))
            .unwrap()
            .state,
        AttachmentState::Available
    );
    let events = ledger.read_event_page(0, 100).unwrap().events;
    assert_eq!(events.len(), 6);
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "attachmentSettled")
            .count(),
        3
    );
}

#[test]
fn separate_transfers_can_converge_on_one_content_address() {
    let directory = tempfile::tempdir().unwrap();
    let digest = format!("{:x}", Sha256::digest(b"same"));
    let service = AttachmentService::new(
        SqliteLedger::in_memory().unwrap(),
        FileAttachmentBlobs::open(directory.path()).unwrap(),
    );
    for id in ["attachment-1", "attachment-2"] {
        let transfer = AttachmentTransfer {
            metadata: AttachmentMetadata {
                attachment_id: id.into(),
                display_name: format!("{id}.txt"),
                media_type: "text/plain".into(),
                byte_len: 4,
                digest_sha256: digest.clone(),
                storage_key: format!("sha256/{digest}"),
            },
            staging_key: format!("staging/{id}"),
            receipt_id: ReceiptId(format!("receipt-{id}")),
            idempotency_key: id.into(),
            host_epoch: HostEpoch(1),
            state: AttachmentState::Uploading,
            received_bytes: 0,
        };
        service.begin(&transfer).unwrap();
        let append_operation = operation(&transfer, "append");
        service.append(&append_operation, 0, b"same").unwrap();
        assert_eq!(
            service
                .commit(&operation(&transfer, "commit"))
                .unwrap()
                .state,
            AttachmentState::Available
        );
    }
    assert!(directory.path().join("blobs").join(digest).exists());
}

#[test]
fn every_repeated_step_after_a_restart_returns_its_result_and_an_unfinished_one_is_finished() {
    let directory = tempfile::tempdir().unwrap();
    let digest = format!("{:x}", Sha256::digest(b"hello"));
    let ledger = SqliteLedger::open(directory.path().join("gent.db")).unwrap();
    let service = AttachmentService::new(
        ledger.clone(),
        FileAttachmentBlobs::open(directory.path()).unwrap(),
    );
    let mut transfer = AttachmentTransfer {
        metadata: AttachmentMetadata {
            attachment_id: "attachment-1".into(),
            display_name: "notes.txt".into(),
            media_type: "text/plain".into(),
            byte_len: 5,
            digest_sha256: digest.clone(),
            storage_key: format!("sha256/{digest}"),
        },
        staging_key: "staging/attachment-1".into(),
        receipt_id: ReceiptId("receipt-1".into()),
        idempotency_key: "attachment-1".into(),
        host_epoch: HostEpoch(1),
        state: AttachmentState::Uploading,
        received_bytes: 0,
    };
    let restart = |transfer: &mut AttachmentTransfer| {
        ledger.close_ingress(transfer.host_epoch).unwrap();
        transfer.host_epoch = ledger.fence_and_open(transfer.host_epoch).unwrap().epoch;
    };
    service.begin(&transfer).unwrap();
    service
        .append(&operation(&transfer, "first"), 0, b"he")
        .unwrap();
    restart(&mut transfer);
    assert_eq!(service.begin(&transfer).unwrap().received_bytes, 2);
    let first = operation(&transfer, "first");
    assert_eq!(service.append(&first, 0, b"he").unwrap().received_bytes, 2);
    assert!(service.append(&first, 0, b"no").is_err());
    let mut renamed = transfer.clone();
    renamed.metadata.byte_len = 6;
    assert!(service.begin(&renamed).is_err());
    service
        .append(&operation(&transfer, "second"), 2, b"llo")
        .unwrap();
    service.commit(&operation(&transfer, "commit")).unwrap();
    restart(&mut transfer);
    let events = ledger.read_event_page(0, 100).unwrap().events.len();
    let commit = operation(&transfer, "commit");
    assert_eq!(
        service.commit(&commit).unwrap().state,
        AttachmentState::Available
    );
    assert!(service.append(&first, 0, b"he").is_err());
    let first = operation(&transfer, "first");
    assert_eq!(service.append(&first, 0, b"he").unwrap().received_bytes, 5);
    assert_eq!(ledger.read_event_page(0, 100).unwrap().events.len(), events);
    let unfinished = operation(&transfer, "unfinished");
    let command = Command {
        receipt_id: unfinished.receipt_id.clone(),
        idempotency_key: unfinished.idempotency_key.clone(),
        host_epoch: unfinished.host_epoch,
        kind: "attachmentCommit".into(),
        payload: serde_json::json!({ "attachmentId": "attachment-1" }),
    };
    let accepted = Event {
        cursor: 0,
        event_id: "unfinished:accepted".into(),
        receipt_id: command.receipt_id.clone(),
        host_epoch: command.host_epoch,
        kind: "attachmentAccepted".into(),
        payload: command.payload.clone(),
    };
    ledger.claim_command(&command, &accepted).unwrap();
    restart(&mut transfer);
    assert_eq!(
        service
            .commit(&operation(&transfer, "unfinished"))
            .unwrap()
            .state,
        AttachmentState::Available
    );
}

fn operation(transfer: &AttachmentTransfer, kind: &str) -> AttachmentOperation {
    AttachmentOperation {
        attachment_id: transfer.metadata.attachment_id.clone(),
        transfer_receipt_id: transfer.receipt_id.clone(),
        transfer_idempotency_key: transfer.idempotency_key.clone(),
        receipt_id: ReceiptId(format!("{kind}-{}", transfer.metadata.attachment_id)),
        idempotency_key: format!("{kind}-{}", transfer.metadata.attachment_id),
        host_epoch: transfer.host_epoch,
    }
}
