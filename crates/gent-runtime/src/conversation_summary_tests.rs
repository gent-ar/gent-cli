use gent_ports::SummarySettings;
use gent_types::{AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection};

use super::*;

fn message(cursor: u64, from_user: bool, text: &str) -> SummaryMessage {
    SummaryMessage {
        cursor,
        turn_id: format!("turn-{cursor}"),
        from_user,
        text: text.into(),
    }
}

fn request(title: bool, recap: bool, messages: Vec<SummaryMessage>) -> ConversationSummaryRequest {
    let material = SummaryMaterial {
        selection: AgentChatSelection {
            provider: AgentChatProvider::Claurst,
            model: "local".into(),
            effort: AgentChatEffort::Medium,
            mode: AgentChatMode::Agent,
        },
        account_id: None,
        settings: SummarySettings {
            titles: true,
            recaps: true,
        },
        title: CurrentSummary::default(),
        recap: CurrentSummary::default(),
        point: SummaryPoint::default(),
        new_user_turns: 1,
        messages,
    };
    let wanted = WantedSummaries { title, recap };
    ConversationSummaryRequest {
        conversation_id: "chat".into(),
        provider: "claurst".into(),
        model: "local".into(),
        account_id: None,
        wanted,
        prompt: prompt(&material, wanted),
        material,
    }
}

fn hello(title: bool, recap: bool) -> ConversationSummaryRequest {
    request(title, recap, vec![message(1, true, "hello")])
}

#[test]
fn the_prompt_holds_the_current_texts_and_the_new_messages_in_order() {
    let mut material = request(
        true,
        true,
        vec![
            message(2, false, "added\n\n  a form"),
            message(1, true, "add a login"),
        ],
    )
    .material;
    material.title.text = Some("Login page".into());
    material.recap.text = Some("Planned the page.".into());
    let prompt = prompt(
        &material,
        WantedSummaries {
            title: true,
            recap: true,
        },
    );
    assert!(prompt.contains("Write in the language of the user's messages below"));
    assert!(prompt.contains("Current title: Login page\nCurrent recap: Planned the page.\n"));
    assert!(prompt.ends_with("New messages:\nuser: add a login\nassistant: added a form\n"));
}

#[test]
fn only_the_wanted_keys_are_asked_for_and_read() {
    let title = hello(true, false);
    assert!(title.prompt.contains("\"title\": ") && !title.prompt.contains("\"recap\": "));
    let recap = hello(false, true);
    assert!(recap.prompt.contains("\"recap\": ") && !recap.prompt.contains("\"title\": "));
    let written = title
        .read(r#"{"title":"A useful title","recap":"not asked","other":1}"#)
        .unwrap();
    assert_eq!(
        (written.title.as_deref(), written.recap),
        (Some("A useful title"), None)
    );
}

#[test]
fn the_prompt_stays_within_its_bound_and_keeps_the_latest_request_of_the_user() {
    let messages = (1..=200)
        .rev()
        .map(|cursor| {
            message(
                cursor,
                cursor % 10 == 0,
                &format!("{cursor} {}", "é".repeat(2_000)),
            )
        })
        .collect();
    let prompt = request(true, true, messages).prompt;
    assert!(prompt.len() <= MAX_SUMMARY_PROMPT_BYTES, "{}", prompt.len());
    assert!(prompt.len() > MAX_SUMMARY_PROMPT_BYTES / 2);
    assert!(prompt.contains("user: 200 ") && prompt.contains("assistant: 199 "));
    assert!(!prompt.contains("assistant: 101 "));
}

#[test]
fn an_answer_without_a_usable_text_is_refused() {
    let request = hello(true, true);
    for (answer, error) in [
        ("not json", ConversationSummaryError::InvalidResponse),
        ("} {", ConversationSummaryError::InvalidResponse),
        (r#"{"title":"  "}"#, ConversationSummaryError::EmptyResponse),
    ] {
        assert_eq!(request.read(answer), Err(error), "{answer}");
    }
}

#[test]
fn long_texts_are_clipped_at_a_word_with_an_ellipsis() {
    let recap = |text: &str| {
        hello(false, true)
            .read(&format!("```json\n{{\"recap\":\"{text}\"}}\n```"))
            .unwrap()
            .recap
            .unwrap()
    };
    let clipped = recap(&"x ".repeat(3_000));
    assert!(clipped.len() <= MAX_RECAP_BYTES);
    assert!(clipped.ends_with("x…"), "{clipped}");
    let unbroken = recap(&"é".repeat(300));
    assert!(unbroken.len() <= MAX_RECAP_BYTES);
    assert!(unbroken.ends_with("é…"), "{unbroken}");
    let whole = "x".repeat(MAX_RECAP_BYTES);
    assert_eq!(recap(&whole), whole);
    let title = hello(true, false)
        .read(&format!(r#"{{"title":"{}"}}"#, "word ".repeat(40)))
        .unwrap()
        .title
        .unwrap();
    assert!(
        title.len() <= MAX_TITLE_BYTES && title.ends_with("word…"),
        "{title}"
    );
}

#[test]
fn the_simple_version_fills_only_texts_that_are_missing() {
    let messages = vec![
        message(4, false, "four"),
        message(3, true, "three"),
        message(2, false, "two"),
        message(1, true, "one"),
    ];
    let mut request = request(true, true, messages);
    let simple = request.simple();
    assert_eq!(simple.title.as_deref(), Some("one"));
    assert_eq!(simple.recap.as_deref(), Some("two three four"));
    request.material.title.text = Some("Kept".into());
    request.material.recap.text = Some("Kept".into());
    assert_eq!(request.simple(), WrittenSummaries::default());
}
