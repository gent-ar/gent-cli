use std::sync::{Arc, Mutex};

use gent_drivers::claude_runner::ClaudeRunnerEffect;
use gent_drivers::public_protocol::PublicWireFact;
use gent_types::{
    AgentChatProvider, NormalizedLifecycleSignal, SubagentModel, ToolActivity, ToolPhase, TurnPhase,
};

use super::claude_warm_pool_tests::Pool as ClaudePool;
use super::codex_warm_pool_tests::Pool as CodexPool;
use crate::runtime_facade::model_catalog::subagents::SubagentModels;

fn chosen(models: &SubagentModels, provider: AgentChatProvider) -> impl Fn(&str) + use<> {
    let current = Arc::new(Mutex::new(None));
    let read = Arc::clone(&current);
    models.follow(move |asked| {
        (asked == provider)
            .then(|| read.lock().unwrap().clone())
            .flatten()
    });
    move |model| {
        *current.lock().unwrap() = Some(SubagentModel {
            model: model.into(),
            effort: None,
        });
    }
}

fn settled(run_id: &str, background: Option<ToolPhase>) -> Vec<ClaudeRunnerEffect> {
    let command = |phase| {
        PublicWireFact::Lifecycle(NormalizedLifecycleSignal::ToolActivity {
            activity: ToolActivity {
                tool_use_id: "command".into(),
                tool_name: "Bash".into(),
                phase,
                input: None,
                output_digest: None,
                parent_tool_use_id: None,
            },
        })
    };
    let mut facts = vec![PublicWireFact::SessionStarted {
        provider_session_id: format!("session-{run_id}"),
    }];
    if let Some(phase) = background {
        facts.extend([command(ToolPhase::Started), command(phase)]);
    }
    facts.push(PublicWireFact::Lifecycle(
        NormalizedLifecycleSignal::RootPhase {
            phase: TurnPhase::Ready,
        },
    ));
    facts.into_iter().map(ClaudeRunnerEffect::Fact).collect()
}

fn claude_turn(
    pool: &mut ClaudePool,
    conversation: &gent_types::AgentChatConversationId,
    background: Option<ToolPhase>,
) {
    let run_id = pool.send(conversation, "work");
    pool.runner
        .0
        .lock()
        .unwrap()
        .effects
        .entry(run_id.clone())
        .or_default()
        .push_back(settled(&run_id, background));
    pool.host.tick().unwrap();
}

#[test]
fn a_changed_default_reaches_an_idle_claude_chat_with_its_next_message() {
    let mut pool = ClaudePool::new(4);
    let choose = chosen(&pool.subagents, AgentChatProvider::Claude);
    let conversation = pool.conversation("a");
    claude_turn(&mut pool, &conversation, None);
    choose("haiku");
    claude_turn(&mut pool, &conversation, None);
    claude_turn(&mut pool, &conversation, None);

    let state = pool.runner.0.lock().unwrap();
    assert_eq!(state.releases, ["run-a"]);
    assert_eq!(state.starts, ["run-a", "run-a"]);
    let launched = [0, state.prepared.len() - 1].map(|index| {
        state.prepared[index]
            .turn_options
            .subagent_model()
            .map(|choice| choice.model.clone())
    });
    assert_eq!(launched, [None, Some("haiku".into())]);
}

#[test]
fn a_changed_default_never_ends_the_background_work_of_a_chat() {
    let mut pool = ClaudePool::new(4);
    let choose = chosen(&pool.subagents, AgentChatProvider::Claude);
    let conversation = pool.conversation("a");
    claude_turn(&mut pool, &conversation, Some(ToolPhase::Background));
    choose("haiku");
    claude_turn(&mut pool, &conversation, None);

    let state = pool.runner.0.lock().unwrap();
    assert!(state.releases.is_empty());
    assert_eq!(state.starts, ["run-a"]);
}

#[test]
fn a_changed_default_reaches_an_idle_codex_chat_with_its_next_message() {
    let mut pool = CodexPool::new(4);
    let choose = chosen(&pool.subagents, AgentChatProvider::Codex);
    let conversation = pool.conversation("a");
    for change in [None, Some("gpt-6-luna"), None] {
        if let Some(model) = change {
            choose(model);
        }
        let run_id = pool.send(&conversation, "work");
        pool.finish(&run_id);
    }

    let (starts, releases, submitted) = pool.counts();
    assert_eq!(starts, 1);
    assert_eq!(releases, ["run-a"]);
    assert_eq!(pool.runner.state.lock().unwrap().resumes, 1);
    assert_eq!(submitted, ["work"]);
}
