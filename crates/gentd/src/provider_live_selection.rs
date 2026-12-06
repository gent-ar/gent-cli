use std::collections::BTreeSet;

use gent_types::{
    AgentChatSelection, AgentChatSelectionApplication, AgentChatSelectionSettlement, HostEpoch,
};

#[derive(Clone, Debug)]
pub(crate) struct LiveSelection {
    applied: AgentChatSelection,
    request: Option<SelectionRequest>,
    respawn: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct SelectionRequest {
    settlement_id: String,
    target: AgentChatSelection,
    turn_id: String,
    outstanding: BTreeSet<String>,
    error: Option<String>,
}

pub(crate) struct SettlementScope<'a> {
    pub conversation_id: &'a str,
    pub run_id: &'a str,
    pub host_epoch: HostEpoch,
}

impl SelectionRequest {
    pub(crate) fn new(settlement_id: String, target: AgentChatSelection, turn_id: &str) -> Self {
        Self {
            settlement_id,
            target,
            turn_id: turn_id.to_owned(),
            outstanding: BTreeSet::new(),
            error: None,
        }
    }

    pub(crate) fn awaiting(mut self, request_ids: impl IntoIterator<Item = String>) -> Self {
        self.outstanding.extend(request_ids);
        self
    }

    pub(crate) fn failed(mut self, error: impl Into<String>) -> Self {
        self.error = Some(error.into());
        self
    }

    pub(crate) const fn has_error(&self) -> bool {
        self.error.is_some()
    }
}

impl LiveSelection {
    pub(crate) const fn new(applied: AgentChatSelection) -> Self {
        Self {
            applied,
            request: None,
            respawn: false,
        }
    }

    pub(crate) const fn respawn(&self) -> bool {
        self.respawn
    }

    pub(crate) const fn applied(&self) -> &AgentChatSelection {
        &self.applied
    }

    pub(crate) fn changed(&self, stored: &AgentChatSelection) -> bool {
        self.request.is_none() && *stored != self.applied
    }

    pub(crate) fn relaunch_with(&mut self, stored: AgentChatSelection) {
        self.applied = stored;
        self.respawn = true;
    }

    pub(crate) fn adopt(&mut self, stored: AgentChatSelection) {
        self.applied = stored;
    }

    pub(crate) fn await_request(&mut self, request: SelectionRequest) {
        self.request = Some(request);
    }

    pub(crate) fn answered(
        &mut self,
        request_id: &str,
        error: Option<String>,
    ) -> Option<SelectionRequest> {
        let request = self.request.as_mut()?;
        if !request.outstanding.remove(request_id) {
            return None;
        }
        if request.error.is_none() {
            request.error = error;
        }
        if request.outstanding.is_empty() {
            self.request.take()
        } else {
            None
        }
    }

    pub(crate) fn settle(
        &mut self,
        scope: &SettlementScope<'_>,
        request: SelectionRequest,
        outcome: AgentChatSelectionApplication,
    ) -> AgentChatSelectionSettlement {
        let previous = self.applied.clone();
        self.respawn |= outcome == AgentChatSelectionApplication::Failed
            || previous.mode != request.target.mode;
        if outcome != AgentChatSelectionApplication::Failed {
            self.applied = request.target.clone();
        }
        AgentChatSelectionSettlement {
            settlement_id: request.settlement_id,
            conversation_id: scope.conversation_id.to_owned(),
            run_id: scope.run_id.to_owned(),
            turn_id: request.turn_id,
            host_epoch: scope.host_epoch,
            attempted: request.target,
            previous,
            outcome,
            provider_message: request.error,
        }
    }
}
