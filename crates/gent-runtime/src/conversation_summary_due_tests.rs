use gent_ports::{CurrentSummary, SummaryMessage, SummaryPoint, SummarySettings};
use gent_types::{AgentChatEffort, AgentChatMode, AgentChatProvider, AgentChatSelection};

use super::*;

fn material(turns_before: u64, new_turns: u64, text_bytes: usize) -> SummaryMaterial {
    let current = |text: &str| CurrentSummary {
        latest_artifact_id: Some(text.into()),
        text: Some(text.into()),
        fixed: false,
    };
    SummaryMaterial {
        selection: AgentChatSelection {
            provider: AgentChatProvider::Claude,
            model: "opus".into(),
            effort: AgentChatEffort::Medium,
            mode: AgentChatMode::Agent,
        },
        account_id: None,
        settings: SummarySettings {
            titles: true,
            recaps: true,
        },
        title: current("title"),
        recap: current("recap"),
        point: SummaryPoint {
            covered_through: 10,
            asked_through: 10,
            turns: turns_before,
        },
        new_user_turns: new_turns,
        messages: (0..text_bytes.div_ceil(1_000))
            .map(|index| SummaryMessage {
                cursor: 11 + index as u64,
                turn_id: format!("turn-{index}"),
                from_user: false,
                text: "x".repeat(1_000.min(text_bytes - index * 1_000)),
            })
            .collect(),
    }
}

fn asks(material: &SummaryMaterial, files: usize) -> (bool, bool) {
    let wanted = wanted(material, |_| Ok(files)).unwrap();
    (wanted.title, wanted.recap)
}

#[test]
fn a_refresh_needs_both_enough_turns_and_enough_material() {
    assert_eq!(asks(&material(1, 5, 50_000), 0), (false, false));
    assert_eq!(asks(&material(1, 6, 3_599), 0), (false, false));
    assert_eq!(asks(&material(1, 6, 3_600), 0), (true, true));
}

#[test]
fn files_read_or_edited_count_as_material() {
    assert_eq!(asks(&material(1, 6, 1_000), 3), (false, false));
    assert_eq!(asks(&material(1, 6, 1_000), 4), (true, true));
}

#[test]
fn the_bar_rises_with_the_chat_and_stops_rising_at_thirty_turns() {
    assert_eq!(asks(&material(60, 19, 50_000), 0), (false, false));
    assert_eq!(asks(&material(60, 20, 11_999), 0), (false, false));
    assert_eq!(asks(&material(60, 20, 12_000), 0), (true, true));
    assert_eq!(asks(&material(900, 30, 18_000), 0), (true, true));
}

#[test]
fn the_first_title_comes_with_any_text_and_the_first_recap_with_some_progress() {
    let first = |turns, bytes, titled: bool| {
        let mut material = material(0, turns, bytes);
        material.recap = CurrentSummary::default();
        if !titled {
            material.title = CurrentSummary::default();
        }
        asks(&material, 0)
    };
    assert_eq!(first(1, 20, false), (true, false));
    assert_eq!(first(1, 3_000, false), (true, true));
    assert_eq!(first(4, 2_999, true), (false, false));
    assert_eq!(first(5, 50, true), (true, true));
    assert_eq!(first(1, 0, false), (false, false));
}

#[test]
fn after_a_failure_even_a_missing_text_waits_for_the_next_ordinary_number_of_turns() {
    let failed = |turns| {
        let mut material = material(1, turns, 5_000);
        material.point.covered_through = 0;
        material.title = CurrentSummary::default();
        material.recap = CurrentSummary::default();
        asks(&material, 0)
    };
    assert_eq!(failed(5), (false, false));
    assert_eq!(failed(6), (true, true));
}

#[test]
fn a_fixed_title_or_a_switch_that_is_off_leaves_only_the_other_text() {
    let mut due = material(1, 6, 10_000);
    due.title.fixed = true;
    assert_eq!(asks(&due, 0), (false, true));
    due.settings.recaps = false;
    assert_eq!(asks(&due, 0), (false, false));
    due.title.fixed = false;
    assert_eq!(asks(&due, 0), (true, false));
    due.settings = SummarySettings {
        titles: false,
        recaps: true,
    };
    assert_eq!(asks(&due, 0), (false, true));
}
