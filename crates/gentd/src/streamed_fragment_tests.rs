use gent_drivers::{
    claude_runner::ClaudeRunnerEffect, codex_runner::CodexRunnerEffect,
    public_protocol::PublicWireFact,
};
use gent_ports::TranscriptLedger;
use gent_runtime::Coordinator;
use gent_store::SqliteLedger;
use gent_types::{
    AgentChatConversationId, CapabilitySet, HostEpoch, NormalizedLifecycleSignal,
    NormalizedProviderEvent, NormalizedTranscriptKind, ToolActivity, ToolPhase,
};

use crate::approved_claude_host::ApprovedClaudeHost;
use crate::claude_prompt_lifecycle_failure_tests::claude_conversation;
use crate::claude_prompt_lifecycle_tests as claude;
use crate::codex_prompt_lifecycle_failure_tests::started_host;
use crate::public_driver_runtime::PublicDriversRuntime;

fn joined(facts: &[PublicWireFact]) -> Vec<PublicWireFact> {
    let facts = facts.iter().map(|fact| super::NormalizedSessionFact {
        run_id: "run-a".into(),
        conversation_id: "conversation-a".into(),
        turn_id: "turn-a".into(),
        host_epoch: HostEpoch(1),
        lifecycle_event_id: "lifecycle".into(),
        transcript_event_id: "transcript".into(),
        activity_event_id: "activity".into(),
        fact: fact.clone(),
    });
    super::joined(facts.collect())
        .into_iter()
        .map(|joined| joined.fact)
        .collect()
}

fn session() -> PublicWireFact {
    PublicWireFact::SessionStarted {
        provider_session_id: "session-a".into(),
    }
}

fn partial(text: impl Into<String>) -> PublicWireFact {
    PublicWireFact::Event(NormalizedProviderEvent::Output {
        text: text.into(),
        is_partial: true,
    })
}

fn tool() -> PublicWireFact {
    PublicWireFact::Lifecycle(NormalizedLifecycleSignal::ToolActivity {
        activity: ToolActivity {
            tool_use_id: "tool-a".into(),
            tool_name: "Bash".into(),
            phase: ToolPhase::Started,
            input: None,
            output_digest: None,
            parent_tool_use_id: None,
        },
    })
}

fn replies(ledger: &SqliteLedger) -> Vec<String> {
    ledger
        .normalized_transcript_page(&AgentChatConversationId("conversation-a".into()), 0, 100)
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.kind == NormalizedTranscriptKind::AssistantMessage)
        .map(|event| event.text)
        .collect()
}

fn fifty() -> (Vec<PublicWireFact>, String) {
    let texts = (0..50)
        .map(|index| format!("token-{index} "))
        .collect::<Vec<_>>();
    (texts.iter().map(partial).collect(), texts.concat())
}

struct Codex {
    ledger: SqliteLedger,
    runner: crate::codex_prompt_lifecycle_tests::Runner,
    host: crate::codex_prompt_lifecycle_failure_tests::Host,
    _directory: tempfile::TempDir,
}

impl Codex {
    fn started() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let (ledger, runner, host) = started_host(directory.path());
        let mut codex = Self {
            ledger,
            runner,
            host,
            _directory: directory,
        };
        codex.poll(vec![session()]).unwrap();
        codex
    }

    fn poll(&mut self, facts: Vec<PublicWireFact>) -> Result<u64, gent_runtime::RuntimeError> {
        self.runner
            .state
            .lock()
            .unwrap()
            .effects
            .push_back(facts.into_iter().map(CodexRunnerEffect::Fact).collect());
        let before = self.ledger.commit_count();
        self.host.poll("run-a", HostEpoch(1))?;
        Ok(self.ledger.commit_count() - before)
    }
}

#[test]
fn codex_fragments_of_one_poll_are_recorded_as_one_piece_in_order() {
    let mut codex = Codex::started();
    let (facts, texts) = fifty();
    assert_eq!(codex.poll(facts).unwrap(), 1);
    assert_eq!(replies(&codex.ledger), [texts]);
}

#[test]
fn a_fact_between_fragments_is_recorded_between_them() {
    let mut codex = Codex::started();
    let commits = codex
        .poll(vec![
            partial("a"),
            partial("b"),
            tool(),
            partial("c"),
            partial("d"),
        ])
        .unwrap();
    assert_eq!(commits, 1);
    assert_eq!(replies(&codex.ledger), ["ab", "cd"]);
}

#[test]
fn thinking_and_outputs_of_different_tools_are_never_joined() {
    let output = |tool: &str| {
        PublicWireFact::Event(NormalizedProviderEvent::ToolOutputDelta {
            tool_use_id: tool.into(),
            text: "x".into(),
            is_partial: true,
        })
    };
    let thinking = PublicWireFact::Event(NormalizedProviderEvent::Thinking {
        text: "x".into(),
        is_partial: true,
    });
    let facts = [thinking, partial("x"), output("a"), output("b")];
    assert_eq!(joined(&facts), facts);
}

#[test]
fn a_joined_piece_never_outgrows_what_one_transcript_entry_keeps() {
    let half = "x".repeat(gent_types::MAX_TRANSCRIPT_TEXT_BYTES / 2);
    assert_eq!(
        joined(&[partial(half.clone()), partial(half.clone()), partial("y")]),
        [partial(half.repeat(2)), partial("y")]
    );
}

#[test]
fn a_rejected_fragment_keeps_none_of_its_poll() {
    let mut codex = Codex::started();
    codex.poll(vec![partial("kept")]).unwrap();
    let conversation = AgentChatConversationId("conversation-a".into());
    let page = codex
        .ledger
        .normalized_transcript_page(&conversation, 0, 8)
        .unwrap();
    let turn_id = page.events.last().unwrap().turn_id.clone();
    let fact = |turn_id: &str, id: &str, fact| super::NormalizedSessionFact {
        run_id: "run-a".into(),
        conversation_id: conversation.0.clone(),
        turn_id: turn_id.into(),
        host_epoch: HostEpoch(1),
        lifecycle_event_id: format!("lifecycle-{id}"),
        transcript_event_id: format!("transcript-{id}"),
        activity_event_id: format!("activity-{id}"),
        fact,
    };
    let record = |last_turn: &str| {
        super::record_session_facts(
            &codex.ledger,
            "daemon-a",
            vec![
                fact(&turn_id, "a", partial("a")),
                fact(&turn_id, "b", tool()),
                fact(last_turn, "c", partial("c")),
            ],
        )
    };
    assert!(record("another-turn").is_err());
    assert_eq!(replies(&codex.ledger), ["kept"]);
    record(&turn_id).unwrap();
    assert_eq!(replies(&codex.ledger), ["kept", "a", "c"]);
}

#[test]
fn a_claude_poll_commits_its_pieces_once_and_its_turn_end_once_more() {
    let ledger = SqliteLedger::in_memory().unwrap();
    let conversation_id = claude_conversation(&ledger);
    claude::prompt(&ledger, &conversation_id, "first");
    let runner = claude::Runner::default();
    let compatibility = claude::compatibility();
    let runtime = PublicDriversRuntime::new(
        claude::profile(&compatibility),
        Coordinator::new(ledger.clone(), CapabilitySet::default()),
        ledger.clone(),
        compatibility,
        runner.clone(),
        claude::Resolver,
    )
    .unwrap();
    let mut host = ApprovedClaudeHost::new(runtime, "daemon-a".into(), HostEpoch(1), 1, None);
    host.tick().unwrap();
    let mut commits = |facts: Vec<PublicWireFact>| {
        runner
            .0
            .lock()
            .unwrap()
            .effects
            .push_back(facts.into_iter().map(ClaudeRunnerEffect::Fact).collect());
        let before = ledger.commit_count();
        host.tick().unwrap();
        ledger.commit_count() - before
    };
    commits(vec![session()]);
    let idle = commits(Vec::new());
    let (facts, texts) = fifty();
    assert_eq!(commits(facts), idle + 1);
    assert_eq!(replies(&ledger), std::slice::from_ref(&texts));
    let ended = commits(vec![
        partial("last"),
        PublicWireFact::Event(NormalizedProviderEvent::Output {
            text: format!("{texts}last"),
            is_partial: false,
        }),
        PublicWireFact::Lifecycle(NormalizedLifecycleSignal::RootActivity {
            activity: gent_types::RootActivity::Idle,
        }),
        PublicWireFact::Lifecycle(NormalizedLifecycleSignal::RootPhase {
            phase: gent_types::TurnPhase::Ready,
        }),
    ]);
    assert_eq!(ended, idle + 2);
    assert_eq!(replies(&ledger).last(), Some(&format!("{texts}last")));
}
