use std::{
    sync::mpsc::{Sender, channel},
    time::Duration,
};

use gent_ports::{ConversationSummaryRunner, PortError, SummaryText};

use super::*;

struct Failing(Sender<String>);

impl ConversationSummaryRunner for Failing {
    fn run_summary(
        &self,
        _: &str,
        _: Option<&str>,
        _: &str,
        prompt: &str,
    ) -> Result<SummaryText, PortError> {
        self.0.send(prompt.into()).unwrap();
        Err(PortError::Provider("no answer".into()))
    }
}

#[test]
fn a_turn_codex_starts_on_its_own_asks_for_no_title_or_recap() {
    let (asked, prompts) = channel();
    let mut pool = Pool::new(4);
    pool.host = pool
        .host
        .with_summaries(crate::conversation_summary_log::in_background(
            "codex",
            pool.ledger.clone(),
            |_| Failing(asked),
        ));
    let conversation = pool.conversation("a");
    let run_id = pool.send(&conversation, "a1");
    pool.finish(&run_id);
    let wait = Duration::from_secs(20);
    assert!(prompts.recv_timeout(wait).unwrap().contains("user: a1"));
    emit(&mut pool, &run_id, provider_turn_started());
    emit(
        &mut pool,
        &run_id,
        vec![CodexRunnerEffect::SessionState { idle: true }],
    );
    assert_eq!(phases(&pool, &run_id).len(), 2);
    drop(pool);
    assert!(prompts.recv_timeout(wait).is_err());
}
