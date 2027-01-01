use std::{io::Write, rc::Rc, time::Duration};

use serde_json::{Value, json};
use tokio::{
    sync::{
        Notify,
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    },
    task::{JoinHandle, LocalSet, spawn_local},
    time::timeout,
};

use super::{initialized, serve, successful_tool_result, tool_available, tools};

const PATIENCE: Duration = Duration::from_secs(10);
const STILL_OPEN: Duration = Duration::from_millis(50);

struct WholeLines(UnboundedSender<Value>);

impl Write for WholeLines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        assert_eq!(
            bytes.iter().position(|b| *b == b'\n'),
            Some(bytes.len() - 1)
        );
        self.0.send(serde_json::from_slice(bytes)?).unwrap();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Client {
    requests: UnboundedSender<std::io::Result<String>>,
    replies: UnboundedReceiver<Value>,
    release_wait: Rc<Notify>,
    server: JoinHandle<()>,
}

impl Client {
    fn connect() -> Self {
        let (requests, lines) = unbounded_channel();
        let (output, replies) = unbounded_channel();
        let release_wait = Rc::new(Notify::new());
        let released = Rc::clone(&release_wait);
        let server = spawn_local(async move {
            let call = |id: Value, params: Value| {
                let released = Rc::clone(&released);
                async move {
                    if params["name"] == "gent_chat_wait" {
                        released.notified().await;
                    }
                    successful_tool_result(id, params["name"].clone())
                }
            };
            serve(lines, WholeLines(output), Some("chat"), call)
                .await
                .unwrap();
        });
        Self {
            requests,
            replies,
            release_wait,
            server,
        }
    }

    fn send(&self, request: &Value) {
        self.requests.send(Ok(request.to_string())).unwrap();
    }

    fn call(&self, id: u32, tool: &str) {
        self.send(&json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":tool}}));
    }

    fn list(&self, id: u32) {
        self.send(&json!({"jsonrpc":"2.0","id":id,"method":"tools/list"}));
    }

    async fn next_id(&mut self) -> Value {
        timeout(PATIENCE, self.replies.recv())
            .await
            .expect("the server replies while a wait is open")
            .unwrap()["id"]
            .clone()
    }
}

#[tokio::test]
async fn an_open_wait_does_not_hold_back_other_requests_or_calls() {
    LocalSet::new()
        .run_until(async {
            let mut client = Client::connect();
            client.call(1, "gent_chat_wait");
            client.list(2);
            assert_eq!(client.next_id().await, 2);
            client.call(3, "gent_chat_send");
            assert_eq!(client.next_id().await, 3);
            client.release_wait.notify_one();
            assert_eq!(client.next_id().await, 1);
        })
        .await;
}

#[tokio::test]
async fn initialize_is_answered_before_the_requests_sent_after_it() {
    LocalSet::new()
        .run_until(async {
            let mut client = Client::connect();
            client.send(&json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}));
            client.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
            client.call(1, "gent_chat_send");
            assert_eq!(client.next_id().await, 0);
            assert_eq!(client.next_id().await, 1);
        })
        .await;
}

#[tokio::test]
async fn a_cancelled_call_is_dropped_without_a_reply() {
    LocalSet::new()
        .run_until(async {
            let mut client = Client::connect();
            client.call(1, "gent_chat_wait");
            client.send(&json!({
                "jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}
            }));
            client.list(2);
            assert_eq!(client.next_id().await, 2);
            client.call(3, "gent_chat_wait");
            client.release_wait.notify_one();
            assert_eq!(client.next_id().await, 3);
        })
        .await;
}

#[tokio::test]
async fn the_end_of_input_ends_the_server_after_the_open_calls_are_answered() {
    LocalSet::new()
        .run_until(async {
            let mut client = Client::connect();
            client.call(1, "gent_chat_wait");
            client.list(2);
            assert_eq!(client.next_id().await, 2);
            let Client {
                requests,
                mut replies,
                release_wait,
                mut server,
            } = client;
            drop(requests);
            assert!(timeout(STILL_OPEN, &mut server).await.is_err());
            release_wait.notify_one();
            timeout(PATIENCE, server)
                .await
                .expect("the server ends with its last call")
                .unwrap();
            assert_eq!(replies.recv().await.unwrap()["id"], 1);
            assert!(replies.recv().await.is_none());
        })
        .await;
}

#[test]
fn only_the_chat_server_carries_guidance_and_it_fits_claude_codes_bound() {
    let chat = initialized(Some("chat"));
    let guidance = chat["instructions"].as_str().unwrap();
    assert!(guidance.contains("gent_chat_history"));
    assert!(guidance.contains("gent_chat_run"));
    assert!(guidance.len() <= 4096);
    let goal = initialized(Some("goal"));
    assert!(
        goal["instructions"]
            .as_str()
            .is_some_and(|text| text.contains("gent_goal_set"))
    );
}

#[test]
fn internal_servers_expose_only_their_owned_tools() {
    assert!(tools(Some("automations")).is_empty());
    assert!(tools(Some("forge")).is_empty());
    assert!(!tool_available(Some("automations"), "gent_automation_run"));
    assert!(!tool_available(None, "gent_forge_list"));
    assert_eq!(tools(Some("goal")).len(), 3);
    for tool in ["gent_goal_get", "gent_goal_set", "gent_goal_update"] {
        assert!(tool_available(Some("goal"), tool));
        assert!(!tool_available(Some("chat"), tool));
    }
    assert!(!tool_available(Some("goal"), "gent_chat_list"));
}

#[test]
fn mcp_structured_result_preserves_objects_and_wraps_lists_and_scalars() {
    for value in [
        json!([]),
        json!([1, 2]),
        json!(null),
        json!("text"),
        json!(true),
        json!(42),
        json!({"items":[]}),
    ] {
        let reply = successful_tool_result(json!(7), value.clone());
        assert_eq!(reply["id"], 7);
        assert_eq!(
            reply["result"]["content"][0]["text"],
            serde_json::to_string(&value).unwrap()
        );
        assert!(reply["result"]["structuredContent"].is_object());
        if value.is_object() {
            assert_eq!(reply["result"]["structuredContent"], value);
        } else {
            assert_eq!(reply["result"]["structuredContent"]["result"], value);
        }
        assert!(reply["result"].get("isError").is_none());
    }
}
