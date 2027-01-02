mod conversation_summary_support;

use std::collections::BTreeSet;

use conversation_summary_support::{CHAT, Chat, EPOCH};
use gent_ports::{
    AgentChatArchiveLedger, ConversationArtifactLedger, ConversationSummaryLedger,
    NormalizedSessionBatchLedger,
};
use gent_runtime::{
    conversation_label_title::label_title,
    conversation_summary::MAX_SUMMARY_PROMPT_BYTES,
    conversation_summary_scheduler::{CompletedTurn, summary_model},
};
use gent_types::{
    AgentChatConversationId, AgentChatEffort, AgentChatMode, AgentChatPromptOrigin,
    AgentChatProvider, AgentChatSelection, ConversationArtifactKind, ReceiptId,
};

const TITLE: ConversationArtifactKind = ConversationArtifactKind::Title;
const RECAP: ConversationArtifactKind = ConversationArtifactKind::Recap;

const NOTHING: [&str; 0] = [];

#[test]
fn a_chat_is_titled_after_its_first_turn_and_recapped_by_its_sixth_in_one_call() {
    let mut chat = Chat::new();
    let asked = (0..7)
        .map(|_| chat.turn("ask", "answer"))
        .collect::<Vec<_>>();
    assert_eq!(asked[0], ["title"]);
    assert_eq!(asked[5], ["title recap"]);
    for quiet in [1, 2, 3, 4, 6] {
        assert!(asked[quiet].is_empty(), "turn {}", quiet + 1);
    }
    assert_eq!(chat.shown(TITLE).as_deref(), Some("Title 2"));
    assert_eq!(chat.shown(RECAP).as_deref(), Some("Recap 2"));
}

#[test]
fn a_long_first_answer_brings_both_texts_at_once() {
    let mut chat = Chat::new();
    assert_eq!(chat.turn("ask", &"word ".repeat(700)), ["title recap"]);
}

#[test]
fn small_talk_never_refreshes_and_real_progress_does() {
    let mut chat = Chat::new();
    for _ in 0..6 {
        chat.turn("ask", "answer");
    }
    for turn in 0..40 {
        assert!(chat.turn("thanks", "welcome").is_empty(), "turn {turn}");
    }
    assert_eq!(chat.turn("go on", &"word ".repeat(700)), ["title recap"]);
}

#[test]
fn a_refresh_gets_the_current_texts_and_only_the_new_messages() {
    let mut chat = Chat::new();
    chat.turn("the very first request", &"word ".repeat(700));
    for _ in 0..6 {
        chat.turn("second wave", &"more ".repeat(200));
    }
    let prompt = chat.prompts().pop().unwrap();
    assert!(prompt.contains("Current title: Title 1\nCurrent recap: Recap 1\n"));
    assert!(prompt.contains("user: second wave") && !prompt.contains("first request"));
    assert!(prompt.len() <= MAX_SUMMARY_PROMPT_BYTES);
}

#[test]
fn only_a_turn_the_user_started_is_evaluated() {
    let mut chat = Chat::new();
    let continuation = AgentChatPromptOrigin::GoalContinuation {
        goal_id: "goal".into(),
        continues_after_ordinal: 1,
    };
    let goal = chat.say_from(&continuation, "continue", "done");
    assert_eq!(chat.complete(&goal), NOTHING);
    let provider_turn = chat.ledger.start_provider_turn(CHAT, "run", EPOCH).unwrap();
    assert_eq!(chat.complete(&provider_turn), NOTHING);
    let delegated = AgentChatPromptOrigin::User {
        client_request_id: Some("linked-send-1".into()),
    };
    let delegated = chat.say_from(&delegated, "from another agent", "done");
    assert_eq!(chat.complete(&delegated), NOTHING);
    let asked = chat.say("ask", "answer");
    assert_eq!(chat.complete(&asked), ["title"]);
    assert_eq!(chat.complete(&asked), NOTHING);
}

#[test]
fn a_temporary_or_deleted_chat_is_never_summarized() {
    let mut chat = Chat::temporary();
    assert_eq!(chat.turn("ask", "answer"), NOTHING);
    let mut chat = Chat::new();
    let turn = chat.say("ask", "answer");
    chat.ledger
        .archive_agent_chat_conversation(
            &ReceiptId("delete".into()),
            EPOCH,
            &AgentChatConversationId(CHAT.into()),
        )
        .unwrap();
    assert_eq!(chat.complete(&turn), NOTHING);
}

#[test]
fn a_failure_keeps_the_previous_text_and_is_not_repeated_before_the_next_due_point() {
    let mut chat = Chat::new();
    let answer = "word ".repeat(700);
    chat.turn("ask", &answer);
    for _ in 0..5 {
        assert_eq!(chat.turn("ask", &answer), NOTHING);
    }
    chat.writer.answer("no json here");
    assert_eq!(chat.turn("ask", &answer), ["title recap"]);
    assert_eq!(chat.shown(TITLE).as_deref(), Some("Title 1"));
    assert_eq!(chat.shown(RECAP).as_deref(), Some("Recap 1"));
    chat.writer.recover();
    for turn in 0..5 {
        assert!(chat.turn("ask", &answer).is_empty(), "turn {turn}");
    }
    assert_eq!(chat.turn("ask", &answer), ["title recap"]);
    assert_eq!(chat.shown(RECAP).as_deref(), Some("Recap 3"));
}

#[test]
fn a_title_the_user_chose_is_neither_asked_for_nor_replaced() {
    let mut chat = Chat::new();
    chat.turn("ask", "answer");
    chat.rename(Some("Mine"));
    for _ in 0..4 {
        chat.turn("ask", "answer");
    }
    assert_eq!(chat.turn("ask", "answer"), ["recap"]);
    assert_eq!(chat.shown(TITLE).as_deref(), Some("Mine"));
    chat.rename(None);
    assert_eq!(chat.turn("ask", "answer"), ["title"]);
}

#[test]
fn a_title_the_user_chooses_while_the_model_writes_stays_and_the_recap_still_arrives() {
    let mut chat = Chat::new();
    chat.writer.rename_meanwhile(&chat.ledger);
    assert_eq!(chat.turn("ask", &"word ".repeat(700)), ["title recap"]);
    assert_eq!(chat.shown(TITLE).as_deref(), Some("Chosen meanwhile"));
    assert_eq!(chat.shown(RECAP).as_deref(), Some("Recap 1"));
}

#[test]
fn a_chat_named_after_its_label_gets_only_a_recap() {
    let mut chat = Chat::new();
    let first = chat.say("ask", &"word ".repeat(700));
    let label = label_title(CHAT, "Bounds audit", vec![first.clone()], "label".into()).unwrap();
    chat.ledger.create_conversation_artifact(&label).unwrap();
    assert_eq!(chat.complete(&first), ["recap"]);
}

#[test]
fn a_switch_that_is_off_makes_no_call_for_its_text() {
    let mut chat = Chat::new();
    chat.switch(Some(false), None);
    assert_eq!(chat.turn("ask", &"word ".repeat(700)), ["recap"]);
    chat.switch(None, Some(false));
    for _ in 0..10 {
        assert_eq!(chat.turn("ask", &"word ".repeat(700)), NOTHING);
    }
    let settings = chat.switch(Some(true), None);
    assert!(settings.titles && !settings.recaps);
    assert_eq!(chat.turn("ask", "answer"), ["title"]);
    assert_eq!(chat.ledger.summary_settings().unwrap(), settings);
}

#[test]
fn an_unchanged_text_is_not_written_again() {
    let mut chat = Chat::new();
    chat.writer.answer(r#"{"title":"Same","recap":"Same"}"#);
    let answer = "word ".repeat(700);
    for _ in 0..7 {
        chat.turn("ask", &answer);
    }
    assert_eq!(chat.prompts().len(), 2);
    let artifacts = chat.ledger.list_conversation_artifacts(CHAT).unwrap();
    assert_eq!(artifacts.len(), 2);
}

#[test]
fn every_call_uses_the_smallest_model_of_the_provider() {
    let mut chat = Chat::new();
    for _ in 0..7 {
        chat.turn("ask", &"word ".repeat(700));
    }
    assert_eq!(chat.writer.models(), BTreeSet::from(["haiku".to_owned()]));
    let selection = |provider, model: &str| AgentChatSelection {
        provider,
        model: model.into(),
        effort: AgentChatEffort::High,
        mode: AgentChatMode::Agent,
    };
    assert_eq!(
        [
            summary_model(&selection(AgentChatProvider::Codex, "gpt-6.3-astra")),
            summary_model(&selection(AgentChatProvider::Claurst, "local-model")),
        ],
        ["gpt-6-luna", "local-model"]
    );
}

#[test]
fn a_turn_of_another_chat_is_refused() {
    let mut chat = Chat::new();
    let turn = chat.say("ask", "answer");
    let elsewhere = CompletedTurn {
        conversation_id: "other".into(),
        turn_id: turn,
    };
    assert!(chat.scheduler.due(&elsewhere).unwrap().is_none());
}

#[test]
fn the_new_rules_ask_less_often_and_send_far_less_than_the_old_ones() {
    let costs = [10, 50, 200].map(|turns| {
        let mut chat = Chat::new();
        let (mut old_calls, mut old_bytes, mut transcript) = (0, 0, 0);
        for turn in 1..=turns {
            let (ask, answer) = (format!("request {turn} ").repeat(15), "answer ".repeat(200));
            transcript += ask.len() + answer.len() + "user: \nassistant: \n".len();
            if turn == 1 || turn % 6 == 0 {
                old_calls += 1;
                old_bytes += transcript.min(24_000);
            }
            chat.turn(&ask, &answer);
        }
        let prompts = chat.prompts();
        let bytes = prompts.iter().map(String::len).sum::<usize>();
        (turns, old_calls, old_bytes, prompts.len(), bytes)
    });
    assert_eq!(
        costs,
        [
            (10, 2, 10_983, 3, 10_220),
            (50, 9, 173_856, 8, 38_546),
            (200, 34, 773_856, 13, 65_186),
        ]
    );
}
