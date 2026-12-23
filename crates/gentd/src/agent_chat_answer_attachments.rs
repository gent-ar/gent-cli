use std::path::PathBuf;

use gent_ports::{AgentChatWorkspaceLedger, AttachmentLedger};
use gent_types::{
    AgentChatProvider, AnsweredFiles, AttachmentReference, AttachmentState,
    PermissionDecisionBinding, PermissionDecisionRequest, PermissionDecisionResponse,
    PermissionDecisionResponseKind,
};
use serde_json::Value;

use super::{PermissionExchangeError, StandaloneAgentChatPermissionPort, validate_response_input};
use crate::provider_attachments::{ResolvedTurnAttachment, read_verified, saved_file};

impl StandaloneAgentChatPermissionPort {
    pub(super) fn naming_its_files(
        &self,
        response: &PermissionDecisionResponse,
        provider: AgentChatProvider,
    ) -> Result<PermissionDecisionResponse, PermissionExchangeError> {
        let mut named = response.clone();
        if response.answer_attachments.is_empty() {
            return Ok(named);
        }
        let Ok(Some(pending)) = self.pending_for(response, provider) else {
            return Ok(named);
        };
        if response.response == PermissionDecisionResponseKind::Deny {
            return Err(invalid("files are attached to an answer"));
        }
        let answers = named
            .input
            .as_mut()
            .and_then(|input| input.get_mut("answers"))
            .and_then(Value::as_object_mut)
            .ok_or_else(|| invalid("files are attached to an answer"))?;
        let mut attached = Vec::new();
        for answer in &response.answer_attachments {
            let question = asked(&pending, &answer.question)?;
            let files = answer
                .attachment_ids
                .iter()
                .map(|id| self.attached_file(id))
                .collect::<Result<Vec<_>, _>>()?;
            attached.push((question, files));
        }
        let folder = self.answering_folder(&response.binding)?;
        for (question, files) in attached {
            let key = question
                .into_iter()
                .find(|key| answers.contains_key(*key))
                .unwrap_or(question[0]);
            let answer = answers.entry(key).or_insert(Value::Null);
            for file in files {
                let path = saved_file(&folder, &file.metadata.display_name, file.bytes())
                    .map_err(|_| PermissionExchangeError::AttachmentNeedsWorkspace)?;
                append(
                    answer,
                    format!(
                        "Attached file: {}, saved at {}",
                        path.file_name().unwrap_or_default().display(),
                        path.display()
                    ),
                )?;
            }
        }
        validate_response_input(named.input.as_ref())
            .map_err(PermissionExchangeError::InputInvalid)?;
        Ok(named)
    }

    pub(super) fn answered_files(
        &self,
        response: &PermissionDecisionResponse,
    ) -> Vec<AnsweredFiles> {
        response
            .answer_attachments
            .iter()
            .map(|answer| AnsweredFiles {
                question: answer.question.clone(),
                files: answer
                    .attachment_ids
                    .iter()
                    .filter_map(|id| self.ledger.find_attachment(id).ok().flatten())
                    .map(|transfer| AttachmentReference::from(&transfer.metadata))
                    .collect(),
            })
            .collect()
    }

    fn attached_file(&self, id: &str) -> Result<ResolvedTurnAttachment, PermissionExchangeError> {
        self.ledger
            .find_attachment(id)
            .ok()
            .flatten()
            .filter(|transfer| transfer.state == AttachmentState::Available)
            .and_then(|transfer| {
                let blobs = gent_store::FileAttachmentBlobs::open(&self.attachments).ok()?;
                read_verified(&blobs, transfer.metadata).ok()
            })
            .ok_or(PermissionExchangeError::AttachmentUnavailable)
    }

    fn answering_folder(
        &self,
        binding: &PermissionDecisionBinding,
    ) -> Result<PathBuf, PermissionExchangeError> {
        self.ledger
            .agent_chat_workspace_for_run(&binding.conversation_id.0, &binding.run_id.0)
            .ok()
            .map(|workspace| PathBuf::from(workspace.canonical_path))
            .filter(|folder| folder.is_dir())
            .ok_or(PermissionExchangeError::AttachmentNeedsWorkspace)
    }
}

fn asked<'a>(
    pending: &'a PermissionDecisionRequest,
    named: &str,
) -> Result<[&'a str; 2], PermissionExchangeError> {
    let question = pending
        .request
        .input
        .as_ref()
        .and_then(|input| input.get("questions"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|question| question["question"] == named || question["id"] == named)
        .ok_or_else(|| invalid("a file belongs to a question that was not asked"))?;
    if question.get("valueType").is_some() {
        return Err(invalid("this question takes a value and no files"));
    }
    let text = question["question"].as_str();
    let id = question["id"].as_str();
    text.or(id)
        .map(|first| [first, id.unwrap_or(first)])
        .ok_or_else(|| invalid("a file belongs to a question that was not asked"))
}

fn append(answer: &mut Value, line: String) -> Result<(), PermissionExchangeError> {
    match answer {
        Value::Null => *answer = line.into(),
        Value::String(text) if text.trim().is_empty() => *text = line,
        Value::String(text) => {
            text.push('\n');
            text.push_str(&line);
        }
        Value::Array(values) => values.push(line.into()),
        Value::Object(nested) => match nested.get_mut("answers") {
            Some(Value::Array(values)) => values.push(line.into()),
            _ => return Err(invalid("files are attached to a text answer")),
        },
        Value::Bool(_) | Value::Number(_) => {
            return Err(invalid("files are attached to a text answer"));
        }
    }
    Ok(())
}

fn invalid(message: &str) -> PermissionExchangeError {
    PermissionExchangeError::InputInvalid(format!("{message}; the request is still pending"))
}
