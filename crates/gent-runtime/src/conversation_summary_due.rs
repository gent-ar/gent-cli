use gent_ports::{LedgerError, SummaryMaterial};

use crate::conversation_summary::{WantedSummaries, turn_ids};

const MIN_TURNS: u64 = 6;
const MAX_TURNS: u64 = 30;
const CHAT_SHARE: u64 = 3;
const POINTS_PER_TURN: usize = 600;
const POINTS_PER_FILE: usize = 700;
const MAX_MESSAGE_POINTS: usize = 4_000;
const FIRST_RECAP_POINTS: usize = 3_000;
const FIRST_RECAP_TURNS: u64 = 5;

pub(crate) fn wanted(
    material: &SummaryMaterial,
    files: impl Fn(&[String]) -> Result<usize, LedgerError>,
) -> Result<WantedSummaries, LedgerError> {
    let point = material.point;
    let recent = material
        .messages
        .iter()
        .filter(|message| message.cursor > point.asked_through)
        .collect::<Vec<_>>();
    let text = recent
        .iter()
        .map(|message| message.text.trim().len().min(MAX_MESSAGE_POINTS))
        .sum::<usize>();
    if text == 0 || material.new_user_turns == 0 {
        return Ok(WantedSummaries::default());
    }
    let gained = |points: usize| {
        let enough = text >= points
            || text + POINTS_PER_FILE * files(&turn_ids(recent.iter().copied()))? >= points;
        Ok::<_, LedgerError>(enough)
    };
    let turns = material.new_user_turns;
    let step = (point.turns / CHAT_SHARE).clamp(MIN_TURNS, MAX_TURNS);
    let answered = point.asked_through == point.covered_through;
    let waited = turns >= step;
    let refresh = waited
        && gained(POINTS_PER_TURN * usize::try_from(step).unwrap_or(usize::MAX / POINTS_PER_TURN))?;
    let titled = material.settings.titles && !material.title.fixed;
    let first_recap = material.settings.recaps
        && material.recap.text.is_none()
        && (waited || answered && (turns >= FIRST_RECAP_TURNS || gained(FIRST_RECAP_POINTS)?));
    let first_title = titled && material.title.text.is_none() && (waited || answered);
    let recap = first_recap || material.settings.recaps && refresh;
    Ok(WantedSummaries {
        title: first_title || titled && (recap || refresh),
        recap,
    })
}

#[cfg(test)]
#[path = "conversation_summary_due_tests.rs"]
mod tests;
