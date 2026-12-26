use crate::public_protocol::{PublicWireFact, claude_protocol};
use gent_types::{
    NormalizedLifecycleSignal, NormalizedProviderEvent, ToolActivity, ToolPhase, WorkPhase,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default)]
pub(super) struct RunTasks {
    foreground: BTreeMap<String, LaunchedTask>,
    children: BTreeSet<String>,
    commands: BTreeMap<String, ToolActivity>,
}

#[derive(Debug)]
enum LaunchedTask {
    Agent { tool_use_id: String },
    Command(ToolActivity),
}

impl LaunchedTask {
    fn tool_use_id(&self) -> &str {
        match self {
            Self::Agent { tool_use_id } => tool_use_id,
            Self::Command(activity) => &activity.tool_use_id,
        }
    }
}

impl RunTasks {
    pub(super) fn open(&self) -> impl Iterator<Item = &String> {
        self.foreground
            .keys()
            .chain(&self.children)
            .chain(self.commands.keys())
    }

    pub(super) fn background_commands(&self) -> impl Iterator<Item = &String> {
        self.commands.keys()
    }

    pub(super) fn background_requests(
        &self,
        started_tools: &BTreeMap<String, ToolActivity>,
    ) -> Vec<u8> {
        self.foreground
            .values()
            .map(LaunchedTask::tool_use_id)
            .filter(|tool_use_id| {
                started_tools
                    .get(*tool_use_id)
                    .is_some_and(|tool| tool.parent_tool_use_id.is_none())
            })
            .flat_map(super::input::background_frame)
            .collect()
    }

    pub(super) fn observe(
        &mut self,
        started_tools: &BTreeMap<String, ToolActivity>,
        frame: &Value,
    ) -> Option<Vec<PublicWireFact>> {
        if frame.get("type").and_then(Value::as_str) != Some("system") {
            return None;
        }
        let task_id = frame
            .get("task_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())?;
        let tool_use_id = frame
            .get("tool_use_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        match frame.get("subtype").and_then(Value::as_str)? {
            "task_notification" | "task_updated" => match claude_protocol::task_terminal(frame) {
                Some(phase) => Some(self.end(task_id, phase).into_iter().collect()),
                None if claude_protocol::backgrounded(frame) => {
                    let task = self.foreground.remove(task_id)?;
                    Some(vec![self.enter_background(task_id, task)])
                }
                None => None,
            },
            "task_started" => {
                let started = started_tools.get(tool_use_id?);
                let task = if claude_protocol::agent_task(frame) {
                    LaunchedTask::Agent {
                        tool_use_id: tool_use_id?.into(),
                    }
                } else {
                    LaunchedTask::Command(started?.clone())
                };
                if claude_protocol::backgrounded(frame) {
                    return Some(vec![self.enter_background(task_id, task)]);
                }
                self.foreground.insert(task_id.into(), task);
                started.map(|started| vec![tool_activity(started.clone())])
            }
            "task_progress" if self.children.contains(task_id) => {
                Some(vec![PublicWireFact::Lifecycle(
                    NormalizedLifecycleSignal::ChildPhase {
                        child_id: task_id.into(),
                        phase: WorkPhase::Running,
                    },
                )])
            }
            "task_progress" => started_tools
                .get(tool_use_id?)
                .map(|started| vec![tool_activity(started.clone())]),
            _ => None,
        }
    }

    pub(super) fn detached_launch(&self, fact: PublicWireFact) -> PublicWireFact {
        match fact {
            PublicWireFact::Lifecycle(NormalizedLifecycleSignal::ToolActivity { activity })
                if activity.phase == ToolPhase::Completed
                    && self
                        .commands
                        .values()
                        .any(|command| command.tool_use_id == activity.tool_use_id) =>
            {
                tool_phase(activity, ToolPhase::Background)
            }
            fact => fact,
        }
    }

    fn enter_background(&mut self, task_id: &str, task: LaunchedTask) -> PublicWireFact {
        match task {
            LaunchedTask::Agent { tool_use_id } => {
                self.children.insert(task_id.into());
                PublicWireFact::Event(NormalizedProviderEvent::ChildStarted {
                    child_id: task_id.into(),
                    parent_tool_use_id: tool_use_id,
                })
            }
            LaunchedTask::Command(started) => {
                self.commands.insert(task_id.into(), started.clone());
                tool_phase(started, ToolPhase::Background)
            }
        }
    }

    fn end(&mut self, task_id: &str, phase: WorkPhase) -> Option<PublicWireFact> {
        self.foreground.remove(task_id);
        if let Some(started) = self.commands.remove(task_id) {
            return Some(tool_phase(
                started,
                claude_protocol::command_terminal(&phase),
            ));
        }
        self.children.remove(task_id).then(|| {
            PublicWireFact::Event(NormalizedProviderEvent::ChildTerminal {
                child_id: task_id.into(),
                phase,
            })
        })
    }
}

fn tool_phase(activity: ToolActivity, phase: ToolPhase) -> PublicWireFact {
    tool_activity(ToolActivity { phase, ..activity })
}

fn tool_activity(activity: ToolActivity) -> PublicWireFact {
    PublicWireFact::Lifecycle(NormalizedLifecycleSignal::ToolActivity { activity })
}
