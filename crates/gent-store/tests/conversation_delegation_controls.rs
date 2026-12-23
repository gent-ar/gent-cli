use gent_ports::{
    AgentChatProjectionLedger, AgentChatPromptLedger, AgentChatQueuedPromptLedger,
    ConversationDelegationLedger, PendingPermissionLedger,
};
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationId, AgentChatDecisionId, AgentChatPromptCreate,
    AgentChatPromptDisposition, AgentChatRequestId, AgentChatRunId, Command, DecisionOutcome,
    PermissionCategory, PermissionDecisionBinding, PermissionDecisionRequest, PermissionRequest,
    PermissionRequestDigest, ReceiptId, TurnPhase,
};
use serde_json::Value;

#[allow(dead_code)]
#[path = "support/delegation.rs"]
mod support;

use support::{EPOCH, arm, conversation, end, id, link, prompt_turn};

fn facts(ledger: &SqliteLedger, name: &str) -> Vec<Value> {
    ledger
        .agent_chat_projection_page(&AgentChatConversationId(id(name)), 0, 100)
        .unwrap()
        .events
        .into_iter()
        .map(|event| event.payload["activity"].clone())
        .collect()
}

#[test]
fn the_running_count_spans_the_whole_tree_from_any_member_and_leaves_out_the_root() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "top", 1);
    conversation(&ledger, "stranger", 1);
    prompt_turn(&ledger, "top");
    prompt_turn(&ledger, "stranger");
    link(&ledger, "top", "one", "turn-a");
    link(&ledger, "top", "two", "turn-a");
    link(&ledger, "one", "leaf", "turn-b");
    for child in ["one", "leaf"] {
        prompt_turn(&ledger, child);
    }
    for member in ["top", "one", "two", "leaf"] {
        assert_eq!(ledger.running_linked_conversations(&id(member)).unwrap(), 2);
    }
    assert_eq!(
        ledger
            .running_linked_conversations(&id("stranger"))
            .unwrap(),
        0
    );
}

#[test]
fn stop_cancels_a_queued_wake_instead_of_returning_it_to_the_composer() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "top", 1);
    let top = prompt_turn(&ledger, "top");
    link(&ledger, "top", "one", &top);
    arm(&ledger, "one");
    let one = prompt_turn(&ledger, "one");
    end(&ledger, "one", &one, TurnPhase::Ready, None);
    let due = ledger.due_conversation_wakes().unwrap();
    ledger.submit_conversation_wake(&due[0], EPOCH).unwrap();
    ledger
        .save_agent_chat_prompt(&AgentChatPromptCreate {
            request_id: AgentChatRequestId("typed".into()),
            receipt_id: ReceiptId("typed".into()),
            host_epoch: EPOCH,
            conversation_id: AgentChatConversationId(id("top")),
            disposition: AgentChatPromptDisposition::Queue,
            text: "typed by the user".into(),
            attachment_ids: vec![],
            tool_source_ids: vec![],
        })
        .unwrap();
    ledger
        .stop_agent_chat_conversation(
            &Command {
                receipt_id: ReceiptId("stop".into()),
                idempotency_key: "agent-chat-interrupt:stop".into(),
                host_epoch: EPOCH,
                kind: "agentChatInterrupt".into(),
                payload: serde_json::json!({"conversationId": id("top"), "runId": "run-top"}),
            },
            &AgentChatConversationId(id("top")),
        )
        .unwrap();
    let returned: Vec<_> = facts(&ledger, "top")
        .into_iter()
        .filter_map(|fact| {
            matches!(
                fact["type"].as_str(),
                Some("promptWithdrawn" | "promptCanceled")
            )
            .then(|| (fact["type"].clone(), fact["text"].clone()))
        })
        .collect();
    assert_eq!(
        returned,
        [
            ("promptCanceled".into(), serde_json::Value::Null),
            ("promptWithdrawn".into(), "typed by the user".into()),
        ]
    );
}

fn asked(tool_name: &str, decision: &str, turn: &str) -> PermissionDecisionRequest {
    PermissionDecisionRequest {
        binding: PermissionDecisionBinding {
            decision_id: AgentChatDecisionId(decision.into()),
            request_idempotency_key: format!("codex:{decision}"),
            conversation_id: AgentChatConversationId(id("one")),
            run_id: AgentChatRunId("run-one".into()),
            turn_id: turn.into(),
            policy_id: "policy".into(),
            policy_revision: 1,
            host_epoch: EPOCH,
            request_digest_sha256: PermissionRequestDigest("a".repeat(64)),
        },
        request: PermissionRequest::new(tool_name.into(), PermissionCategory::Command, None, None),
    }
}

#[test]
fn a_childs_pending_request_is_carried_in_the_parent_until_it_is_answered() {
    let ledger = SqliteLedger::in_memory().unwrap();
    conversation(&ledger, "top", 1);
    link(&ledger, "top", "one", "turn-a");
    let turn = prompt_turn(&ledger, "one");
    let command = asked("Command", "decision-1", &turn);
    ledger.save_pending_permission(&command).unwrap();
    ledger
        .settle_delivered_permission(&command.binding, None, DecisionOutcome::Allowed, &[])
        .unwrap();
    let question = asked("AskUserQuestion", "decision-2", &turn);
    ledger.save_pending_permission(&question).unwrap();
    ledger.settle_pending_permission(&question.binding).unwrap();

    let states: Vec<_> = facts(&ledger, "top")
        .into_iter()
        .filter(|fact| fact["type"] == "linkedConversationState")
        .map(|fact| (fact["phase"].clone(), fact["request"].clone()))
        .collect();
    let wire = |request| serde_json::to_value(request).unwrap();
    assert_eq!(
        states,
        [
            ("active".into(), Value::Null),
            ("waitingPermission".into(), wire(&command)),
            ("active".into(), Value::Null),
            ("waitingQuestion".into(), wire(&question)),
            ("active".into(), Value::Null),
        ]
    );
}
