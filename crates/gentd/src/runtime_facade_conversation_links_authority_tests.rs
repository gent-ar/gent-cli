use gent_ports::{AgentChatConversationConfigLedger, ConversationLinkLedger, PolicyLedger};
use gent_protocol::{
    AgentChatIntentFrame,
    conversation_links::{ConversationHistoryRead, LinkedConversationCreate},
};
use gent_types::conversation_delegation::{
    LinkedConversationIsolation, MAX_RUNNING_LINKED_CONVERSATIONS,
};
use gent_types::{
    AgentChatConversationConfigRecord, AgentChatConversationId, AgentChatMode, AgentChatProvider,
    AgentChatRequestId, Containment, PermissionMode, ReceiptId,
};

use super::LinkedAuthority;
use crate::{
    agent_chat_intent_error::AgentChatIntentError,
    api::RuntimeApi,
    runtime_facade::{
        RuntimeFacade,
        conversation_links_test_support::{child, facade, root, running},
    },
    workspace_git_api::tests::git,
};

fn plain(key: &str, parent: &AgentChatConversationId) -> LinkedConversationCreate {
    LinkedConversationCreate::new(
        AgentChatRequestId(format!("authority-{key}")),
        ReceiptId(format!("authority-receipt-{key}")),
        parent.clone(),
        key.into(),
    )
}

fn create(
    runtime: &RuntimeFacade,
    create: LinkedConversationCreate,
) -> Result<AgentChatConversationId, AgentChatIntentError> {
    let replies =
        runtime.agent_chat_intent(AgentChatIntentFrame::CreateLinkedConversation(create))?;
    match replies.into_iter().next() {
        Some(AgentChatIntentFrame::LinkedConversationCreated {
            conversation_id, ..
        }) => Ok(conversation_id),
        _ => panic!("a linked conversation reply is returned"),
    }
}

fn prompted(key: &str, parent: &AgentChatConversationId) -> LinkedConversationCreate {
    LinkedConversationCreate {
        prompt: Some("work".into()),
        ..plain(key, parent)
    }
}

fn send(
    runtime: &RuntimeFacade,
    key: &str,
    from: &AgentChatConversationId,
    target: &AgentChatConversationId,
) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
    runtime.agent_chat_intent(AgentChatIntentFrame::SendToConversation {
        request_id: AgentChatRequestId(format!("send-{key}")),
        receipt_id: ReceiptId(format!("send-receipt-{key}")),
        from_conversation_id: from.clone(),
        target_conversation_id: target.clone(),
        message: "hello".into(),
    })
}

fn allow(runtime: &RuntimeFacade, conversation: &AgentChatConversationId, mode: PermissionMode) {
    let ledger = runtime.conversation_links().unwrap();
    let workspace = runtime
        .thread_state(conversation)
        .unwrap()
        .workspace_id
        .unwrap();
    let mut policy = ledger
        .ensure_default_provider_permission_policy(&workspace)
        .unwrap();
    policy.revision += 1;
    policy.policy_id = format!("{}-{}", policy.policy_id, policy.revision);
    policy.mode = mode;
    ledger.save_policy(&policy).unwrap();
}

fn restrict(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
    containment: Containment,
    disallowed_tools: &[&str],
) {
    runtime
        .conversation_links()
        .unwrap()
        .save_conversation_config(&AgentChatConversationConfigRecord {
            conversation_id: conversation.clone(),
            revision: 1,
            system_prompt: None,
            append_system_prompt: false,
            max_turns: None,
            thinking_enabled: None,
            disallowed_tools: disallowed_tools.iter().map(|&tool| tool.into()).collect(),
            containment,
        })
        .unwrap();
}

#[tokio::test]
async fn a_tree_runs_a_bounded_number_of_chats_and_refuses_the_next_before_creating_it() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let idle = child(&runtime, "idle", &top, "idle");
    let mut last = top.clone();
    for index in 0..MAX_RUNNING_LINKED_CONVERSATIONS {
        last = create(&runtime, prompted(&format!("worker-{index}"), &top)).unwrap();
    }
    let ledger = runtime.conversation_links().unwrap();
    let children = || ledger.read_conversation_children(&top.0).unwrap().len();
    let before = children();
    for parent in [&top, &last] {
        let refused = create(&runtime, prompted("extra", parent)).unwrap_err();
        assert_eq!(refused.code, "conversationConcurrencyExceeded");
    }
    assert_eq!(
        send(&runtime, "idle", &top, &idle).unwrap_err().code,
        "conversationConcurrencyExceeded"
    );
    assert_eq!(children(), before);
    send(&runtime, "busy", &top, &last).unwrap();
    create(&runtime, plain("unprompted", &top)).unwrap();
}

#[tokio::test]
async fn a_child_is_refused_a_workspace_with_a_broader_policy_than_its_parents() {
    let directory = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let elsewhere = elsewhere.path().display().to_string();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let there = root(&runtime, "there", &elsewhere);
    let moved = |key| LinkedConversationCreate {
        workspace_path: Some(elsewhere.clone()),
        ..plain(key, &top)
    };
    let allowed = create(&runtime, moved("equal")).unwrap();
    send(&runtime, "equal", &top, &allowed).unwrap();
    send(&runtime, "reply", &allowed, &top).unwrap();

    allow(&runtime, &there, PermissionMode::Bypass);
    assert_eq!(
        create(&runtime, moved("broader")).unwrap_err().code,
        "conversationPermissionExceeded"
    );
    assert_eq!(
        send(&runtime, "broader", &top, &allowed).unwrap_err().code,
        "conversationPermissionExceeded"
    );
    allow(&runtime, &top, PermissionMode::Bypass);
    create(&runtime, moved("covered")).unwrap();
}

#[tokio::test]
async fn a_parent_restricted_after_the_fact_can_no_longer_direct_its_broader_child() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let worker = child(&runtime, "worker", &top, "worker");
    send(&runtime, "before", &top, &worker).unwrap();
    restrict(&runtime, &top, Containment::Unsandboxed, &["Bash"]);
    let refused = send(&runtime, "after", &top, &worker).unwrap_err();
    assert_eq!(refused.code, "conversationPermissionExceeded");
    assert!(refused.message.contains("tools"), "{}", refused.message);
}

fn authority(mode: AgentChatMode, provider: AgentChatProvider) -> LinkedAuthority {
    LinkedAuthority {
        policy: None,
        provider,
        mode,
        containment: Containment::Unsandboxed,
        disallowed_tools: Vec::new(),
    }
}

#[test]
fn no_part_of_a_childs_authority_may_exceed_its_directors() {
    use AgentChatMode::{Agent, Ask, Plan};
    use AgentChatProvider::{Claude, Codex};
    let refused = |child: &LinkedAuthority, director: &LinkedAuthority| {
        child
            .require_within(director)
            .is_err_and(|error| error.code == "conversationPermissionExceeded")
    };
    assert!(!refused(&authority(Ask, Codex), &authority(Agent, Claude)));
    assert!(refused(&authority(Plan, Claude), &authority(Ask, Claude)));
    assert!(refused(&authority(Agent, Codex), &authority(Plan, Claude)));

    let sandboxed = LinkedAuthority {
        containment: Containment::Sandboxed,
        ..authority(Agent, Claude)
    };
    assert!(refused(&authority(Agent, Claude), &sandboxed));
    assert!(!refused(&sandboxed, &authority(Agent, Claude)));

    let limited = LinkedAuthority {
        disallowed_tools: vec!["Bash".into()],
        ..authority(Agent, Claude)
    };
    assert!(refused(&authority(Agent, Claude), &limited));
    assert!(!refused(&limited.inherited(None, Claude), &limited));
    assert!(refused(&limited.inherited(None, Codex), &limited));
}

#[tokio::test]
async fn history_is_readable_for_this_chat_and_those_above_it_only() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let middle = child(&runtime, "middle", &top, "middle");
    let leaf = child(&runtime, "leaf", &middle, "leaf");
    running(&runtime, &top, "top");
    let read = |from: &AgentChatConversationId, target: Option<&AgentChatConversationId>| {
        runtime
            .agent_chat_intent(AgentChatIntentFrame::ReadConversationHistory(
                ConversationHistoryRead {
                    request_id: AgentChatRequestId("history".into()),
                    from_conversation_id: from.clone(),
                    target_conversation_id: target.cloned(),
                    before_ordinal: None,
                    max_bytes: None,
                },
            ))
            .map(|replies| match replies.into_iter().next() {
                Some(AgentChatIntentFrame::ConversationHistory(reply)) => reply.page,
                _ => panic!("one history page is returned"),
            })
    };
    assert_eq!(read(&leaf, None).unwrap().entries, []);
    let page = read(&leaf, Some(&top)).unwrap();
    assert_eq!(page.conversation_id, top.0);
    assert_eq!(page.entries[0].text, "work");
    for target in [&middle, &leaf] {
        assert_eq!(
            read(&top, Some(target)).unwrap_err().code,
            "conversationHistoryOutOfScope"
        );
    }
}

#[tokio::test]
async fn an_isolated_child_works_in_its_own_worktree_and_a_shared_one_does_not() {
    let directory = tempfile::tempdir().unwrap();
    let outer = tempfile::tempdir().unwrap();
    let repository = outer.path().join("project");
    std::fs::create_dir(&repository).unwrap();
    git(&repository, &["init", "--quiet", "--initial-branch=main"]);
    git(&repository, &["config", "user.email", "test@example.com"]);
    git(&repository, &["config", "user.name", "Test"]);
    git(
        &repository,
        &["commit", "--quiet", "--allow-empty", "-m", "first"],
    );
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", &repository);
    let isolated = |key: &str, label: &str| LinkedConversationCreate {
        isolation: LinkedConversationIsolation::Worktree,
        label: label.into(),
        ..plain(key, &top)
    };
    let worktree = |conversation: &AgentChatConversationId| {
        runtime.linked_summary(&conversation.0).unwrap().worktree
    };
    let one = create(&runtime, isolated("one", "Fix: the Parser!")).unwrap();
    let two = create(&runtime, isolated("two", "Fix: the Parser!")).unwrap();
    let foreign = create(&runtime, isolated("three", "\u{4fee}\u{6b63}")).unwrap();
    let shared = child(&runtime, "shared", &top, "shared");
    let first = worktree(&one).unwrap();
    assert!(
        first.branch.starts_with("gent/fix-the-parser-"),
        "{}",
        first.branch
    );
    assert!(std::path::Path::new(&first.path).is_dir());
    assert_ne!(first.branch, worktree(&two).unwrap().branch);
    assert!(worktree(&foreign).unwrap().branch.starts_with("gent/"));
    assert_eq!(worktree(&shared), None);
    let inherited = child(&runtime, "inherited", &one, "inherited");
    assert_eq!(worktree(&inherited), Some(first.clone()));

    let replies = runtime
        .agent_chat_intent(AgentChatIntentFrame::ListLinkedConversations {
            request_id: AgentChatRequestId("list".into()),
            conversation_id: top,
        })
        .unwrap();
    let listed = serde_json::to_value(&replies[0]).unwrap();
    let listed = |conversation: &AgentChatConversationId| {
        listed["body"]["links"]["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|child| child["conversationId"] == conversation.0)
            .unwrap()
            .clone()
    };
    assert_eq!(
        listed(&one)["worktree"],
        serde_json::json!({"path": first.path, "branch": first.branch})
    );
    assert_eq!(listed(&shared).get("worktree"), None);
}

#[tokio::test]
async fn isolation_outside_a_repository_is_a_typed_git_refusal() {
    let directory = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", folder.path());
    let refused = create(
        &runtime,
        LinkedConversationCreate {
            isolation: LinkedConversationIsolation::Worktree,
            ..plain("isolated", &top)
        },
    )
    .unwrap_err();
    assert_eq!(refused.code, "notRepository");
}
