use gent_ports::ConversationLinkLedger;
use serde_json::{Value, json};

use super::{child, facade, root};
use crate::conversation_scoped_mcp::{scope_named_entries, scoped_servers};

fn conversation_argument(arguments: &Value) -> Vec<&str> {
    arguments
        .as_array()
        .unwrap()
        .windows(2)
        .filter(|pair| pair[0] == "--conversation-id")
        .map(|pair| pair[1].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_linked_child_gets_its_own_conversation_in_the_chat_and_goal_servers() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let parent = root(&runtime, "parent", workspace.path());
    let linked = child(&runtime, "linked", &parent, "helper");
    let link = runtime
        .conversation_links()
        .unwrap()
        .read_conversation_parent(&linked.0)
        .unwrap()
        .unwrap();
    assert_eq!(link.parent_conversation_id, parent.0);
    assert_ne!(linked, parent);

    let servers = json!({
        "gent-chat": {"command": "gent", "args": ["mcp", "chat"]},
        "gent-goal": {"command": "gent", "args": ["mcp", "goal"]}
    });
    let entries = vec![
        json!({"name": "gent-chat", "command": "gent", "args": ["mcp", "chat"]}),
        json!({"name": "gent-goal", "command": "gent", "args": ["mcp", "goal"]}),
    ];
    for conversation in [&parent, &linked] {
        let mapped = scoped_servers(&servers, &[], &conversation.0).unwrap();
        let named = scope_named_entries(entries.clone(), &conversation.0);
        for arguments in [
            &mapped["gent-chat"]["args"],
            &mapped["gent-goal"]["args"],
            &named[0]["args"],
            &named[1]["args"],
        ] {
            assert_eq!(conversation_argument(arguments), [conversation.0.as_str()]);
        }
    }
}
