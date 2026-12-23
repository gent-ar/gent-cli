use gent_ports::{AgentChatArchiveLedger, ConversationStateLedger};
use gent_protocol::AgentChatIntentFrame;
use gent_types::{
    AgentChatConversationId, AgentChatConversationStateChange, AgentChatRequestId, HostEpoch,
    LinkedConversations, ReceiptId,
    conversation_names::{MAX_WORKSPACE_PEERS, qualified_name},
};

use super::{child, facade, root, running};
use crate::{api::RuntimeApi, runtime_facade::RuntimeFacade};

fn list(runtime: &RuntimeFacade, conversation: &AgentChatConversationId) -> LinkedConversations {
    let listed = runtime
        .agent_chat_intent(AgentChatIntentFrame::ListLinkedConversations {
            request_id: AgentChatRequestId("list".into()),
            conversation_id: conversation.clone(),
        })
        .unwrap();
    match listed.into_iter().next() {
        Some(AgentChatIntentFrame::ConversationLinks { links, .. }) => links,
        _ => panic!("one thread is returned"),
    }
}

fn rename(runtime: &RuntimeFacade, conversation: &AgentChatConversationId, title: &str) {
    runtime
        .conversation_links()
        .unwrap()
        .rename_agent_chat_conversation(
            &ReceiptId(format!("rename-{}-{title}", conversation.0)),
            HostEpoch(1),
            conversation,
            Some(title),
        )
        .unwrap();
}

fn peers(links: &LinkedConversations) -> Vec<&str> {
    links
        .workspace_peers
        .iter()
        .map(|peer| peer.conversation_id.as_str())
        .collect()
}

#[tokio::test]
async fn a_thread_names_itself_its_parent_and_its_children_from_their_titles() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let planner = child(&runtime, "planner", &top, "The planner");
    child(&runtime, "worker", &planner, "Storms and weather");

    let links = list(&runtime, &planner);
    assert_eq!(links.name.as_deref(), Some("planner"));
    assert_eq!(links.parent.as_ref().unwrap().name, None);
    assert_eq!(links.children[0].name.as_deref(), Some("storms-weather"));

    rename(&runtime, &top, "Spanish storms and weather videos");
    assert_eq!(
        list(&runtime, &planner).parent.unwrap().name.as_deref(),
        Some("spanish-storms-weather-videos")
    );
}

#[tokio::test]
async fn other_chats_of_the_workspace_are_listed_most_recent_first_and_apart_from_the_thread() {
    let directory = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let planner = child(&runtime, "planner", &top, "planner");
    child(&runtime, "worker", &planner, "worker");
    let older = root(&runtime, "older", directory.path());
    let newer = root(&runtime, "newer", directory.path());
    let removed = root(&runtime, "removed", directory.path());
    let archived = root(&runtime, "archived", directory.path());
    root(&runtime, "foreign", elsewhere.path());
    let ledger = runtime.conversation_links().unwrap();
    ledger
        .archive_agent_chat_conversation(&ReceiptId("remove".into()), HostEpoch(1), &removed)
        .unwrap();
    ledger
        .change_conversation_state(
            &ReceiptId("archive".into()),
            HostEpoch(1),
            &archived,
            &AgentChatConversationStateChange::Archive,
            1,
        )
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    rename(&runtime, &newer, "Tide tables");
    std::thread::sleep(std::time::Duration::from_millis(5));
    running(&runtime, &older, "older");

    let links = list(&runtime, &planner);

    assert_eq!(peers(&links), [older.0.as_str(), newer.0.as_str()]);
    assert!(links.workspace_peers[0].phase.is_some());
    assert!(links.workspace_peers[0].last_activity_unix_seconds > 0);
    assert_eq!(links.workspace_peers[0].name, None);
    assert_eq!(
        links.workspace_peers[1].name.as_deref(),
        Some("tide-tables")
    );
}

#[tokio::test]
async fn the_peers_of_a_busy_workspace_are_bounded() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    for index in 0..=MAX_WORKSPACE_PEERS {
        root(&runtime, &format!("peer-{index}"), directory.path());
    }

    assert_eq!(peers(&list(&runtime, &top)).len(), MAX_WORKSPACE_PEERS);
}

#[tokio::test]
async fn chats_that_share_a_title_get_distinct_names_in_one_reply() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let top = root(&runtime, "top", directory.path());
    let worker = child(&runtime, "worker", &top, "Storms");
    let peer = root(&runtime, "peer", directory.path());
    rename(&runtime, &top, "Storms");
    rename(&runtime, &peer, "The storms");

    let links = list(&runtime, &top);

    let expected = |id: &AgentChatConversationId| Some(qualified_name("storms", &id.0));
    assert_eq!(links.name, expected(&top));
    assert_eq!(links.children[0].name, expected(&worker));
    assert_eq!(links.workspace_peers[0].name, expected(&peer));
}
