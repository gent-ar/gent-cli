use std::{fs, sync::mpsc, time::Duration};

use gent_types::AgentChatCheckpointBoundary;

use super::*;
use crate::agent_chat_checkpoint_api::capture::support::{listed, repository, restore, turn};
use crate::workspace_git_gate::occupancy;

const SETTLE: Duration = Duration::from_millis(300);

fn sent(
    runtime: &RuntimeFacade,
    conversation: &AgentChatConversationId,
) -> Result<Vec<AgentChatIntentFrame>, AgentChatIntentError> {
    runtime.agent_chat_intent(AgentChatIntentFrame::SendPrompt {
        request_id: AgentChatRequestId("sent-during-restore".into()),
        receipt_id: ReceiptId("sent-during-restore".into()),
        conversation_id: conversation.clone(),
        text: "carry on".into(),
        attachment_ids: vec![],
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_sent_during_a_restore_waits_and_starts_on_the_restored_files() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = facade(directory.path()).await;
    let ledger = runtime.conversation_links().unwrap().clone();
    let (_repository, folder) = repository();
    let conversation = root_with_selection(
        &runtime,
        "restored",
        &folder,
        AgentChatSelection {
            provider: AgentChatProvider::Claude,
            model: "haiku".into(),
            effort: AgentChatEffort::Low,
            mode: AgentChatMode::Agent,
        },
    );
    turn(
        &ledger,
        &conversation,
        "first",
        &folder,
        "main.rs",
        "agent\n",
    );
    let begin = listed(&ledger, &conversation).pop().unwrap();

    let (done, on_done) = mpsc::channel();
    let accepted = std::thread::scope(|scope| {
        let restoring = occupancy::restore(&folder.display().to_string());
        let sending = scope.spawn(|| {
            let outcome = sent(&runtime, &conversation);
            done.send(()).unwrap();
            outcome
        });
        assert!(on_done.recv_timeout(SETTLE).is_err());
        assert!(!ledger.conversation_has_open_turn(&conversation.0).unwrap());
        restore(&ledger, &conversation, &begin, "during").unwrap();
        drop(restoring);
        sending.join().unwrap().unwrap()
    });
    let [AgentChatIntentFrame::Accepted { message_id, .. }] = accepted.as_slice() else {
        panic!("expected an accepted prompt");
    };
    crate::agent_chat_checkpoint_api::capture::LaunchCheckpoints::observer(ledger.clone())
        .launching(message_id);

    assert_eq!(
        fs::read_to_string(folder.join("main.rs")).unwrap(),
        "fn main() {}\n"
    );
    let started = listed(&ledger, &conversation)
        .into_iter()
        .find(|saved| {
            saved.boundary == AgentChatCheckpointBoundary::TurnStart
                && saved.checkpoint_id != begin.checkpoint_id
        })
        .unwrap();
    assert!(started.files_available);
    assert_eq!(
        started
            .changed_files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        ["main.rs"]
    );
}
