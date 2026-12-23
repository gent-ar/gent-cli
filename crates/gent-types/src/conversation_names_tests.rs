use super::{MAX_CONVERSATION_NAME_CHARS, conversation_name, distinguish_names, qualified_name};

fn named(title: &str) -> String {
    conversation_name(title).unwrap()
}

#[test]
fn a_smart_title_becomes_a_lowercase_name_without_filler_words() {
    assert_eq!(
        named("Spanish storms and weather videos"),
        "spanish-storms-weather-videos"
    );
    assert_eq!(named("The state of the art in Rust"), "state-art-rust");
}

#[test]
fn a_title_made_only_of_filler_words_keeps_them() {
    assert_eq!(named("To and from"), "to-and-from");
}

#[test]
fn punctuation_separates_words_and_apostrophes_do_not() {
    assert_eq!(
        named("  Fix: gent-cli's `launch_spec` (v2.1)!  "),
        "fix-gent-clis-launch-spec-v2-1"
    );
    assert_eq!(named("Don\u{2019}t panic 🚀 now"), "dont-panic-now");
}

#[test]
fn accents_fold_on_latin_letters_composed_or_not() {
    assert_eq!(
        named("Tormentas en España: ÚLTIMA Øresund straße"),
        "tormentas-en-espana-ultima-oresund-strasse"
    );
    assert_eq!(named("Cafe\u{301} İstanbul Việt"), "cafe-istanbul-viet");
}

#[test]
fn letters_of_other_scripts_are_kept() {
    assert_eq!(named("Погода в Йошкар-Оле"), "погода-в-йошкар-оле");
    assert_eq!(named("東京の天気、動画"), "東京の天気-動画");
    assert_eq!(named("हिन्दी मौसम"), "हिन्दी-मौसम");
}

#[test]
fn a_title_without_letters_or_digits_has_no_name() {
    for title in ["", "   ", "!?…", "🚀", "\u{301}"] {
        assert_eq!(conversation_name(title), None, "{title:?}");
    }
}

#[test]
fn a_long_title_is_cut_at_a_word_boundary() {
    let name = named("Investigate intermittent websocket reconnection failures during deployment");
    assert_eq!(name, "investigate-intermittent-websocket-reconnection");
    assert_eq!(
        named(&"é".repeat(90)),
        "e".repeat(MAX_CONVERSATION_NAME_CHARS)
    );
}

#[test]
fn only_names_that_collide_are_qualified_and_each_stays_the_same_in_any_order() {
    let distinguished = |ids: &[&str], names: &[Option<&str>]| {
        let mut names: Vec<_> = names.iter().map(|name| name.map(str::to_owned)).collect();
        distinguish_names(ids.iter().copied().zip(names.iter_mut()));
        names
    };
    let one = qualified_name("storms", "one");
    let two = qualified_name("storms", "two");
    assert_ne!(one, two);
    assert_eq!(
        distinguished(
            &["one", "two", "three", "four"],
            &[Some("storms"), Some("storms"), Some("rain"), None]
        ),
        [
            Some(one.clone()),
            Some(two.clone()),
            Some("rain".into()),
            None
        ]
    );
    assert_eq!(
        distinguished(&["two", "one"], &[Some("storms"), Some("storms")]),
        [Some(two), Some(one.clone())]
    );
    let imitating = distinguished(
        &["one", "two", "three"],
        &[Some("storms"), Some("storms"), Some(&one)],
    );
    let distinct: std::collections::BTreeSet<_> = imitating.iter().collect();
    assert_eq!(distinct.len(), 3);
}
