use gent_protocol::{AgentChatIntentFrame as Frame, AgentChatSubscriptionEnd};

#[path = "agent_chat_transport_reply_links.rs"]
mod links;
#[path = "agent_chat_transport_reply_shapes.rs"]
mod shapes;

pub(super) fn validate_replies(request: &Frame, replies: &[Frame]) -> Result<(), &'static str> {
    match request {
        Frame::Subscribe {
            request_id,
            after_cursor,
            ..
        } => validate_subscription(request_id, *after_cursor, replies),
        Frame::CreateConversation { .. } | Frame::CreateWorktreeConversation { .. } => {
            shapes::created(request, replies)
        }
        Frame::ImportTranscript { .. } => shapes::transcript_imported(request, replies),
        Frame::SwitchSelection { .. } => shapes::switched(request, replies),
        Frame::SendPrompt { .. }
        | Frame::ContinueFromSavedHistory { .. }
        | Frame::QueuePrompt { .. }
        | Frame::SendPromptWithTools { .. }
        | Frame::QueuePromptWithTools { .. }
        | Frame::Decision { .. } => shapes::accepted(request, replies),
        Frame::CancelQueuedPrompt { .. } => shapes::queued_prompt_canceled(request, replies),
        Frame::ArchiveConversation { .. } => shapes::conversation_archived(request, replies),
        Frame::DiscardConversation(discard) => match replies {
            [Frame::ConversationDiscarded(discarded)] if discarded == discard => Ok(()),
            _ => Err("a conversation discard requires one matching result"),
        },
        Frame::RenameConversation(rename) => match replies {
            [Frame::ConversationRenamed(renamed)]
                if renamed.request_id == rename.request_id
                    && renamed.receipt.receipt_id == rename.receipt_id
                    && renamed.conversation_id == rename.conversation_id =>
            {
                Ok(())
            }
            _ => Err("a conversation rename requires one matching durable result"),
        },
        Frame::CarryOverOpenTasks(carry) => match replies {
            [Frame::OpenTasksCarriedOver(carried)] if carried.answers(carry) => Ok(()),
            _ => Err("a task carry-over requires one matching durable result"),
        },
        Frame::RunUserCommand(run) => match replies {
            [Frame::UserCommandStarted(started)]
                if started.request_id == run.request_id
                    && started.receipt.receipt_id == run.receipt_id
                    && started.conversation_id == run.conversation_id =>
            {
                Ok(())
            }
            _ => Err("a user command requires one matching durable start"),
        },
        Frame::StopUserCommand(stop) => match replies {
            [Frame::UserCommandStopRequested(stopped)]
                if stopped.request_id == stop.request_id
                    && stopped.receipt.receipt_id == stop.receipt_id
                    && stopped.conversation_id == stop.conversation_id
                    && stopped.command_id == stop.command_id =>
            {
                Ok(())
            }
            _ => Err("a user command stop requires one matching durable result"),
        },
        Frame::SteerPromptForTurn(_) => shapes::atomic_steer_accepted(request, replies),
        Frame::SteerQueuedPrompt { .. } | Frame::SteerQueuedPromptForTurn { .. } => {
            shapes::queued_prompt_steered(request, replies)
        }
        Frame::Interrupt { .. } => shapes::interrupted(request, replies),
        Frame::WarmProvider(warm) => match replies {
            [Frame::ProviderWarm(result)]
                if result.request_id == warm.request_id
                    && result.conversation_id == warm.conversation_id
                    && result.run_id == warm.run_id =>
            {
                Ok(())
            }
            _ => Err("a provider warm-up requires one matching result"),
        },
        Frame::ForkConversation { .. } => shapes::forked(request, replies),
        Frame::CreateLinkedConversation(_) => links::linked_conversation_created(request, replies),
        Frame::SendToConversation { .. } => links::conversation_message_delivered(request, replies),
        Frame::WaitForConversations { .. } => links::conversation_wait_settled(request, replies),
        Frame::ListLinkedConversations { .. } => links::conversation_links(request, replies),
        Frame::ReadConversationHistory(read) => match replies {
            [Frame::ConversationHistory(reply)]
                if reply.request_id == read.request_id
                    && reply.page.conversation_id
                        == read
                            .target_conversation_id
                            .as_ref()
                            .unwrap_or(&read.from_conversation_id)
                            .0 =>
            {
                Ok(())
            }
            _ => Err("a history read requires one matching page"),
        },
        Frame::SubscriptionEvent { .. }
        | Frame::SubscriptionEnded { .. }
        | Frame::Created { .. }
        | Frame::TranscriptImported { .. }
        | Frame::Switched { .. }
        | Frame::Accepted { .. }
        | Frame::Interrupted { .. }
        | Frame::ProviderWarm(_)
        | Frame::QueuedPromptCanceled { .. }
        | Frame::ConversationArchived { .. }
        | Frame::ConversationDiscarded(_)
        | Frame::ConversationRenamed(_)
        | Frame::OpenTasksCarriedOver(_)
        | Frame::UserCommandStarted(_)
        | Frame::UserCommandStopRequested(_)
        | Frame::QueuedPromptSteered { .. }
        | Frame::Forked { .. }
        | Frame::LinkedConversationCreated { .. }
        | Frame::ConversationMessageDelivered { .. }
        | Frame::ConversationWaitSettled { .. }
        | Frame::ConversationLinks { .. }
        | Frame::ConversationHistory(_) => Err("agent chat response frames are server-only"),
    }
}

fn validate_subscription(
    request_id: &gent_types::AgentChatRequestId,
    after_cursor: u64,
    replies: &[Frame],
) -> Result<(), &'static str> {
    let Some((last, events)) = replies.split_last() else {
        return Err("a chat subscription must end explicitly");
    };
    if !matches!(last, Frame::SubscriptionEnded { request_id: reply_id, reason: AgentChatSubscriptionEnd::ServerClosing | AgentChatSubscriptionEnd::ResyncRequired } if reply_id == request_id)
    {
        return Err("a chat subscription must end with its matching terminal frame");
    }
    let mut cursor = after_cursor;
    for event in events {
        let Frame::SubscriptionEvent {
            request_id: reply_id,
            event,
        } = event
        else {
            return Err("chat subscription replies may contain only events before termination");
        };
        if reply_id != request_id || event.cursor <= cursor {
            return Err("chat subscription event correlation or cursor is invalid");
        }
        cursor = event.cursor;
    }
    Ok(())
}
