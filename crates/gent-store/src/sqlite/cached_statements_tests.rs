use gent_ports::{AgentChatProjectionLedger, NormalizedSessionBatchLedger};
use gent_types::AgentChatConversationId;
use rusqlite::StatementStatus;

use crate::sqlite::{
    SqliteLedger,
    hidden_turns::HIDDEN,
    normalized_session_ledger_tests::{batch, output, prepare},
    queries::{APPEND_EVENT, FIND_EVENT, HOST_INGRESS},
    stream_fragments::RECORDED_PARTIAL,
};

#[test]
fn recording_a_fragment_and_following_it_keep_their_statements_compiled() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let turn_id = prepare(&ledger);
    ledger
        .append_normalized_session_batches(&[batch(turn_id.clone()), output(&turn_id, 0)])
        .unwrap();
    ledger
        .agent_chat_projection_page(&AgentChatConversationId("conversation-a".into()), 0, 100)
        .unwrap();

    let connection = ledger.lock().unwrap();
    for query in [
        APPEND_EVENT,
        FIND_EVENT,
        HOST_INGRESS,
        RECORDED_PARTIAL,
        HIDDEN,
    ] {
        let statement = connection.prepare_cached(query).unwrap();
        assert!(statement.get_status(StatementStatus::Run) > 0, "{query}");
    }
}
