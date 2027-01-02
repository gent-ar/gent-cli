use super::asks_question;

#[test]
fn a_message_that_ends_in_a_question_asks_in_any_script_and_decoration() {
    for message in [
        "Done. Shall I deploy it?",
        "All set.\n\n**Do you want the second fix too?**\n",
        "Which one? 🙂",
        "Which one? 👩‍💻 ✅",
        "He asked \"are you sure?\"",
        "Proceed? (yes/no)",
        "Really?!",
        "続けますか？",
        "هل أتابع؟",
        "Να συνεχίσω;",
        "Να συνεχίσω\u{37e}",
        "Շարունակե՞մ",
        "Should I run this?\n\n```sh\nrm -rf build\n```",
        "Should I keep it?\n> the old text.",
        "Continue?\n\n---",
    ] {
        assert!(asks_question(message), "{message}");
    }
}

#[test]
fn a_question_followed_by_a_short_option_list_still_asks() {
    for message in [
        "Which do you prefer?\n\n- Keep it\n- Drop it",
        "Which do you prefer?\n1. Keep it\n   It stays as it is.\n2. Drop it.",
        "Which do you prefer?\n\n**A)** Keep it\n**B)** Drop it",
        "Which do you prefer?\n(a) Keep it\n(b) Drop it",
    ] {
        assert!(asks_question(message), "{message}");
    }
    let long = format!("Which?\n{}", "- option\n".repeat(11));
    assert!(!asks_question(&long));
}

#[test]
fn statements_code_and_quotes_do_not_ask() {
    for message in [
        "",
        "Done.",
        "Why did it fail? The path was wrong.",
        "Shall I? I went ahead.\n\n- Fixed the parser\n- Added a test",
        "I left this check:\n```\nok?\n```",
        "I left this check:\n```\nok?",
        "The user wrote:\n> can you fix it?",
        "Changes:\n- parser\n- tests",
        "Call `run();`",
    ] {
        assert!(!asks_question(message), "{message}");
    }
}
