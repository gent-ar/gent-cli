//! Single catalog for daemon-injected Gent MCP servers and their exact tools.
use serde_json::{Value, json};

use crate::conversation_delegation::{
    MAX_CONVERSATION_HISTORY_BYTES, MIN_CONVERSATION_HISTORY_BYTES,
};

#[path = "internal_tools_goal.rs"]
mod goal;
pub use goal::GOAL_SERVER_NAME;

#[must_use]
pub fn instruction(domain: &str) -> Option<&'static str> {
    match domain {
        "chat" => Some(CHAT_INSTRUCTION),
        "goal" => Some(goal::GOAL_INSTRUCTION),
        _ => None,
    }
}

pub const CHAT_SERVER_NAME: &str = "gent-chat";

pub const INTERNAL_SERVER_NAMES: [&str; 2] = [CHAT_SERVER_NAME, GOAL_SERVER_NAME];

pub const CHAT_TOOL_TIMEOUT_SECONDS: u32 = crate::MAX_CONVERSATION_WAIT_SECONDS + 60;

pub const CHAT_INSTRUCTION: &str = "You are running inside Gent. Gent can open a new, separate \
conversation for you: when the user asks for something to be done or handed off in a separate, \
new or spawned conversation or chat, open it with the gent_chat_create tool, passing the \
self-contained hand-off as its prompt, and tell the user its label. Use gent_chat_send, \
gent_chat_wait and gent_chat_list to talk to it, wait for it and find it again. A new chat runs on \
this conversation's provider, on the sub-agent model the user set for that provider, otherwise on \
this conversation's model. Pass provider or model to gent_chat_create only when the user or the \
task needs a particular one, and leave model out otherwise; gent_chat_list reports which providers are ready and the models each one offers. When a piece of \
work should run on another provider or model and you need its answer back, as from a sub-agent, \
call gent_chat_run: it runs the tasks in parallel and returns each final answer. Pass mode async \
to keep working instead: Gent sends you a message when those sub-agents finish. When this \
conversation's earlier history was omitted from your context, read it with gent_chat_history.";

const CREATE_DESCRIPTION: &str = "Start a new Gent chat that works alongside this one. \
The new chat is a real conversation the user can open from the sidebar, with its own transcript \
and its own agent; it is not a background job and not a sub-agent. Give it a short label the user \
will recognize, and a prompt describing the work it should begin immediately. It runs on this \
conversation's provider unless you name another, and on the sub-agent model the user set for that \
provider unless you name one, so leave model out unless a particular one is needed; take the choices \
from gent_chat_list, because a provider that is not ready or a model it does not offer is refused \
with the valid choices. Returns its conversationId: keep it, because gent_chat_send and \
gent_chat_wait take it.";

const SEND_DESCRIPTION: &str = "Say something to another Gent chat you created or were created by. \
This is the only way to talk to it. If that chat is idle the message starts its next turn; if it \
is already working the message is steered into the turn in flight. Name it by its conversationId or \
by its name from gent_chat_list. Returns how it was delivered.";

const WAIT_DESCRIPTION: &str = "Block until the named Gent chats finish what they are doing, or \
until timeoutSeconds elapses. This call does not return while they are still working, so do not \
call it before you have given them something to do. Name each chat by its conversationId or by its \
name from gent_chat_list. On timeout it returns honestly, reporting \
each chat's phase and timedOut true, rather than failing, and Gent sends you a message when a \
chat you created finishes later, so do not wait again in a loop. When a message for you arrives first \
it returns at once with messageWaiting true: the message follows this result, so read it. Returns each chat's final phase and the \
last thing it said.";

const LIST_DESCRIPTION: &str = "List the Gent chats in this conversation's thread: the chat that \
created this one, if any, and every chat this one created, with each one's label, name, current \
phase and last activity time. Use it to recover conversationIds after a restart. The top-level \
name is this conversation's own. A chat without a title yet has no name. workspacePeers names the \
other recent chats of this workspace so you can recognize them, and nothing more: they are not \
linked to this conversation, so do not message them, wait for them or read them. It also lists every \
provider a new chat can run on, whether that provider is ready, and the model ids it offers, which \
are the values gent_chat_create accepts for provider and model. carriedFrom names the conversation \
whose open tasks were carried into this one; gent_chat_history can read it.";

const RUN_DESCRIPTION: &str = "Delegate work to sub-agents on any provider and model and get \
their answers back in this tool result, or, with mode async, in the background. Each task starts its own Gent chat, shown under this one, \
and the tasks run in parallel; this call returns when all of them finish or timeoutSeconds \
elapses. A sub-agent sees only its prompt, so make it self-contained. Stopping this turn stops \
them. Each result carries the final answer or an error code; one that timed out, or that \
returned early with messageWaiting true because a message for you arrived, keeps running and \
Gent sends you a message when it finishes. With mode async this call returns the conversationIds \
at once and Gent sends you one message when they finish: do not poll, go on with other work or end \
your turn, then read the answers with gent_chat_wait. At most 8 sub-agents run at once under one \
root chat, and none gets broader permissions than this chat. Take provider and model from gent_chat_list. Chats nest at most \
three levels below the first one.";

const HISTORY_DESCRIPTION: &str = "Read this conversation's stored history, newest page first, when \
earlier history was omitted from your context after a provider switch or a compaction. Entries in \
a page are oldest first. To go further back, call again with beforeOrdinal set to the page's \
earlierBeforeOrdinal; a page without it reaches the beginning. It reads this conversation and the \
chats above it that led to its creation or whose tasks it carries on, and nothing else.";

const ALWAYS_LOAD: &str = "anthropic/alwaysLoad";

fn chat_tools() -> Vec<Value> {
    let isolation = json!({"type": "string", "enum": ["shared", "worktree"], "description": "worktree gives the new chat its own Git worktree and branch from the last commit; uncommitted changes are not in it [default: shared, this conversation's files]"});
    let mut tools = vec![
        json!({
            "name": "gent_chat_create",
            "description": CREATE_DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "required": ["label"],
                "properties": {
                    "label": {"type": "string", "description": "Short name the user sees for the new chat"},
                    "prompt": {"type": "string", "description": "What the new chat should start working on"},
                    "workspacePath": {"type": "string", "description": "Workspace for the new chat [default: this conversation's workspace]"},
                    "provider": {"type": "string", "enum": crate::AgentChatProvider::ALL, "description": "Provider the new chat runs on, from gent_chat_list [default: this conversation's provider]"},
                    "model": {"type": "string", "description": "Model id the new chat runs on, from gent_chat_list [default: the sub-agent model the user set for the provider, otherwise this conversation's model, or the provider's default model when provider differs]"},
                    "mode": {"type": "string", "enum": ["async"], "description": "Gent sends you a message when the opening prompt finishes [default: you are not told]"},
                    "isolation": isolation
                }
            }
        }),
        json!({
            "name": "gent_chat_run",
            "description": RUN_DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "required": ["tasks"],
                "properties": {
                    "tasks": {"type": "array", "minItems": 1, "maxItems": crate::MAX_CONVERSATION_RUN_TASKS, "items": {
                        "type": "object",
                        "required": ["label", "prompt"],
                        "properties": {
                            "label": {"type": "string", "description": "Short name the user sees for the sub-agent"},
                            "prompt": {"type": "string", "description": "Self-contained task"},
                            "provider": {"type": "string", "enum": crate::AgentChatProvider::ALL},
                            "model": {"type": "string", "description": "Leave out to use the user's sub-agent model"},
                            "isolation": isolation
                        }
                    }},
                    "timeoutSeconds": {"type": "integer", "minimum": 1, "maximum": crate::MAX_CONVERSATION_WAIT_SECONDS},
                    "mode": {"type": "string", "enum": ["wait", "async"], "description": "wait returns the answers; async returns at once and Gent sends you a message when they finish [default: wait]"}
                }
            }
        }),
        json!({
            "name": "gent_chat_send",
            "description": SEND_DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "required": ["targetConversationId", "message"],
                "properties": {
                    "targetConversationId": {"type": "string", "description": "conversationId or name of a chat linked to this one"},
                    "message": {"type": "string"}
                }
            }
        }),
        json!({
            "name": "gent_chat_wait",
            "description": WAIT_DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "required": ["conversationIds"],
                "properties": {
                    "conversationIds": {"type": "array", "items": {"type": "string"}, "maxItems": 16, "description": "conversationIds or names of chats linked to this one"},
                    "timeoutSeconds": {"type": "integer", "minimum": 1, "maximum": 900}
                }
            }
        }),
        json!({
            "name": "gent_chat_list",
            "description": LIST_DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "gent_chat_history",
            "description": HISTORY_DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "targetConversationId": {"type": "string", "description": "This conversation or a chat above it [default: this conversation]"},
                    "beforeOrdinal": {"type": "integer", "minimum": 1, "description": "Return entries older than this ordinal [default: the newest entries]"},
                    "maxBytes": {"type": "integer", "minimum": MIN_CONVERSATION_HISTORY_BYTES, "maximum": MAX_CONVERSATION_HISTORY_BYTES}
                }
            }
        }),
    ];
    for tool in &mut tools {
        tool["_meta"] = json!({ALWAYS_LOAD: true});
        tool["inputSchema"]["properties"]["conversationId"] = json!({"type": "string", "description": "Only needed when gentd cannot resolve the calling conversation"});
    }
    tools
}

pub fn tools(domain: Option<&str>) -> Vec<Value> {
    let mut all = goal::goal_tools();
    all.extend(chat_tools());
    all.into_iter()
        .filter(|tool| {
            let name = tool["name"].as_str().unwrap_or_default();
            match domain {
                None => true,
                Some("goal") => name.starts_with("gent_goal_"),
                Some("chat") => name.starts_with("gent_chat_"),
                Some(_) => false,
            }
        })
        .collect()
}

/// SDK callback aliases are reserved; they are never separate external sources.
pub fn reserved_server(name: &str) -> bool {
    INTERNAL_SERVER_NAMES
        .iter()
        .any(|server| name == *server || name == server.replace('-', "_"))
}

pub fn sdk_alias(name: &str) -> bool {
    reserved_server(name) && !INTERNAL_SERVER_NAMES.contains(&name)
}

/// Parse only an exact known tool belonging to an exact internal server.
pub fn callback_tool(name: &str) -> Option<(&'static str, String)> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    let canonical = INTERNAL_SERVER_NAMES
        .into_iter()
        .find(|candidate| server == *candidate || server == candidate.replace('-', "_"))?;
    let domain = canonical.strip_prefix("gent-")?;
    tools(Some(domain))
        .iter()
        .any(|entry| entry["name"].as_str() == Some(tool))
        .then(|| (canonical, tool.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn callbacks_require_exact_catalog_membership_and_aliases_are_reserved() {
        for server in INTERNAL_SERVER_NAMES {
            assert!(reserved_server(server));
            assert!(sdk_alias(&server.replace('-', "_")));
            for tool in tools(server.strip_prefix("gent-")) {
                let tool = tool["name"].as_str().unwrap();
                for spelling in [server.to_owned(), server.replace('-', "_")] {
                    assert!(callback_tool(&format!("mcp__{spelling}__{tool}")).is_some());
                }
            }
        }
        for forged in [
            "mcp__gent_goal__anything",
            "mcp__gent-goal__gent_chat_list",
            "mcp__other__gent_goal_update",
            "mcp__gent-goal__gent_goal_update__extra",
        ] {
            assert!(callback_tool(forged).is_none());
        }
    }

    #[test]
    fn chat_create_lets_the_agent_choose_a_provider_and_model_it_can_discover() {
        let create = tools(Some("chat"))
            .into_iter()
            .find(|tool| tool["name"] == "gent_chat_create")
            .unwrap();
        let properties = &create["inputSchema"]["properties"];
        assert_eq!(
            properties["provider"]["enum"],
            json!(["claude", "codex", "claurst"])
        );
        assert_eq!(properties["model"]["type"], "string");
        assert_eq!(create["inputSchema"]["required"], json!(["label"]));
        for text in [CHAT_INSTRUCTION, CREATE_DESCRIPTION, LIST_DESCRIPTION] {
            assert!(text.contains("provider"), "{text}");
            assert!(text.contains("model"), "{text}");
        }
        assert!(CHAT_INSTRUCTION.contains("gent_chat_list"));
        assert!(CREATE_DESCRIPTION.contains("gent_chat_list"));
    }

    #[test]
    fn the_chat_list_says_workspace_peers_are_not_linked_and_not_to_be_messaged() {
        for text in ["workspacePeers", "not linked", "do not message them"] {
            assert!(LIST_DESCRIPTION.contains(text), "{text}");
        }
    }

    #[test]
    fn chat_tools_and_the_goal_report_are_never_deferred_behind_tool_search() {
        let chat = tools(Some("chat"));
        assert_eq!(chat.len(), 6);
        for tool in chat {
            assert_eq!(tool["_meta"][ALWAYS_LOAD], true, "{}", tool["name"]);
        }
        for tool in tools(Some("goal")) {
            let loaded = tool["_meta"][ALWAYS_LOAD] == true;
            assert_eq!(
                loaded,
                tool["name"] == "gent_goal_update",
                "{}",
                tool["name"]
            );
        }
    }
}
