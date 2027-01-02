use gent_types::{
    AgentChatOpenTask, AgentChatOpenTaskState, AgentChatOpenTasks, CarriedTask,
    ConversationActivityFact, TaskChange, TaskState, created_task_id,
};

const MAX_TASKS: usize = 64;
const MAX_SUBJECT_BYTES: usize = 160;

#[derive(Debug)]
struct Task {
    call: Option<String>,
    id: Option<String>,
    subject: String,
    state: TaskState,
}

#[must_use]
pub fn open_task_list<'a>(
    facts: impl IntoIterator<Item = &'a ConversationActivityFact>,
) -> Option<String> {
    let mut tasks = current(facts)?;
    if tasks.iter().all(|task| task.state == TaskState::Completed) {
        return None;
    }
    if tasks.len() > MAX_TASKS {
        tasks.retain(|task| task.state != TaskState::Completed);
        tasks.truncate(MAX_TASKS);
    }
    Some(tasks.iter().map(line).collect::<Vec<_>>().join("\n"))
}

#[derive(Debug, Default)]
pub struct TaskList(Vec<Task>);

impl TaskList {
    #[must_use]
    pub fn current<'a>(facts: impl IntoIterator<Item = &'a ConversationActivityFact>) -> Self {
        Self(current(facts).unwrap_or_default())
    }

    #[must_use]
    pub fn inherited(tasks: Vec<CarriedTask>) -> Self {
        let pending = |task: CarriedTask| Task {
            call: None,
            id: None,
            subject: task.subject,
            state: TaskState::Pending,
        };
        Self(tasks.into_iter().map(pending).collect())
    }

    #[must_use]
    pub fn open(&self) -> Vec<CarriedTask> {
        self.0
            .iter()
            .filter(|task| is_open(task))
            .map(|task| CarriedTask {
                subject: task.subject.clone(),
                tool_use_id: task.call.clone(),
            })
            .collect()
    }

    #[must_use]
    pub fn without(mut self, carried: &[CarriedTask]) -> Self {
        for task in carried {
            if let Some(index) = self.0.iter().position(|open| matches(open, task)) {
                self.0.remove(index);
            }
        }
        self
    }

    #[must_use]
    pub fn still_carried(&mut self, carried: Vec<CarriedTask>) -> Vec<CarriedTask> {
        carried
            .into_iter()
            .filter(|task| {
                let found = self.0.iter().position(|open| matches(open, task));
                if let Some(index) = found {
                    self.0.remove(index);
                }
                found.is_some() || task.tool_use_id.is_some()
            })
            .collect()
    }

    #[must_use]
    pub fn summary(&self) -> Option<AgentChatOpenTasks> {
        let count = |tasks: usize| u32::try_from(tasks).unwrap_or(u32::MAX);
        let done = |task: &&Task| task.state == TaskState::Completed;
        (!self.0.is_empty()).then(|| AgentChatOpenTasks {
            done: count(self.0.iter().filter(done).count()),
            total: count(self.0.len()),
            items: self
                .0
                .iter()
                .filter_map(|task| {
                    let state = match task.state {
                        TaskState::Pending => AgentChatOpenTaskState::Pending,
                        TaskState::InProgress => AgentChatOpenTaskState::InProgress,
                        TaskState::Completed | TaskState::Deleted => return None,
                    };
                    Some(AgentChatOpenTask {
                        subject: subject(task),
                        state,
                    })
                })
                .take(MAX_TASKS)
                .collect(),
        })
    }
}

#[must_use]
pub fn carry_over_prompt(title: Option<&str>, tasks: &[CarriedTask]) -> String {
    let source = title.map_or_else(
        || "an earlier conversation".to_owned(),
        |title| format!("\"{title}\""),
    );
    let tasks = tasks
        .iter()
        .map(|task| format!("- {}", single_line(&task.subject)))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Continue the open tasks carried over from {source}:\n{tasks}\n\nKeep them in your task list."
    )
}

fn is_open(task: &Task) -> bool {
    matches!(task.state, TaskState::Pending | TaskState::InProgress)
}

fn matches(open: &Task, carried: &CarriedTask) -> bool {
    is_open(open) && open.call == carried.tool_use_id && open.subject == carried.subject
}

fn current<'a>(facts: impl IntoIterator<Item = &'a ConversationActivityFact>) -> Option<Vec<Task>> {
    let mut tasks = Vec::new();
    for fact in facts {
        match fact {
            ConversationActivityFact::ToolActivity { activity, .. } => {
                if let Some(change) = activity.task_change() {
                    apply(&mut tasks, &activity.tool_use_id, change);
                }
            }
            ConversationActivityFact::ToolOutput {
                tool_use_id, text, ..
            } => identify(&mut tasks, tool_use_id, text),
            _ => {}
        }
    }
    tasks.retain(|task| task.state != TaskState::Deleted);
    (!tasks.is_empty()).then_some(tasks)
}

fn apply(tasks: &mut Vec<Task>, tool_use_id: &str, change: TaskChange<'_>) {
    let task = |call: Option<&str>, subject: &str, state| Task {
        call: call.map(str::to_owned),
        id: None,
        subject: subject.to_owned(),
        state,
    };
    match change {
        TaskChange::Snapshot(items) => {
            *tasks = items
                .into_iter()
                .map(|(subject, state)| task(None, subject, state))
                .collect();
        }
        TaskChange::Create { subject } => {
            let call = Some(tool_use_id);
            if !tasks.iter().any(|task| task.call.as_deref() == call) {
                tasks.push(task(call, subject, TaskState::Pending));
            }
        }
        TaskChange::Update {
            task_id,
            subject,
            state,
        } => {
            for updated in tasks
                .iter_mut()
                .filter(|task| task.id.as_deref() == Some(task_id))
            {
                if let Some(subject) = subject {
                    subject.clone_into(&mut updated.subject);
                }
                updated.state = state.unwrap_or(updated.state);
            }
        }
    }
}

fn identify(tasks: &mut Vec<Task>, tool_use_id: &str, output: &str) {
    let Some(id) = created_task_id(output) else {
        return;
    };
    let made = |task: &Task| task.call.as_deref() == Some(tool_use_id);
    if tasks.iter().any(made) {
        tasks.retain(|task| made(task) || task.id.as_deref() != Some(id));
        for task in tasks.iter_mut().filter(|task| made(task)) {
            task.id = Some(id.to_owned());
        }
    }
}

fn line(task: &Task) -> String {
    let state = match task.state {
        TaskState::InProgress => "in progress",
        TaskState::Completed => "completed",
        TaskState::Pending | TaskState::Deleted => "pending",
    };
    format!("- [{state}] {}", subject(task))
}

fn subject(task: &Task) -> String {
    single_line(gent_types::bounded_text(&task.subject, MAX_SUBJECT_BYTES).as_ref())
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
