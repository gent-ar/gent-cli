use gent_ports::{AgentChatReadLedger, ConversationSummaryLedger, SummaryPoint, SummarySettlement};
use gent_types::{ConversationArtifact, ConversationArtifactKind, ConversationArtifactStatus};

use super::*;

fn write(chat: &Chat, completed: usize, written: &[(ConversationArtifactKind, &str)]) {
    let material = chat
        .ledger
        .summary_material(&chat.id.0, &chat.turns[completed])
        .unwrap()
        .unwrap();
    let through = material.messages[0].cursor;
    let source_turn_ids = material
        .messages
        .iter()
        .map(|message| message.turn_id.clone())
        .collect::<Vec<_>>();
    chat.ledger
        .settle_summary(&SummarySettlement {
            conversation_id: chat.id.0.clone(),
            expected: material.point,
            next: SummaryPoint {
                covered_through: through,
                asked_through: through,
                turns: 1,
            },
            artifacts: written
                .iter()
                .map(|(kind, text)| ConversationArtifact {
                    artifact_id: format!("{text}-{kind:?}"),
                    conversation_id: chat.id.0.clone(),
                    kind: *kind,
                    source_turn_ids: source_turn_ids.clone(),
                    provider: "codex".into(),
                    model_version: "fixture".into(),
                    input_digest: "digest".into(),
                    status: ConversationArtifactStatus::Completed,
                    text: Some((*text).into()),
                    supersedes_artifact_id: match kind {
                        ConversationArtifactKind::Title => &material.title,
                        ConversationArtifactKind::Recap => &material.recap,
                    }
                    .latest_artifact_id
                    .clone(),
                })
                .collect(),
            source_turn_ids,
        })
        .unwrap();
}

fn shown(chat: &Chat) -> (Option<String>, Option<String>) {
    let summary = chat.ledger.read_agent_chat_summary(&chat.id.0).unwrap();
    (summary.title, summary.recap)
}

const BOTH: [(ConversationArtifactKind, &str); 2] = [
    (ConversationArtifactKind::Title, "Work"),
    (ConversationArtifactKind::Recap, "Did it all"),
];

#[test]
fn a_restore_drops_the_recap_of_undone_work_and_the_next_one_covers_what_is_left() {
    let mut chat = chat(&["one", "two", "three"]);
    write(&chat, 2, &BOTH);
    chat.restore("turnEnd-one");
    assert_eq!(shown(&chat), (Some("Work".into()), None));
    chat.turn("four");
    let material = chat
        .ledger
        .summary_material(&chat.id.0, &chat.turns[3])
        .unwrap()
        .unwrap();
    assert_eq!(material.point, SummaryPoint::default());
    let texts = material
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(texts, ["answer four", "ask four", "answer one", "ask one"]);
    write(
        &chat,
        3,
        &[(ConversationArtifactKind::Recap, "One and four")],
    );
    assert_eq!(shown(&chat).1.as_deref(), Some("One and four"));
}

#[test]
fn a_restore_keeps_a_recap_that_describes_only_kept_work() {
    let mut chat = chat(&["one"]);
    write(&chat, 0, &BOTH);
    chat.turn("two");
    chat.restore("turnEnd-one");
    assert_eq!(shown(&chat).1.as_deref(), Some("Did it all"));
}

#[test]
fn a_recap_written_while_its_work_is_undone_is_thrown_away() {
    let chat = chat(&["one", "two"]);
    let material = chat
        .ledger
        .summary_material(&chat.id.0, &chat.turns[1])
        .unwrap()
        .unwrap();
    chat.restore("turnEnd-one");
    chat.ledger
        .settle_summary(&SummarySettlement {
            conversation_id: chat.id.0.clone(),
            source_turn_ids: chat.turns.clone(),
            expected: material.point,
            next: SummaryPoint {
                covered_through: 4,
                asked_through: 4,
                turns: 2,
            },
            artifacts: Vec::new(),
        })
        .unwrap();
    assert!(
        chat.ledger
            .summary_material(&chat.id.0, &chat.turns[1])
            .unwrap()
            .is_none()
    );
    let kept = chat
        .ledger
        .summary_material(&chat.id.0, &chat.turns[0])
        .unwrap()
        .unwrap();
    assert_eq!(kept.point, SummaryPoint::default());
}
