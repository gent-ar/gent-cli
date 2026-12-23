use std::collections::{BTreeMap, BTreeSet};

use gent_ports::{
    AgentChatPromptDispatchLedger, AgentChatPromptLedger, AgentChatQueuedPromptLedger,
    AgentChatReadLedger, AgentChatSelectionLedger,
};
use gent_types::{
    AgentChatPromptCreate, AgentChatPromptDisposition, AgentChatPromptSaved, AgentChatProvider,
    AgentChatRequestId, AgentChatRunId, AgentChatSelectionSwitch, Command, ContextPolicy,
    ReceiptId, TurnPhase,
};

#[path = "queue_model_provider_tests.rs"]
mod model;
#[path = "queue_world_tests.rs"]
mod world;
use world::{World, selection};

const FINISHED: [&str; 4] = [
    "promptReleased",
    "promptSteered",
    "promptCanceled",
    "promptWithdrawn",
];

struct Random(u64);

impl Random {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

impl World {
    fn id(&mut self, kind: &str) -> String {
        self.actions += 1;
        format!("{kind}-{:04}", self.actions)
    }

    fn write(&mut self, disposition: AgentChatPromptDisposition) {
        let text = self.id("prompt");
        let saved = self
            .ledger
            .save_agent_chat_prompt(&AgentChatPromptCreate {
                request_id: AgentChatRequestId(text.clone()),
                receipt_id: ReceiptId(format!("receipt-{text}")),
                host_epoch: self.epoch,
                conversation_id: self.conversation.clone(),
                disposition,
                text,
                attachment_ids: vec![],
                tool_source_ids: vec![],
            })
            .unwrap();
        self.release_and_wake(&saved);
        if disposition == AgentChatPromptDisposition::Queue {
            self.queued.push(saved);
        }
    }

    fn send_now(&mut self, random: &mut Random) {
        if self.queued.is_empty() {
            return;
        }
        let index = random.below(self.queued.len() as u64);
        let saved = self.queued[usize::try_from(index).unwrap()].clone();
        let receipt = ReceiptId(self.id("send-now"));
        let Ok((_, run, turn)) = self.ledger.steer_queued_agent_chat_prompt(
            &receipt,
            self.epoch,
            &self.conversation,
            &saved.message.message_id,
        ) else {
            return;
        };
        self.jumped.insert(saved.message.text.clone());
        if let Some(turn) = turn {
            let provider = self.provider_of(&run);
            let _ = self.router.interrupt_turn(provider, &run.0, &turn);
        }
        self.wake(&saved);
    }

    fn stop(&mut self) {
        let receipt = self.id("stop");
        self.ledger
            .stop_agent_chat_conversation(
                &Command {
                    receipt_id: ReceiptId(receipt.clone()),
                    idempotency_key: receipt,
                    host_epoch: self.epoch,
                    kind: "agentChatInterrupt".into(),
                    payload: serde_json::json!({"conversationId": self.conversation.0}),
                },
                &self.conversation,
            )
            .unwrap();
        self.pause_goal();
        let run = AgentChatRunId(
            self.ledger
                .read_agent_chat_detail(&self.conversation.0)
                .unwrap()
                .current_run_id,
        );
        let running = self.runner.provider().running().map(AgentChatRunId);
        for run in running.into_iter().chain([run]) {
            let provider = self.provider_of(&run);
            let _ = self.router.interrupt_run(provider, &run.0);
        }
        let finished = self.finished();
        let covered = self
            .queued
            .iter()
            .filter(|saved| {
                finished
                    .get(&saved.message.message_id)
                    .is_none_or(|ends| ends.contains(&"promptWithdrawn".to_owned()))
            })
            .map(|saved| saved.message.message_id.clone())
            .collect::<Vec<_>>();
        self.stopped.extend(covered);
    }

    fn finished(&self) -> BTreeMap<String, Vec<String>> {
        let mut ends: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for fact in self.facts() {
            if let (Some(kind), Some(message)) = (fact["type"].as_str(), fact["messageId"].as_str())
                && FINISHED.contains(&kind)
            {
                ends.entry(message.into()).or_default().push(kind.into());
            }
        }
        ends
    }

    fn switch(&mut self, provider: AgentChatProvider, model: &str, account: bool) {
        let run = self.id("run");
        let parent = self
            .ledger
            .read_agent_chat_detail(&self.conversation.0)
            .unwrap()
            .current_run_id;
        let account_id = account.then(|| self.account(provider));
        let switched = self
            .ledger
            .switch_agent_chat_selection(&AgentChatSelectionSwitch {
                receipt_id: ReceiptId(format!("switch-{run}")),
                idempotency_key: format!("switch-{run}"),
                host_epoch: self.epoch,
                conversation_id: self.conversation.clone(),
                parent_run_id: AgentChatRunId(parent),
                run_id: AgentChatRunId(run),
                selection: selection(provider, model),
                context_policy: ContextPolicy::Preserve,
                account_id,
            })
            .unwrap();
        for saved in self
            .ledger
            .read_awaiting_agent_chat_prompts(Some(&switched.run_id.0), "", 128)
            .unwrap()
        {
            self.release_and_wake(&saved);
        }
    }

    fn act(&mut self, random: &mut Random) {
        let running = self.runner.provider().running();
        let choice = random.below(20);
        match (choice, running) {
            (0..=5, _) => self.write(AgentChatPromptDisposition::Queue),
            (6, _) => self.write(AgentChatPromptDisposition::Send),
            (7 | 8, Some(run)) => {
                self.runner.provider().take(&run);
            }
            (9, Some(run)) => {
                while self.runner.provider().take(&run) {}
                self.runner.provider().end(&run, TurnPhase::Ready);
            }
            (10, Some(run)) => self.runner.provider().end(&run, TurnPhase::Ready),
            (11, Some(run)) => self.runner.provider().end(&run, TurnPhase::Failed),
            (12, Some(run)) => {
                if self.provider_of(&AgentChatRunId(run.clone())) == AgentChatProvider::Claude {
                    self.runner.provider().run_written_as_next_turn(&run);
                }
            }
            (13, Some(run)) => self.runner.provider().exit(&run),
            (13, None) => self.runner.provider().next_launch_fails = true,
            (14, _) => self.stop(),
            (15, _) => self.send_now(random),
            (16, _) if random.below(2) == 0 => self.start_goal(),
            (16, _) => self.pause_goal(),
            (17, _) => {
                let provider = [AgentChatProvider::Claude, AgentChatProvider::Codex]
                    [usize::try_from(random.below(2)).unwrap()];
                let model = ["model-a", "model-b"][usize::try_from(random.below(2)).unwrap()];
                self.switch(provider, model, random.below(3) == 0);
            }
            (18 | 19, _) => self.restart(),
            _ => {}
        }
    }

    fn check(&self, seed: u64) {
        for provider in [AgentChatProvider::Claude, AgentChatProvider::Codex] {
            assert!(
                !self
                    .ledger
                    .has_pending_agent_chat_prompt_dispatch(provider)
                    .unwrap(),
                "seed {seed}: a prompt waits in an idle conversation"
            );
        }
        let ends = self.finished();
        for message_id in &self.stopped {
            assert_eq!(
                ends.get(message_id).map(Vec::as_slice),
                Some(["promptWithdrawn".to_owned()].as_slice()),
                "seed {seed}: a prompt waiting at Stop was not withdrawn once"
            );
        }
        for AgentChatPromptSaved { message, .. } in &self.queued {
            assert!(
                ends.contains_key(&message.message_id),
                "seed {seed}: {} stays queued",
                message.text
            );
        }
        let ordered = |consumed: &[String]| {
            let consumed = consumed
                .iter()
                .filter(|text| text.starts_with("prompt-"))
                .collect::<Vec<_>>();
            let unique = consumed.iter().copied().collect::<BTreeSet<_>>();
            assert_eq!(
                unique.len(),
                consumed.len(),
                "seed {seed}: delivered twice: {consumed:?}"
            );
            let in_line = consumed
                .iter()
                .filter(|text| !self.jumped.contains(**text))
                .collect::<Vec<_>>();
            assert!(
                in_line.is_sorted(),
                "seed {seed}: delivered out of order: {consumed:?}"
            );
        };
        let mut consumed = self.earlier_epochs.concat();
        consumed.extend(self.runner.provider().consumed.iter().cloned());
        ordered(&consumed);
    }
}

#[test]
fn no_sequence_of_events_leaves_a_prompt_queued_in_an_idle_conversation() {
    for seed in 1..=30_u64 {
        let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut world = World::new();
        for _ in 0..30 {
            world.act(&mut random);
            for _ in 0..random.below(4) {
                world.drive();
            }
            if random.below(10) == 0 {
                world.settle(seed);
                world.check(seed);
            }
        }
        world.settle(seed);
        world.check(seed);
    }
}

#[test]
fn stop_at_any_moment_around_a_turn_result_answers_nothing_that_was_waiting() {
    for provider in [AgentChatProvider::Claude, AgentChatProvider::Codex] {
        for moment in 0..6 {
            let mut world = World::new();
            world.switch(provider, "model-a", false);
            world.write(AgentChatPromptDisposition::Send);
            world.drive();
            world.drive();
            for _ in 0..3 {
                world.write(AgentChatPromptDisposition::Queue);
            }
            world.drive();
            let run = world.runner.provider().running().unwrap();
            let claude = provider == AgentChatProvider::Claude;
            match moment {
                1 => world.runner.provider().end(&run, TurnPhase::Ready),
                2 if claude => world.runner.provider().run_written_as_next_turn(&run),
                3 if claude => {
                    world.runner.provider().run_written_as_next_turn(&run);
                    world.runner.provider().take(&run);
                }
                4 => {
                    world.runner.provider().take(&run);
                }
                5 => world.runner.provider().exit(&run),
                _ => {}
            }
            world.stop();
            let waiting = world.stopped.clone();
            assert_eq!(waiting.len(), 3, "{provider:?} {moment}");
            world.write(AgentChatPromptDisposition::Send);
            let taken = world.runner.provider().consumed.len();
            world.settle(moment);
            world.check(moment);
            let after = world.runner.provider().consumed[taken..].to_vec();
            assert_eq!(after.len(), 1, "{provider:?} {moment}: {after:?}");
        }
    }
}

#[test]
fn a_restart_runs_only_what_the_provider_was_never_handed() {
    for provider in [AgentChatProvider::Claude, AgentChatProvider::Codex] {
        for taken in 0..=3 {
            let mut world = World::new();
            world.switch(provider, "model-a", false);
            world.write(AgentChatPromptDisposition::Send);
            world.drive();
            world.drive();
            for _ in 0..3 {
                world.write(AgentChatPromptDisposition::Queue);
            }
            world.drive();
            let run = world.runner.provider().running().unwrap();
            for _ in 0..taken {
                assert!(world.runner.provider().take(&run));
            }
            world.drive();
            world.write(AgentChatPromptDisposition::Queue);
            world.write(AgentChatPromptDisposition::Queue);
            world.restart();
            world.settle(taken);
            world.check(taken);
            let never_handed = world.queued[3..]
                .iter()
                .map(|saved| saved.message.text.clone())
                .collect::<Vec<_>>();
            assert_eq!(
                world.runner.provider().consumed,
                never_handed,
                "{provider:?}"
            );
        }
    }
}
