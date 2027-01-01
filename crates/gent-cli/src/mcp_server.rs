use std::{
    collections::HashMap,
    io::{self, Write},
    path::PathBuf,
};

use serde_json::{Value, json};
use tokio::{
    sync::mpsc::{UnboundedReceiver, unbounded_channel},
    task::{JoinSet, LocalSet},
};

pub(crate) async fn run(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    domain: Option<String>,
    conversation_id: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (sender, lines) = unbounded_channel();
    std::thread::spawn(move || io::stdin().lines().try_for_each(|line| sender.send(line)));
    let call = |id, params| {
        call_tool(
            data_dir.clone(),
            no_autostart,
            domain.clone(),
            conversation_id.clone(),
            id,
            params,
        )
    };
    LocalSet::new()
        .run_until(serve(lines, io::stdout(), domain.as_deref(), call))
        .await
}

async fn serve<F>(
    mut lines: UnboundedReceiver<io::Result<String>>,
    mut output: impl Write,
    domain: Option<&str>,
    call: impl Fn(Value, Value) -> F,
) -> Result<(), Box<dyn std::error::Error>>
where
    F: Future<Output = Value> + 'static,
{
    let mut calls = JoinSet::<Value>::new();
    let mut open = HashMap::new();
    loop {
        tokio::select! {
            Some(line) = lines.recv() => {
                let request: Value = serde_json::from_str(&line?)?;
                let method = request["method"].as_str().unwrap_or_default();
                match (request.get("id"), method) {
                    (Some(id), "tools/call") => {
                        let running = calls.spawn_local(call(id.clone(), request["params"].clone()));
                        open.insert(id.to_string(), running);
                    }
                    (Some(id), _) => write_line(&mut output, &answer(domain, id, method))?,
                    (None, "notifications/cancelled") => {
                        if let Some(running) = open.remove(&request["params"]["requestId"].to_string()) {
                            running.abort();
                        }
                    }
                    (None, _) => {}
                }
            }
            Some(finished) = calls.join_next() => match finished {
                Ok(reply) => {
                    open.remove(&reply["id"].to_string());
                    write_line(&mut output, &reply)?;
                }
                Err(error) if error.is_cancelled() => {}
                Err(error) => return Err(error.into()),
            },
            else => return Ok(()),
        }
    }
}

fn write_line(output: &mut impl Write, reply: &Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(reply)?;
    line.push(b'\n');
    output.write_all(&line)?;
    output.flush()
}

fn answer(domain: Option<&str>, id: &Value, method: &str) -> Value {
    match method {
        "initialize" => json!({"jsonrpc":"2.0","id":id,"result":initialized(domain)}),
        "tools/list" => json!({"jsonrpc":"2.0","id":id,"result":{"tools":tools(domain)}}),
        _ => json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"method not found"}}),
    }
}

fn initialized(domain: Option<&str>) -> Value {
    let mut result = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "gent", "version": env!("CARGO_PKG_VERSION")}
    });
    if let Some(instruction) = domain.and_then(gent_types::internal_tools::instruction) {
        result["instructions"] = instruction.into();
    }
    result
}

fn tools(domain: Option<&str>) -> Vec<Value> {
    gent_types::internal_tools::tools(domain)
}

fn tool_available(domain: Option<&str>, name: &str) -> bool {
    tools(domain)
        .iter()
        .any(|tool| tool["name"].as_str() == Some(name))
}

async fn call_tool(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    domain: Option<String>,
    conversation_id: Option<String>,
    id: Value,
    params: Value,
) -> Value {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let args = params.get("arguments").cloned().unwrap_or_default();
    if !tool_available(domain.as_deref(), name) {
        return json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"tool is not available from this Gent MCP server"}});
    }
    let conversation_id = conversation_id.as_deref();
    let result = match name {
        name if name.starts_with("gent_goal_") => {
            crate::goal_mcp_tools::call(data_dir, no_autostart, conversation_id, name, &args).await
        }
        name if name.starts_with("gent_chat_") => {
            crate::chat_mcp_tools::call(data_dir, no_autostart, conversation_id, name, &args).await
        }
        _ => Err("unknown Gent tool".into()),
    };
    match result {
        Ok(value) => successful_tool_result(id, value),
        Err(error) => {
            json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":error.to_string()}],"isError":true}})
        }
    }
}

fn successful_tool_result(id: Value, value: Value) -> Value {
    let text = serde_json::to_string(&value).unwrap_or_default();
    let structured = if value.is_object() {
        value
    } else {
        json!({"result": value})
    };
    json!({"jsonrpc":"2.0","id":id,"result":{
        "content":[{"type":"text","text":text}],"structuredContent":structured
    }})
}

#[cfg(test)]
#[path = "mcp_server_tests.rs"]
mod tests;
