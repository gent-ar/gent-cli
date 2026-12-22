use gent_ports::LedgerError;
use gent_types::{
    AgentChatSelection, AgentChatSelectionApplication, AgentChatSelectionSettlement,
    AgentChatSelectionSwitch, AgentChatSelectionSwitched, Command, ContextPolicy,
    ConversationActivityFact, ConversationActivityScope, Receipt, ReceiptId, ReceiptStatus,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::super::SqliteLedger;
use super::super::agent_chat_queue_activity::append_activity;
use super::super::agent_chat_runs::changes_account;
use super::super::queries::{find_receipt, insert_receipt, receipt_matches_command, storage_error};
use super::{effort, mode};

const KIND: &str = "agentChatSelectionActivity";

fn applies(
    transaction: &Transaction<'_>,
    switch: &AgentChatSelectionSwitch,
) -> Result<bool, LedgerError> {
    if switch.context_policy != ContextPolicy::Preserve {
        return Ok(false);
    }
    if changes_account(
        transaction,
        &switch.parent_run_id.0,
        switch.account_id.as_deref(),
    )? {
        return Ok(false);
    }
    let current = run_selection(transaction, &switch.parent_run_id.0)?;
    Ok(current.provider == switch.selection.provider && current != switch.selection)
}

pub(super) fn replay(
    transaction: &Transaction<'_>,
    switch: &AgentChatSelectionSwitch,
    command: &Command,
) -> Result<Option<AgentChatSelectionSwitched>, LedgerError> {
    let Some(receipt) = find_receipt(transaction, &switch.idempotency_key)? else {
        return Ok(None);
    };
    if !receipt_matches_command(transaction, command)? {
        return Err(LedgerError::Invariant(
            "agent chat switch idempotency key is owned by another command".into(),
        ));
    }
    let boundary = super::switch::context_boundary(
        transaction,
        &switch.conversation_id.0,
        switch.context_policy,
    )?;
    Ok(Some(switched(receipt, switch, boundary)))
}

pub(super) fn switch(
    transaction: &Transaction<'_>,
    switch: &AgentChatSelectionSwitch,
    command: &Command,
    context_through_ordinal: u64,
) -> Result<Option<AgentChatSelectionSwitched>, LedgerError> {
    if !applies(transaction, switch)? {
        return Ok(None);
    }
    let run_id = &switch.parent_run_id.0;
    let previous = run_selection(transaction, run_id)?;
    let receipt = Receipt {
        receipt_id: switch.receipt_id.clone(),
        idempotency_key: switch.idempotency_key.clone(),
        status: ReceiptStatus::Settled,
        host_epoch: switch.host_epoch,
    };
    insert_receipt(transaction, &receipt, command)?;
    store_selection(transaction, run_id, &switch.selection)?;
    if let Some(turn_id) = open_turn(transaction, run_id)? {
        let state = if switch
            .selection
            .provider
            .applies_selection_mid_turn(&previous, &switch.selection)
        {
            AgentChatSelectionApplication::Applying
        } else {
            AgentChatSelectionApplication::NextTurn
        };
        append_activity(
            transaction,
            format!("agent-chat-selection:{}", switch.idempotency_key),
            switch.receipt_id.clone(),
            KIND,
            ConversationActivityFact::SelectionUpdated {
                scope: ConversationActivityScope {
                    conversation_id: switch.conversation_id.0.clone(),
                    run_id: run_id.clone(),
                    turn_id,
                    host_epoch: switch.host_epoch,
                    cursor: 0,
                },
                selection: switch.selection.clone(),
                previous,
                state,
                provider_message: None,
            },
        )?;
    }
    super::super::agent_chat_projection_ledger::append_summary(
        transaction,
        &switch.conversation_id.0,
        &format!("switch:{}", switch.idempotency_key),
    )?;
    Ok(Some(switched(receipt, switch, context_through_ordinal)))
}

fn switched(
    receipt: Receipt,
    switch: &AgentChatSelectionSwitch,
    context_through_ordinal: u64,
) -> AgentChatSelectionSwitched {
    AgentChatSelectionSwitched {
        receipt,
        conversation_id: switch.conversation_id.clone(),
        parent_run_id: switch.parent_run_id.clone(),
        run_id: switch.parent_run_id.clone(),
        selection: switch.selection.clone(),
        context_policy: switch.context_policy,
        context_through_ordinal,
    }
}

pub(super) fn settle(
    ledger: &SqliteLedger,
    settlement: &AgentChatSelectionSettlement,
) -> Result<(), LedgerError> {
    let mut connection = ledger.lock()?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    super::require_open(&transaction, settlement.host_epoch)?;
    let event_id = format!("agent-chat-selection-settled:{}", settlement.settlement_id);
    if super::super::queries::find_event(&transaction, &event_id)?.is_some() {
        return transaction.commit().map_err(storage_error);
    }
    let (selection, previous) = if settlement.outcome == AgentChatSelectionApplication::Failed {
        if run_selection(&transaction, &settlement.run_id)? == settlement.attempted {
            store_selection(&transaction, &settlement.run_id, &settlement.previous)?;
        }
        (settlement.previous.clone(), settlement.attempted.clone())
    } else {
        (settlement.attempted.clone(), settlement.previous.clone())
    };
    append_activity(
        &transaction,
        event_id.clone(),
        ReceiptId(event_id),
        KIND,
        ConversationActivityFact::SelectionUpdated {
            scope: scope(settlement),
            selection,
            previous,
            state: settlement.outcome,
            provider_message: settlement.provider_message.clone(),
        },
    )?;
    super::super::agent_chat_projection_ledger::append_summary(
        &transaction,
        &settlement.conversation_id,
        &format!("selection:{}", settlement.settlement_id),
    )?;
    transaction.commit().map_err(storage_error)
}

fn scope(settlement: &AgentChatSelectionSettlement) -> ConversationActivityScope {
    ConversationActivityScope {
        conversation_id: settlement.conversation_id.clone(),
        run_id: settlement.run_id.clone(),
        turn_id: settlement.turn_id.clone(),
        host_epoch: settlement.host_epoch,
        cursor: 0,
    }
}

fn run_selection(connection: &Connection, run_id: &str) -> Result<AgentChatSelection, LedgerError> {
    connection
        .query_row(
            "SELECT provider, model, effort, mode FROM agent_chat_run_selections WHERE run_id = ?1",
            [run_id],
            |row| super::super::agent_chat_read_ledger::selection_at(row, 0),
        )
        .map_err(storage_error)
}

fn store_selection(
    connection: &Connection,
    run_id: &str,
    selection: &AgentChatSelection,
) -> Result<(), LedgerError> {
    connection
        .execute(
            "UPDATE agent_chat_run_selections SET model = ?2, effort = ?3, mode = ?4 WHERE run_id = ?1",
            params![
                run_id,
                selection.model,
                effort(selection.effort),
                mode(selection.mode)
            ],
        )
        .map(|_| ())
        .map_err(storage_error)
}

fn open_turn(connection: &Connection, run_id: &str) -> Result<Option<String>, LedgerError> {
    connection
        .query_row(
            &format!(
                "SELECT t.turn_id FROM turns t WHERE t.run_id = ?1 AND {} ORDER BY t.rowid DESC LIMIT 1",
                super::super::liveness::turn_open("t")
            ),
            [run_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)
}
