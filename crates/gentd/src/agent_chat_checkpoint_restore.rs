use std::path::Path;

use gent_git::Repository;
use gent_git::checkpoints::{self, RestorePlan};
use gent_ports::{AgentChatCheckpointLedger, OpenTurnLedger};
use gent_protocol::CheckpointRestoreBlocked;
use gent_runtime::RuntimeError;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatCheckpointBoundary, AgentChatCheckpointFileRestore, AgentChatCheckpointFiles,
    AgentChatCheckpointPreparation, AgentChatCheckpointRestore, AgentChatCheckpointRestored,
    AgentChatRejection, AgentChatRunId, AgentChatTurnCheckpointCapture, path_within,
};

use super::capture::{checkpoint_id, recording, save};
use crate::agent_chat_intent_error::{AgentChatIntentError, RejectionDetails};
use crate::startup::unix_millis;
use crate::workspace_git_gate::{gate, occupancy};

pub(super) fn restore(
    ledger: &SqliteLedger,
    restore: &AgentChatCheckpointRestore,
    idempotency_key: &str,
    run_id: &AgentChatRunId,
) -> Result<AgentChatCheckpointRestored, AgentChatIntentError> {
    let prepare = || {
        ledger
            .prepare_checkpoint_restore(restore, idempotency_key)
            .map_err(|error| AgentChatIntentError::from(RuntimeError::Ledger(error)))
    };
    let commit = match prepare()? {
        AgentChatCheckpointPreparation::Replayed(restored) => return Ok(*restored),
        AgentChatCheckpointPreparation::Ready { commit } => commit,
    };
    let settle = |files: &AgentChatCheckpointFiles| {
        ledger
            .settle_checkpoint_restore(restore, idempotency_key, run_id, files)
            .map_err(|error| AgentChatIntentError::from(RuntimeError::Ledger(error)))
    };
    if !restore.restore_files {
        return settle(&AgentChatCheckpointFiles::untouched(
            AgentChatCheckpointFileRestore::NotRequested,
        ));
    }
    let unavailable =
        AgentChatCheckpointFiles::untouched(AgentChatCheckpointFileRestore::Unavailable);
    let workspace = ledger
        .conversation_workspace_path(&restore.conversation_id.0)
        .map_err(RuntimeError::Ledger)?;
    let (Some(commit), Some(workspace)) = (commit, workspace) else {
        return settle(&unavailable);
    };
    let directory = Path::new(&workspace);
    let repository = Repository::require(directory).map_err(|failure| refused(&failure.message))?;
    gate(repository.root()).mutate(|| {
        let _exclusion = occupancy::restore(&workspace);
        if let AgentChatCheckpointPreparation::Replayed(restored) = prepare()? {
            return Ok(*restored);
        }
        require_unused(ledger, &restore.conversation_id.0, &workspace)?;
        let Some(plan) = checkpoints::plan_restore(directory, &commit)
            .map_err(|failure| refused(&failure.message))?
        else {
            return settle(&unavailable);
        };
        let recovery = keep_current_files(ledger, restore, directory, &plan)
            .map_err(|reason| refused(&reason))?;
        let restoration = plan.apply();
        settle(&AgentChatCheckpointFiles {
            file_restore: AgentChatCheckpointFileRestore::Restored,
            restored_files: restoration.restored,
            unrestored_files: restoration.unrestored,
            recovery_checkpoint_id: Some(recovery.clone()),
        })
        .map_err(|error| AgentChatIntentError {
            message: format!(
                "the files were restored but the conversation was not rewound: {}; checkpoint {recovery} holds the files as they were",
                error.message
            ),
            ..error
        })
    })
}

fn refused(reason: &str) -> AgentChatIntentError {
    format!("no file was changed because the restore could not be prepared: {reason}").into()
}

fn require_unused(
    ledger: &SqliteLedger,
    conversation_id: &str,
    workspace: &str,
) -> Result<(), AgentChatIntentError> {
    let resolved = std::fs::canonicalize(workspace)
        .map_or_else(|_| workspace.to_owned(), |path| path.display().to_string());
    let volume = Path::new(&resolved)
        .ancestors()
        .last()
        .map_or_else(|| resolved.clone(), |root| root.display().to_string());
    let open = ledger
        .open_turn_conversations_within(&volume)
        .map_err(RuntimeError::Ledger)?;
    let user = open.into_iter().find(|open| {
        open.conversation_id.0 != conversation_id
            && [workspace, &resolved].iter().any(|path| {
                path_within(path, &open.execution_path) || path_within(&open.execution_path, path)
            })
    });
    let Some(user) = user else {
        return Ok(());
    };
    let rejection = AgentChatRejection::CheckpointRestoreBlockedByWorkspaceTurn;
    Err(AgentChatIntentError {
        code: rejection.code(),
        message: format!(
            "{rejection}: conversation {} is working in {}",
            user.conversation_id.0, user.execution_path
        ),
        details: Some(RejectionDetails::Checkpoint(CheckpointRestoreBlocked {
            blocking_conversation_id: user.conversation_id.0,
        })),
    })
}

fn keep_current_files(
    ledger: &SqliteLedger,
    restore: &AgentChatCheckpointRestore,
    workspace: &Path,
    plan: &RestorePlan,
) -> Result<String, String> {
    let _recording = recording(&restore.conversation_id.0);
    let id = checkpoint_id(
        &format!(
            "{}:{}:{}",
            restore.request_id.0,
            plan.before.tree,
            plan.exact_tree.as_deref().unwrap_or_default()
        ),
        AgentChatCheckpointBoundary::BeforeRestore,
    );
    let text = |error: gent_ports::LedgerError| error.to_string();
    if let Some(Some(_)) = ledger.checkpoint_commit(&id).map_err(text)? {
        return Ok(id);
    }
    let run_id = ledger
        .current_checkpoint_run(&restore.conversation_id.0)
        .map_err(text)?;
    checkpoints::keep(workspace, &id, &plan.before.commit).map_err(|failure| failure.message)?;
    save(
        ledger,
        workspace,
        AgentChatTurnCheckpointCapture {
            checkpoint_id: id.clone(),
            host_epoch: restore.host_epoch,
            conversation_id: restore.conversation_id.clone(),
            run_id: AgentChatRunId(run_id),
            turn_id: None,
            boundary: AgentChatCheckpointBoundary::BeforeRestore,
            during_turn_id: None,
            restoring_checkpoint_id: Some(restore.checkpoint_id.clone()),
            commit: Some(plan.before.commit.clone()),
            changed_files: Vec::new(),
            changed_files_truncated: false,
            created_at_unix_ms: unix_millis(),
        },
    )?;
    Ok(id)
}
