use std::path::PathBuf;

use gent_protocol::model_catalog::ModelCatalog;
use gent_types::{AgentChatProvider, AgentChatRejection};
use serde_json::{Value, json};

use crate::{
    chat_links_cli::{self, CallerConversation, NewChat},
    cli_error::CliError,
    model_catalog_cli,
};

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
            };
            chat_links_cli::create(data_dir, no_autostart, &caller, chat).await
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
                args.get("timeoutSeconds")
                    .and_then(Value::as_u64)
                    .and_then(|value| u32::try_from(value).ok())
                    .unwrap_or(300),
            )
            .await
        }
        "gent_chat_list" => {
            let mut thread = chat_links_cli::list(data_dir.clone(), no_autostart, &caller).await?;
            let catalog = model_catalog_cli::read_if_exposed(data_dir, no_autostart).await?;
            thread["providers"] = providers(catalog.as_ref());
            Ok(thread)
        }
        _ => Err("unknown Gent chat tool".into()),
    }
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
                "defaultModel": entry.models.iter().find(|model| model.is_default).map(|model| &model.id),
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
