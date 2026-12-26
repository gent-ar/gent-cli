use std::{future::Future, path::PathBuf, task::Poll};

use gent_protocol::model_catalog::ModelCatalog;
use gent_types::{
    AgentChatProvider, AgentChatRejection, MAX_CONVERSATION_RUN_TASKS,
    MAX_CONVERSATION_WAIT_SECONDS,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    chat_links_cli::{self, CallerConversation, NewChat},
    cli_error::CliError,
    model_catalog_cli,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Delegation {
    Wait,
    Async,
}

#[cfg(test)]
pub(crate) fn tools() -> Vec<Value> {
    gent_types::internal_tools::tools(Some("chat"))
}

pub(crate) async fn call(
    data_dir: Option<PathBuf>,
    no_autostart: bool,
    conversation_id: Option<&str>,
    name: &str,
    args: &Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let caller = caller(conversation_id, args)?;
    match name {
        "gent_chat_create" => {
            let chat = NewChat {
                label: text(args, "label")?,
                prompt: optional_text(args, "prompt"),
                workspace_path: optional_text(args, "workspacePath"),
                provider: provider(args)?,
                model: optional_text(args, "model"),
                isolation: choice(args, "isolation", &["shared", "worktree"])?.unwrap_or_default(),
            };
            let wake: Option<Delegation> = choice(args, "mode", &["async"])?;
            chat_links_cli::create(data_dir, no_autostart, &caller, chat, wake.is_some()).await
        }
        "gent_chat_run" => {
            let tasks = run_tasks(args)?;
            let mode: Option<Delegation> = choice(args, "mode", &["wait", "async"])?;
            if mode == Some(Delegation::Async) {
                return run_report(
                    join_all(tasks.into_iter().map(|chat| {
                        chat_links_cli::create(data_dir.clone(), no_autostart, &caller, chat, true)
                    }))
                    .await,
                );
            }
            let timeout =
                whole_number(args, "timeoutSeconds").unwrap_or(MAX_CONVERSATION_WAIT_SECONDS);
            run_report(
                join_all(tasks.into_iter().map(|chat| {
                    chat_links_cli::run(data_dir.clone(), no_autostart, &caller, chat, timeout)
                }))
                .await,
            )
        }
        "gent_chat_send" => {
            chat_links_cli::send(
                data_dir,
                no_autostart,
                &caller,
                text(args, "targetConversationId")?,
                text(args, "message")?,
            )
            .await
        }
        "gent_chat_wait" => {
            chat_links_cli::wait(
                data_dir,
                no_autostart,
                &caller,
                conversation_ids(args)?,
                whole_number(args, "timeoutSeconds").unwrap_or(300),
            )
            .await
        }
        "gent_chat_list" => {
            let mut thread = chat_links_cli::list(data_dir.clone(), no_autostart, &caller).await?;
            let catalog = model_catalog_cli::read_if_exposed(data_dir, no_autostart).await?;
            thread["providers"] = providers(catalog.as_ref());
            Ok(thread)
        }
        "gent_chat_history" => {
            chat_links_cli::history(
                data_dir,
                no_autostart,
                &caller,
                optional_text(args, "targetConversationId"),
                args.get("beforeOrdinal").and_then(Value::as_u64),
                whole_number(args, "maxBytes"),
            )
            .await
        }
        _ => Err("unknown Gent chat tool".into()),
    }
}

fn run_tasks(args: &Value) -> Result<Vec<NewChat>, Box<dyn std::error::Error>> {
    let tasks = args
        .get("tasks")
        .and_then(Value::as_array)
        .filter(|tasks| (1..=MAX_CONVERSATION_RUN_TASKS).contains(&tasks.len()))
        .ok_or_else(|| format!("tasks must list one to {MAX_CONVERSATION_RUN_TASKS} tasks"))?;
    tasks
        .iter()
        .map(|task| {
            Ok(NewChat {
                label: text(task, "label")?,
                prompt: Some(text(task, "prompt")?),
                workspace_path: None,
                provider: provider(task)?,
                model: optional_text(task, "model"),
                isolation: choice(task, "isolation", &["shared", "worktree"])?.unwrap_or_default(),
            })
        })
        .collect()
}

async fn join_all<F: Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut pending: Vec<_> = futures
        .map(|future| (Some(Box::pin(future)), None))
        .collect();
    std::future::poll_fn(|context| {
        for (future, output) in &mut pending {
            if let Some(running) = future
                && let Poll::Ready(value) = running.as_mut().poll(context)
            {
                *output = Some(value);
                *future = None;
            }
        }
        if pending.iter().all(|(future, _)| future.is_none()) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    pending
        .into_iter()
        .filter_map(|(_, output)| output)
        .collect()
}

fn run_report(
    outcomes: Vec<Result<Value, Box<dyn std::error::Error>>>,
) -> Result<Value, Box<dyn std::error::Error>> {
    let results: Vec<Value> = outcomes
        .into_iter()
        .map(|outcome| outcome.unwrap_or_else(|error| failed_task(error.as_ref())))
        .collect();
    let failed = results.iter().all(|result| result.get("error").is_some());
    let report = json!({ "results": results });
    if failed {
        return Err(report.to_string().into());
    }
    Ok(report)
}

fn failed_task(error: &(dyn std::error::Error + 'static)) -> Value {
    let code = error
        .downcast_ref::<CliError>()
        .and_then(CliError::code)
        .unwrap_or("conversationRunUnavailable");
    json!({"error": {"code": code, "message": error.to_string()}})
}

fn provider(args: &Value) -> Result<Option<AgentChatProvider>, Box<dyn std::error::Error>> {
    let Some(name) = optional_text(args, "provider") else {
        return Ok(None);
    };
    serde_json::from_value(Value::String(name.trim().to_ascii_lowercase()))
        .map(Some)
        .map_err(|_| {
            let known =
                AgentChatProvider::ALL.map(|known| json!(known).as_str().map(str::to_owned));
            CliError::daemon(
                AgentChatRejection::SelectionProviderUnknown.code(),
                format!(
                    "`{name}` is not a Gent provider; choose one of: {}",
                    known.into_iter().flatten().collect::<Vec<_>>().join(", ")
                ),
            )
            .into()
        })
}

fn providers(catalog: Option<&ModelCatalog>) -> Value {
    catalog
        .map(|catalog| &catalog.providers[..])
        .unwrap_or_default()
        .iter()
        .map(|entry| {
            json!({
                "provider": entry.provider,
                "availability": json!(entry.availability)["state"],
                "defaultModel": entry.subagent_model().map(|choice| &choice.model).or_else(|| {
                    entry.models.iter().find(|model| model.is_default).map(|model| &model.id)
                }),
                "models": entry.models.iter().map(|model| &model.id).collect::<Vec<_>>(),
            })
        })
        .collect()
}

fn caller(
    conversation_id: Option<&str>,
    args: &Value,
) -> Result<CallerConversation, Box<dyn std::error::Error>> {
    conversation_id
        .map(str::to_owned)
        .or_else(|| optional_text(args, "conversationId"))
        .filter(|value| !value.trim().is_empty())
        .map(CallerConversation)
        .ok_or_else(|| {
            "gentd did not bind this MCP server to a conversation; pass conversationId".into()
        })
}

fn conversation_ids(args: &Value) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let values = args
        .get("conversationIds")
        .and_then(Value::as_array)
        .ok_or("conversationIds must be an array of conversation identifiers")?;
    values
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "conversationIds must contain only strings".into())
        })
        .collect()
}

fn whole_number(args: &Value, key: &str) -> Option<u32> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

fn choice<T: DeserializeOwned>(
    args: &Value,
    key: &str,
    offered: &[&str],
) -> Result<Option<T>, Box<dyn std::error::Error>> {
    let Some(value) = args.get(key).filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    value
        .as_str()
        .filter(|name| offered.contains(name))
        .and_then(|_| serde_json::from_value(value.clone()).ok())
        .map(Some)
        .ok_or_else(|| format!("{key} must be one of: {}", offered.join(", ")).into())
}

fn text(args: &Value, key: &str) -> Result<String, Box<dyn std::error::Error>> {
    optional_text(args, key).ok_or_else(|| format!("{key} is required").into())
}

fn optional_text(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
#[path = "chat_mcp_tools_tests.rs"]
mod tests;
