use super::*;
use gent_ports::RunLifecycleFactLedger;
use gent_types::AgentChatProvider;

#[test]
fn send_now_targets_the_running_turn_a_client_reads_from_status_while_a_prompt_joins_it() {
    for provider in [AgentChatProvider::Claude, AgentChatProvider::Claurst] {
        let (ledger, conversation) = populate_for(SqliteLedger::in_memory().unwrap(), provider);
        let running = active_for(&ledger, &conversation, provider);
        let [first, second] =
            ["first", "second"].map(|key| prompt(&ledger, &conversation, key, Disposition::Queue));
        let active_turn = || ledger.run_active_turn(&running.run_id.0).unwrap();
        assert_eq!(
            active_turn(),
            Some(running.message.turn_id.clone()),
            "{provider:?}"
        );
        if provider == AgentChatProvider::Claude {
            assert_eq!(claim(&ledger, &running).unwrap().message, first.message);
        }
        assert_eq!(
            active_turn(),
            Some(running.message.turn_id.clone()),
            "{provider:?}"
        );
        let (_, _, interrupted) = ledger
            .steer_queued_agent_chat_prompt(
                &ReceiptId("second-steer".into()),
                HostEpoch(1),
                &conversation,
                &second.message.message_id,
            )
            .unwrap();
        assert_eq!(interrupted, active_turn(), "{provider:?}");
        finish(&ledger, &running);
        assert_eq!(active_turn(), None, "{provider:?}");
    }
}
