use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError,
    mpsc::{Sender, channel},
};

use gent_ports::{ConversationSummaryRunner, PortError};
use gent_runtime::{
    RuntimeError,
    conversation_summary_scheduler::{CompletedTurn, ConversationSummaryScheduler},
};
use gent_store::SqliteLedger;
use gent_types::ConversationMessage;

const MAX_REASON_CHARS: usize = 240;
const LONGEST_PLAIN_WORD: usize = 24;

#[derive(Clone, Debug)]
pub(crate) struct BackgroundQueue<T>(Sender<T>);

impl<T: Send + 'static> BackgroundQueue<T> {
    pub(crate) fn start(work: impl Fn(T) + Send + 'static) -> Self {
        let (sender, waiting) = channel();
        std::thread::spawn(move || waiting.into_iter().for_each(work));
        Self(sender)
    }

    pub(crate) fn add(&self, item: T) {
        let _ = self.0.send(item);
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SummarySubject {
    ledger: SqliteLedger,
    conversation_id: Arc<Mutex<String>>,
}

impl SummarySubject {
    fn conversation_id(&self) -> MutexGuard<'_, String> {
        self.conversation_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn require_listed(&self) -> Result<(), PortError> {
        let removed = self
            .ledger
            .conversation_removed(&self.conversation_id())
            .map_err(|error| PortError::Unavailable(error.to_string()))?;
        (!removed)
            .then_some(())
            .ok_or_else(|| PortError::Unavailable("the conversation was removed".into()))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SummaryQueue(BackgroundQueue<CompletedTurn>);

impl SummaryQueue {
    pub(crate) fn completed(&self, prompt: &ConversationMessage) {
        self.0.add(CompletedTurn {
            conversation_id: prompt.conversation_id.clone(),
            turn_id: prompt.turn_id.clone(),
        });
    }
}

pub(crate) fn in_background<R>(
    provider: &'static str,
    ledger: SqliteLedger,
    runner: impl FnOnce(SummarySubject) -> R,
) -> SummaryQueue
where
    R: ConversationSummaryRunner + Send + 'static,
{
    let subject = SummarySubject {
        ledger: ledger.clone(),
        conversation_id: Arc::default(),
    };
    let runner = runner(subject.clone());
    let scheduler = ConversationSummaryScheduler::new(ledger);
    SummaryQueue(BackgroundQueue::start(move |turn: CompletedTurn| {
        subject.conversation_id().clone_from(&turn.conversation_id);
        log_failure(
            provider,
            &turn.conversation_id,
            scheduler.update(&turn, &runner),
        );
    }))
}

pub(crate) fn log_failure(
    provider: &str,
    conversation_id: &str,
    outcome: Result<(), RuntimeError>,
) {
    if let Err(error) = outcome {
        eprintln!("{}", line(provider, conversation_id, &error));
    }
}

fn line(provider: &str, conversation_id: &str, error: &RuntimeError) -> String {
    format!(
        "{provider} title or recap of conversation {conversation_id} failed: {}",
        reason(&error.to_string())
    )
}

fn reason(error: &str) -> String {
    error
        .split_whitespace()
        .map(|word| {
            let private = word.contains('@')
                || (word.len() > LONGEST_PLAIN_WORD && word.contains(|c: char| c.is_ascii_digit()));
            if private { "[removed]" } else { word }
        })
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_REASON_CHARS)
        .collect()
}

#[cfg(test)]
mod tests {
    use gent_ports::PortError;
    use gent_runtime::RuntimeError;

    use super::line;

    fn failure(reason: &str) -> RuntimeError {
        RuntimeError::Port(PortError::Provider(reason.into()))
    }

    #[test]
    fn a_failure_gives_its_reason_and_no_account() {
        let error =
            failure("Usage limit reached for me@example.com in\norg-0123456789abcdef0123456789");
        let logged = line("codex", "chat", &error);
        assert!(
            logged.starts_with("codex title or recap of conversation chat failed: ")
                && logged.ends_with("Usage limit reached for [removed] in [removed]"),
            "{logged}"
        );
    }

    #[test]
    fn a_long_reason_is_cut() {
        assert!(line("claude", "chat", &failure(&"word ".repeat(500))).len() < 320);
    }
}
