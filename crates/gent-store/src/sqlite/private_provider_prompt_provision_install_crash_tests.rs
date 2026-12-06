use super::*;
use gent_ports::AgentChatPromptDispatchLedger;

fn restart(ledger: &SqliteLedger) {
    ledger.close_ingress(HostEpoch(1)).unwrap();
    ledger.fence_and_open(HostEpoch(1)).unwrap();
}

fn installer_snapshot(ledger: &SqliteLedger) -> (String, Vec<String>) {
    let connection = ledger.lock().unwrap();
    let receipt = connection.query_row("SELECT status||':'||payload_digest FROM receipts WHERE idempotency_key='provision-key'", [], |row| row.get(0)).unwrap();
    let events = connection.prepare("SELECT event_id||':'||kind||':'||payload FROM events WHERE receipt_id='provision-receipt' ORDER BY cursor").unwrap().query_map([], |row| row.get(0)).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
    (receipt, events)
}

fn woken(ledger: &SqliteLedger) -> Vec<String> {
    ledger
        .read_awaiting_agent_chat_prompts(None, "", 128)
        .unwrap()
        .into_iter()
        .map(|prompt| prompt.message.message_id)
        .collect()
}

#[test]
fn waking_held_prompts_reopens_an_interrupted_install_without_forging_old_owner_completion() {
    let (ledger, message, command, _, _) = reserved_prompt();
    let before = installer_snapshot(&ledger);
    assert!(woken(&ledger).is_empty());
    assert_eq!(dispatch_state(&ledger, &message), "provisioning");
    assert_eq!(
        installer_snapshot(&ledger),
        before,
        "same-epoch live install must remain owned"
    );
    restart(&ledger);
    assert_eq!(dispatch_state(&ledger, &message), "provisioning");
    assert_eq!(installer_snapshot(&ledger), before);
    assert_eq!(woken(&ledger), std::slice::from_ref(&message));
    assert_eq!(dispatch_state(&ledger, &message), "awaiting_readiness");
    let connection = ledger.lock().unwrap();
    let (epoch, payload): (u64, String) = connection
        .query_row(
            "SELECT host_epoch,payload FROM events WHERE kind='privatePromptProvisionRecovered'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(epoch, 2);
    let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(
        value["originalCommand"],
        serde_json::to_value(&command).unwrap()
    );
    assert_eq!(
        value["recoveryHostEpoch"],
        serde_json::to_value(HostEpoch(2)).unwrap()
    );
    assert_eq!(
        value["originalCommandFingerprint"],
        crate::sqlite::queries::command_fingerprint(&command).unwrap()
    );
    drop(connection);
    let recovered = installer_snapshot(&ledger);
    assert!(recovered.0.starts_with("unprovable:"));
    assert_eq!(recovered.1.len(), before.1.len() + 1);
    assert_eq!(recovered.1[0], before.1[0]);
    assert_eq!(woken(&ledger), [message]);
    assert_eq!(installer_snapshot(&ledger), recovered);
    assert!(
        ledger
            .claim_agent_chat_prompt_dispatch("successor", HostEpoch(2), AgentChatProvider::Codex)
            .unwrap()
            .is_none()
    );
}

#[test]
fn an_interrupted_install_without_exact_provenance_or_ownership_stays_installing() {
    for mutation in [
        "UPDATE receipts SET payload_digest='' WHERE idempotency_key='provision-key'",
        "UPDATE receipts SET status='settled' WHERE idempotency_key='provision-key'",
        "UPDATE receipts SET kind='' WHERE idempotency_key='provision-key'",
        "UPDATE events SET payload='{}' WHERE event_id='accepted'",
        "UPDATE events SET host_epoch=99 WHERE event_id='accepted'",
        "UPDATE agent_chat_prompt_dispatches SET coordinator_id='agent-owner',host_epoch=1",
        "UPDATE agent_chat_run_selections SET provider='claude'",
        "UPDATE turns SET phase='cancelled'",
        "INSERT INTO agent_chat_steer_targets(message_id,receipt_id,run_id,turn_id,state) SELECT message_id,'prompt-receipt',run_id,turn_id,'rejected' FROM agent_chat_prompt_receipts",
    ] {
        let (ledger, message, _, _, _) = reserved_prompt();
        ledger.lock().unwrap().execute(mutation, []).unwrap();
        restart(&ledger);
        assert!(woken(&ledger).is_empty(), "{mutation}");
        assert_eq!(
            dispatch_state(&ledger, &message),
            "provisioning",
            "{mutation}"
        );
    }
}
