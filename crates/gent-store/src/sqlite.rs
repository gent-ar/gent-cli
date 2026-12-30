use gent_ports::{
    DecisionClaim, DecisionPhaseUpdate, HostIngress, IngressMode, LeaseClaim, Ledger, LedgerError,
    ReceiptClaim, RunLease, RunLeaseClaim, RunRecord, RunSessionBinding, WorktreeLease,
};
use gent_types::{
    Command, DecisionCommand, DecisionSettlement, DecisionSettlementPhase, Event, EventPage,
    HostEpoch, Receipt, ReceiptStatus, RunVersionLock,
};
use rusqlite::{Connection, params};
use std::sync::{Arc, Mutex};
mod agent_chat_archive;
mod agent_chat_compaction_ledger;
mod agent_chat_conversation_config;
mod agent_chat_conversation_config_ledger;
mod agent_chat_ledger;
pub use agent_chat_ledger::{CheckpointTurn, FileEdit, FileEditOutcome, ModelDownloadReport};
mod agent_chat_projection_ledger;
pub use agent_chat_projection_ledger::{SummaryChange, SummaryChanges};
mod agent_chat_queue_activity;
mod agent_chat_queue_commands;
mod agent_chat_read_ledger;
mod agent_chat_run_context_ledger;
mod agent_chat_runs;
mod agent_chat_selection_pending;
mod agent_chat_send_now;
mod agent_chat_sessions;
mod agent_chat_steer_interrupt;
mod agent_chat_steer_target;
mod agent_chat_stop;
mod agent_chat_terminal_settlement;
#[cfg(test)]
mod agent_chat_terminal_settlement_tests;
mod agent_chat_user_command;
pub use agent_chat_user_command::{UserCommandEnd, UserCommandStart};
mod agent_chat_workspace_changes;
pub use agent_chat_workspace_changes::WorkspaceChangeTurn;
mod agent_chat_workspace_ledger;
mod attachment_ledger;
mod automation_ledger;
mod background_tools;
mod cached_statements;
mod commit_notifier;
pub use commit_notifier::LedgerWake;
mod connection;
mod conversation_activity_ledger;
mod conversation_artifacts;
mod conversation_delegation_ledger;
mod conversation_history_ledger;
mod conversation_ledger;
mod conversation_link_ledger;
#[cfg(test)]
mod conversation_link_ledger_tests;
mod conversation_prompt_ledger;
mod conversation_prompts;
mod conversation_state;
mod conversations;
mod decisions;
mod epoch;
mod event_pages;
mod forge_connector_ledger;
mod forge_connectors;
mod fresh_schema;
mod goal_ledger;
#[cfg(test)]
mod goal_ledger_tests;
mod hidden_turns;
mod historical_tool_output;
mod host_mcp_journal;
mod leases;
mod ledger_reader;
mod liveness;
mod mcp_connector_ledger;
mod mcp_connectors;
mod normalized_session_activity;
mod normalized_session_ledger;
#[cfg(test)]
mod normalized_session_ledger_tests;
mod open_turn_conversations;
mod orchestration_facts;
mod orchestration_ledger;
mod page_budget;
mod pending_permission_ledger;
mod policies;
mod policy_ledger;
mod private_provider_prompt_provision;
mod projection_liveness;
mod projection_window;
mod prompt_templates;
mod provider_accounts;
mod provider_turn;
mod provider_usage;
mod provision_receipts;
mod provisioned_provider_locks;
mod queries;
mod receipt_lookup;
mod reviewed_plan_values;
mod reviewed_plans;
mod run_checkpoint_ledger;
mod run_checkpoints;
mod run_lifecycle_facts;
mod run_live_status;
mod runs;
mod runtime_owner;
mod runtime_update_journal;
mod stream_fragment_purge;
mod stream_fragments;
mod task_facts;
mod tool_output_reads;
pub use tool_output_reads::ToolOutputSlice;
mod linked_conversation_state;
mod tool_settlement;
mod tool_source_ledger;
mod tool_sources;
mod transcript_attachments;
mod transcript_ledger;
mod transcript_settlement;
mod turn_follow_ledger;
mod turn_terminal;
mod usage_limit_resume;
mod workspace_ledger;
mod workspace_peers;
mod workspaces;
use epoch::require_epoch;
use queries::{
    append_event, encode_status, find_event, find_lease, find_receipt, find_run,
    find_run_session_binding, find_run_version_lock, host_ingress, insert_receipt,
    receipt_repeats_command, save_run_session_binding, save_run_version_lock, storage_error,
};
#[derive(Clone, Debug)]
pub struct SqliteLedger {
    connection: Arc<Mutex<Connection>>,
    readers: Option<ledger_reader::ReaderPool>,
    commits: commit_notifier::CommitNotifier,
}
impl Ledger for SqliteLedger {
    fn host_ingress(&self) -> Result<HostIngress, LedgerError> {
        host_ingress(&*self.read()?)
    }
    fn close_ingress(&self, epoch: HostEpoch) -> Result<HostIngress, LedgerError> {
        epoch::close_ingress(self, epoch)
    }
    fn fence_and_open(&self, epoch: HostEpoch) -> Result<HostIngress, LedgerError> {
        epoch::fence_and_open(self, epoch)
    }
    fn claim_command(
        &self,
        command: &Command,
        accepted: &Event,
    ) -> Result<ReceiptClaim, LedgerError> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction().map_err(storage_error)?;
        let state = host_ingress(&transaction)?;
        require_epoch(command.host_epoch, state.epoch)?;
        if state.mode == IngressMode::Closed {
            return Err(LedgerError::IngressClosed { epoch: state.epoch });
        }
        if let Some(receipt) = find_receipt(&transaction, &command.idempotency_key)? {
            if !receipt_repeats_command(&transaction, command)? {
                return Err(LedgerError::Invariant(
                    "idempotency key is bound to a different command".into(),
                ));
            }
            return Ok(ReceiptClaim::Existing(receipt));
        }
        let receipt = Receipt {
            receipt_id: command.receipt_id.clone(),
            idempotency_key: command.idempotency_key.clone(),
            status: ReceiptStatus::Accepted,
            host_epoch: state.epoch,
        };
        insert_receipt(&transaction, &receipt, command)?;
        append_event(&transaction, accepted)?;
        transaction.commit().map_err(storage_error)?;
        Ok(ReceiptClaim::Accepted(receipt))
    }
    fn settle_receipt(
        &self,
        key: &str,
        status: ReceiptStatus,
        terminal: &Event,
    ) -> Result<Receipt, LedgerError> {
        if status == ReceiptStatus::Accepted {
            return Err(LedgerError::Invariant(
                "receipt settlement must be terminal".into(),
            ));
        }
        let mut connection = self.lock()?;
        let transaction = connection.transaction().map_err(storage_error)?;
        let mut receipt = find_receipt(&transaction, key)?
            .ok_or_else(|| LedgerError::Invariant("cannot settle an unknown receipt".into()))?;
        if receipt.status != ReceiptStatus::Accepted {
            if receipt.status == status {
                return Ok(receipt);
            }
            return Err(LedgerError::Invariant(
                "receipt already has a different terminal state".into(),
            ));
        }
        transaction
            .execute(
                "UPDATE receipts SET status = ?1 WHERE idempotency_key = ?2",
                params![encode_status(&status), key],
            )
            .map_err(storage_error)?;
        append_event(&transaction, terminal)?;
        transaction.commit().map_err(storage_error)?;
        receipt.status = status;
        Ok(receipt)
    }
    fn claim_decision(&self, command: &DecisionCommand) -> Result<DecisionClaim, LedgerError> {
        decisions::claim(self, command)
    }
    fn find_decision(&self, decision_id: &str) -> Result<Option<DecisionSettlement>, LedgerError> {
        decisions::find(self, decision_id)
    }
    fn replace_decision_phase(
        &self,
        decision_id: &str,
        expected: &DecisionSettlementPhase,
        next: &DecisionSettlementPhase,
    ) -> Result<DecisionPhaseUpdate, LedgerError> {
        decisions::replace_phase(self, decision_id, expected, next)
    }
    fn append_event(&self, event: &Event) -> Result<Event, LedgerError> {
        append_event(&*self.lock()?, event)
    }
    fn find_event(&self, event_id: &str) -> Result<Option<Event>, LedgerError> {
        find_event(&*self.read()?, event_id)
    }
    fn read_event_page(&self, after_cursor: u64, limit: usize) -> Result<EventPage, LedgerError> {
        event_pages::read(&*self.read()?, after_cursor, limit)
    }
    fn create_run(&self, run: &RunRecord) -> Result<(), LedgerError> {
        runs::create(self, run)
    }
    fn reserve_run_start(
        &self,
        run: &RunRecord,
        lock: &RunVersionLock,
        lease: &RunLease,
    ) -> Result<(), LedgerError> {
        leases::reserve_run_start(self, run, lock, lease)
    }
    fn activate_existing_run_start(
        &self,
        lock: &RunVersionLock,
        lease: &RunLease,
    ) -> Result<RunLeaseClaim, LedgerError> {
        leases::activate_existing_run_start(self, lock, lease)
    }
    fn find_run(&self, run_id: &str) -> Result<Option<RunRecord>, LedgerError> {
        find_run(&*self.read()?, run_id)
    }
    fn save_run_version_lock(
        &self,
        run_id: &str,
        lock: &RunVersionLock,
    ) -> Result<(), LedgerError> {
        let connection = self.lock()?;
        save_run_version_lock(&connection, run_id, lock)
    }
    fn find_run_version_lock(&self, run_id: &str) -> Result<Option<RunVersionLock>, LedgerError> {
        let connection = self.read()?;
        find_run_version_lock(&connection, run_id)
    }
    fn save_run_session_binding(&self, binding: &RunSessionBinding) -> Result<(), LedgerError> {
        let connection = self.lock()?;
        if find_run(&connection, &binding.run_id)?.is_none() {
            return Err(LedgerError::Invariant("run does not exist".into()));
        }
        save_run_session_binding(&connection, binding)
    }
    fn retire_run_session_binding(
        &self,
        binding: &RunSessionBinding,
        host_epoch: gent_types::HostEpoch,
    ) -> Result<(), LedgerError> {
        leases::retire_run_session_binding(self, binding, host_epoch)
    }
    fn find_run_session_binding(
        &self,
        run_id: &str,
    ) -> Result<Option<RunSessionBinding>, LedgerError> {
        let connection = self.read()?;
        find_run_session_binding(&connection, run_id)
    }
    fn claim_run_lease(&self, requested: &RunLease) -> Result<RunLeaseClaim, LedgerError> {
        leases::claim_run(self, requested)
    }
    fn find_run_lease(&self, run_id: &str) -> Result<Option<RunLease>, LedgerError> {
        let connection = self.read()?;
        queries::find_run_lease(&connection, run_id)
    }
    fn claim_worktree_lease(&self, requested: &WorktreeLease) -> Result<LeaseClaim, LedgerError> {
        leases::claim_worktree(self, requested)
    }
    fn find_worktree_lease(&self, id: &str) -> Result<Option<WorktreeLease>, LedgerError> {
        find_lease(&*self.read()?, id)
    }
}
