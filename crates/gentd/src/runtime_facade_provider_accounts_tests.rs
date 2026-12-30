use std::path::Path;

use gent_ports::{
    AgentChatPromptDispatchLedger, ConversationStateLedger, TranscriptLedger,
    UsageLimitResumeLedger,
};
use gent_protocol::{AgentChatIntentFrame, ProviderAccountsFrame};
use gent_types::{
    AgentChatConversationId, AgentChatConversationStateChange, AgentChatConversationSummary,
    AgentChatFailureCode, AgentChatProvider, AgentChatRequestId, AgentChatRunId,
    AgentChatSelection, ContextPolicy, DurableTurnPhase, HostEpoch, NormalizedTranscriptAppend,
    NormalizedTranscriptKind, ProviderFailureClassification, ReceiptId,
};

use super::{child, facade, root_with_selection, running_on, selection};
use crate::{
    agent_chat_intent_error::AgentChatIntentError,
    api::RuntimeApi,
    provider_accounts::{ProviderAccounts, UserHomes, host::ProviderAccountHost},
    provider_auth_api::StandaloneProviderAuthPort,
    provider_executables::ProviderExecutables,
    runtime_facade::RuntimeFacade,
};

async fn runtime(data: &Path) -> RuntimeFacade {
    let runtime = facade(data).await;
    let accounts = ProviderAccounts::new(
        runtime.conversation_links().unwrap().clone(),
        data,
        UserHomes {
            claude: None,
            codex: None,
        },
    );
    let auth = StandaloneProviderAuthPort::for_test(ProviderExecutables::explicit(None, None));
    runtime.with_provider_accounts(ProviderAccountHost::new(accounts, auth, || {}))
}

fn exchange(
    runtime: &RuntimeFacade,
    frame: ProviderAccountsFrame,
) -> Result<ProviderAccountsFrame, AgentChatIntentError> {
    runtime.provider_accounts_port().unwrap().exchange(frame)
}

fn add(runtime: &RuntimeFacade, label: &str) -> String {
    match exchange(
        runtime,
        ProviderAccountsFrame::AddProviderAccount {
            request_id: label.into(),
            receipt_id: ReceiptId(format!("add-{label}")),
            provider: AgentChatProvider::Claude,
            label: label.into(),
        },
    ) {
        Ok(ProviderAccountsFrame::ProviderAccountSaved { account, .. }) => account.account_id,
        reply => panic!("{reply:?}"),
    }
}

fn remove(runtime: &RuntimeFacade, account: &str) -> Result<(), AgentChatIntentError> {
    exchange(
        runtime,
        ProviderAccountsFrame::RemoveProviderAccount {
            request_id: "remove".into(),
            receipt_id: ReceiptId(format!("remove-{account}")),
            account_id: account.into(),
        },
    )
    .map(|_| ())
}

fn claude() -> AgentChatSelection {
    AgentChatSelection {
        provider: AgentChatProvider::Claude,
        model: "haiku".into(),
        ..selection()
    }
}

fn create(
    runtime: &RuntimeFacade,
    workspace: &Path,
    account: Option<&str>,
) -> Result<AgentChatConversationId, AgentChatIntentError> {
    let created = runtime.agent_chat_intent(AgentChatIntentFrame::CreateConversation {
        request_id: AgentChatRequestId(ReceiptId::new().0),
        receipt_id: ReceiptId::new(),
        workspace_path: workspace.display().to_string(),
        selection: Some(claude()),
        account_id: account.map(str::to_owned),
        temporary: false,
    })?;
    match created.into_iter().next() {
        Some(AgentChatIntentFrame::Created {
            conversation_id, ..
        }) => Ok(conversation_id),
        other => panic!("{other:?}"),
    }
}

fn summary(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
) -> AgentChatConversationSummary {
    runtime
        .agent_chat_reads
        .as_ref()
        .unwrap()
        .detail(&conversation.0)
        .unwrap()
        .summary
}

fn switch(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
    account: Option<&str>,
) -> Result<AgentChatRunId, AgentChatIntentError> {
    let parent = runtime
        .agent_chat_reads
        .as_ref()
        .unwrap()
        .detail(&conversation.0)
        .unwrap()
        .current_run_id;
    let switched = runtime.agent_chat_intent(AgentChatIntentFrame::SwitchSelection {
        request_id: AgentChatRequestId("switch".into()),
        receipt_id: ReceiptId(format!("switch-{parent}-{account:?}")),
        conversation_id: conversation.clone(),
        parent_run_id: AgentChatRunId(parent),
        selection: claude(),
        context_policy: ContextPolicy::Preserve,
        account_id: account.map(str::to_owned),
    })?;
    match switched.into_iter().next() {
        Some(AgentChatIntentFrame::Switched { run_id, .. }) => Ok(run_id),
        other => panic!("{other:?}"),
    }
}

fn send(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
    runtime.agent_chat_intent(AgentChatIntentFrame::SendPrompt {
        request_id: AgentChatRequestId("send".into()),
        receipt_id: ReceiptId("send".into()),
        conversation_id: conversation.clone(),
        text: "go".into(),
        attachment_ids: vec![],
    })
}

#[tokio::test]
async fn a_removed_account_refuses_the_next_prompt_until_another_account_is_chosen() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path()).await;
    let account = add(&runtime, "Work");
    let conversation = create(&runtime, workspace.path(), Some(&account)).unwrap();
    assert_eq!(
        summary(&runtime, &conversation).account_id.as_deref(),
        Some(account.as_str())
    );
    remove(&runtime, &account).unwrap();
    assert_eq!(
        send(&runtime, &conversation).unwrap_err().code,
        "providerAccountRemoved"
    );
    assert_eq!(
        create(&runtime, workspace.path(), Some(&account))
            .unwrap_err()
            .code,
        "providerAccountRemoved"
    );
    switch(&runtime, &conversation, Some("default")).unwrap();
    assert_eq!(summary(&runtime, &conversation).account_id, None);
    assert!(send(&runtime, &conversation).is_ok());
}

#[tokio::test]
async fn an_added_account_is_refused_where_the_workspace_holds_the_accounts() {
    let data = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path()).await;
    let account = add(&runtime, "Work");
    let added = create(&runtime, data.path(), Some(&account)).unwrap();
    assert_eq!(
        send(&runtime, &added).unwrap_err().code,
        "providerAccountInsideWorkspace"
    );
    let default = create(&runtime, data.path(), None).unwrap();
    assert!(send(&runtime, &default).is_ok());
}

#[tokio::test]
async fn an_account_with_an_open_turn_is_not_removed() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path()).await;
    let account = add(&runtime, "Work");
    let conversation = create(&runtime, workspace.path(), Some(&account)).unwrap();
    running_on(&runtime, &conversation, "open", AgentChatProvider::Claude);
    assert_eq!(
        remove(&runtime, &account).unwrap_err().code,
        "providerAccountInUse"
    );
    assert_eq!(
        summary(&runtime, &conversation).account_id.as_deref(),
        Some(account.as_str())
    );
}

#[tokio::test]
async fn a_linked_conversation_inherits_the_account_only_for_the_same_provider() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path()).await;
    let account = add(&runtime, "Work");
    let parent = create(&runtime, workspace.path(), Some(&account)).unwrap();
    let inherited = child(&runtime, "same", &parent, "same provider");
    assert_eq!(
        summary(&runtime, &inherited).account_id.as_deref(),
        Some(account.as_str())
    );
    let plain = root_with_selection(&runtime, "plain", workspace.path(), claude());
    let child = child(&runtime, "default", &plain, "default account");
    assert_eq!(summary(&runtime, &child).account_id, None);
}

fn make_default(runtime: &RuntimeFacade, account: &str) {
    exchange(
        runtime,
        ProviderAccountsFrame::SetDefaultProviderAccount {
            request_id: "default".into(),
            receipt_id: ReceiptId::new(),
            provider: AgentChatProvider::Claude,
            account_id: account.into(),
        },
    )
    .unwrap();
}

#[tokio::test]
async fn chats_made_from_a_chat_on_the_original_login_stay_on_it_when_another_account_is_the_default()
 {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path()).await;
    let account = add(&runtime, "Work");
    let parent = create(&runtime, workspace.path(), None).unwrap();
    make_default(&runtime, &account);
    let linked = child(&runtime, "linked", &parent, "same provider");
    assert_eq!(summary(&runtime, &linked).account_id, None);
    switch(&runtime, &parent, None).unwrap();
    assert_eq!(summary(&runtime, &parent).account_id, None);
    let started = create(&runtime, workspace.path(), None).unwrap();
    assert_eq!(summary(&runtime, &started).account_id, Some(account));
    let original = create(&runtime, workspace.path(), Some("default")).unwrap();
    assert_eq!(summary(&runtime, &original).account_id, None);
}

#[tokio::test]
async fn changing_the_account_starts_a_child_run_and_cancels_a_usage_limit_resume() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path()).await;
    let account = add(&runtime, "Work");
    let conversation = create(&runtime, workspace.path(), None).unwrap();
    let prompt = running_on(
        &runtime,
        &conversation,
        "limited",
        AgentChatProvider::Claude,
    );
    let ledger = runtime.conversation_links().unwrap();
    let state = runtime.thread_state(&conversation).unwrap();
    ledger
        .change_conversation_state(
            &ReceiptId("opt-in".into()),
            HostEpoch(1),
            &conversation,
            &AgentChatConversationStateChange::ResumeAtReset { enabled: true },
            1,
        )
        .unwrap();
    ledger
        .append_normalized_transcript(
            &conversation,
            &NormalizedTranscriptAppend {
                event_id: AgentChatFailureCode::provider_failure_event_id(
                    ProviderFailureClassification::RateLimited,
                    Some(100),
                    "limited",
                ),
                turn_id: state.fact_turn_id(),
                run_id: state.run_id.clone(),
                kind: NormalizedTranscriptKind::Notice,
                text: "limited".into(),
                is_partial: false,
            },
        )
        .unwrap();
    ledger
        .settle_agent_chat_prompt_terminal(
            &prompt,
            "daemon",
            HostEpoch(1),
            DurableTurnPhase::Failed,
        )
        .unwrap();
    ledger.schedule_usage_limit_resumes(1).unwrap();
    assert!(ledger.next_conversation_deadline().unwrap().is_some());

    let run = switch(&runtime, &conversation, Some(&account)).unwrap();

    assert_ne!(run.0, state.run_id);
    assert_eq!(ledger.next_conversation_deadline().unwrap(), None);
}

#[tokio::test]
async fn without_an_added_account_no_payload_mentions_accounts() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path()).await;
    let conversation = create(&runtime, workspace.path(), None).unwrap();
    switch(&runtime, &conversation, None).unwrap();
    let sent = send(&runtime, &conversation).unwrap();
    let ledger = runtime.conversation_links().unwrap();
    let run_id = runtime.thread_state(&conversation).unwrap().run_id;
    for used in [10, 20] {
        gent_ports::ProviderUsageLedger::record_provider_rate_limit(
            ledger,
            AgentChatProvider::Claude,
            &run_id,
            &gent_types::ProviderRateLimit {
                window: "five_hour".into(),
                window_minutes: Some(300),
                used_percent: Some(used),
                resets_at: Some(4_000_000_000),
                exhausted: false,
            },
        )
        .unwrap();
    }
    let usage = gent_ports::ProviderUsageLedger::provider_usage(ledger).unwrap();
    assert_eq!((usage.len(), usage[0].limits.len()), (1, 1));
    let reads = runtime.agent_chat_reads.as_ref().unwrap();
    for payload in [
        serde_json::to_string(&sent).unwrap(),
        serde_json::to_string(&usage).unwrap(),
        serde_json::to_string(&reads.detail(&conversation.0).unwrap()).unwrap(),
    ] {
        assert!(!payload.contains("accountId"), "{payload}");
    }
}

#[tokio::test]
async fn no_prompt_runs_in_a_workspace_inside_the_accounts() {
    let data = tempfile::tempdir().unwrap();
    let runtime = runtime(data.path()).await;
    let inside = data.path().join("accounts/claude/account-1");
    std::fs::create_dir_all(&inside).unwrap();
    let conversation = create(&runtime, &inside, None).unwrap();
    assert_eq!(
        send(&runtime, &conversation).unwrap_err().code,
        "workspaceInsideProviderAccounts"
    );
}
