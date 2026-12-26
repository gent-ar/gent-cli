use gent_types::{ConversationActivityFact, ConversationMessageDelivery};
use ratatui::style::Color;

use super::clip;

pub(super) fn text(fact: &ConversationActivityFact) -> (String, Color) {
    match fact {
        ConversationActivityFact::SelectionUpdated {
            selection, state, ..
        } => (
            format!("Selection · {} · {state:?}", selection.model),
            Color::Cyan,
        ),
        ConversationActivityFact::ConversationCreated {
            child_conversation_id,
            label,
            ..
        } => (
            format!("Chat created · {} · {}", label, clip(child_conversation_id)),
            Color::Magenta,
        ),
        ConversationActivityFact::CreatedByConversation {
            parent_conversation_id,
            label,
            ..
        } => (
            format!(
                "Created by chat · {} · {}",
                label,
                clip(parent_conversation_id)
            ),
            Color::Magenta,
        ),
        ConversationActivityFact::ConversationMessageSent {
            target_conversation_id,
            delivery,
            preview,
            ..
        } => (
            format!(
                "Message {} to chat {} · {}",
                match delivery {
                    ConversationMessageDelivery::Queued => "queued",
                    ConversationMessageDelivery::Steered => "steered",
                },
                clip(target_conversation_id),
                clip(preview)
            ),
            Color::Cyan,
        ),
        ConversationActivityFact::ConversationWaitSettled {
            targets, timed_out, ..
        } => (
            format!(
                "Waited on {} chat{} · {}",
                targets.len(),
                if targets.len() == 1 { "" } else { "s" },
                if *timed_out {
                    "timed out"
                } else if targets
                    .iter()
                    .all(gent_types::ConversationWaitTarget::is_settled)
                {
                    "all settled"
                } else {
                    "a message arrived first"
                }
            ),
            if *timed_out {
                Color::Yellow
            } else {
                Color::Green
            },
        ),
        ConversationActivityFact::LinkedConversationState {
            child_conversation_id,
            phase,
            ..
        } => (
            format!("Linked chat {} · {phase:?}", clip(child_conversation_id)),
            Color::Magenta,
        ),
        ConversationActivityFact::ModelDownloadProgress {
            model_id,
            downloaded_bytes,
            total_bytes,
            phase,
            ..
        } => (
            total_bytes.map_or_else(
                || {
                    format!(
                        "Model {} · {phase:?} · {downloaded_bytes} bytes",
                        clip(model_id)
                    )
                },
                |total| {
                    format!(
                        "Model {} · {phase:?} · {downloaded_bytes}/{total} bytes",
                        clip(model_id)
                    )
                },
            ),
            Color::Yellow,
        ),
        ConversationActivityFact::SideQuestionSettled { status, .. } => {
            (format!("Side question · {status:?}"), Color::Cyan)
        }
        ConversationActivityFact::UserCommand {
            command,
            phase,
            exit_code,
            ..
        } => (
            exit_code.map_or_else(
                || format!("Command · {phase:?} · {}", clip(command)),
                |code| format!("Command · {phase:?} · exit code {code} · {}", clip(command)),
            ),
            Color::Yellow,
        ),
        _ => (String::new(), Color::DarkGray),
    }
}
