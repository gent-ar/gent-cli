use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError,
    mpsc::{Sender, channel},
};

use gent_ports::{ConversationSummaryRunner, PortError};
use gent_runtime::{
    RuntimeError,
    conversation_summary_scheduler::{ConversationSummaryScheduler, SummaryFailure},
};
use gent_store::SqliteLedger;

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

pub(crate) fn in_background<R>(
    provider: &'static str,
    ledger: SqliteLedger,
    runner: impl FnOnce(SummarySubject) -> R,
) -> BackgroundQueue<String>
where
    R: ConversationSummaryRunner + Clone + Send + 'static,
{
    let subject = SummarySubject {
        ledger: ledger.clone(),
        conversation_id: Arc::default(),
    };
    let scheduler = ConversationSummaryScheduler::new(ledger, runner(subject.clone()));
    BackgroundQueue::start(move |conversation_id: String| {
        subject.conversation_id().clone_from(&conversation_id);
        log_failures(
            provider,
            &conversation_id,
            scheduler.schedule(&conversation_id),
        );
    })
}

pub(crate) fn log_failures(
    provider: &str,
    conversation_id: &str,
    outcome: Result<Vec<SummaryFailure>, RuntimeError>,
) {
    for line in lines(provider, conversation_id, outcome) {
        eprintln!("{line}");
    }
}

fn lines(
    provider: &str,
    conversation_id: &str,
    outcome: Result<Vec<SummaryFailure>, RuntimeError>,
) -> Vec<String> {
    let line = |what: &str, error: &RuntimeError| {
        format!(
            "{provider} {what} of conversation {conversation_id} failed: {}",
            reason(&error.to_string())
        )
    };
    match outcome {
        Ok(failures) => failures
            .iter()
            .map(|failure| line(failure.kind.name(), &failure.error))
            .collect(),
        Err(error) => vec![line("title or recap", &error)],
    }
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
    use gent_runtime::{
        RuntimeError, conversation_summary::ConversationSummaryKind,
        conversation_summary_scheduler::SummaryFailure,
    };

    use super::lines;

    #[test]
    fn a_failure_names_its_kind_and_reason_and_no_account() {
        let failure = SummaryFailure {
            kind: ConversationSummaryKind::Recap,
            error: RuntimeError::Port(PortError::Provider(
                "Usage limit reached for me@example.com in\norg-0123456789abcdef0123456789".into(),
            )),
        };
        let logged = lines("codex", "chat", Ok(vec![failure]));
        assert_eq!(logged.len(), 1);
        assert!(
            logged[0].starts_with("codex recap of conversation chat failed: ")
                && logged[0].ends_with("Usage limit reached for [removed] in [removed]"),
            "{logged:?}"
        );
    }

    #[test]
    fn a_long_reason_is_cut() {
        let failure = RuntimeError::Port(PortError::Provider("word ".repeat(500)));
        assert!(lines("claude", "chat", Err(failure))[0].len() < 320);
    }
}
