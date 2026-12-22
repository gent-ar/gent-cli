use gent_types::{ConversationActivityFact, TaskChange, TaskState, created_task_id};

const MAX_TASKS: usize = 64;
const MAX_SUBJECT_BYTES: usize = 160;

struct Task {
    call: String,
    id: Option<String>,
    subject: String,
    state: TaskState,
}

#[must_use]
pub fn open_task_list<'a>(
    facts: impl IntoIterator<Item = &'a ConversationActivityFact>,
) -> Option<String> {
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
    if tasks.iter().all(|task| task.state == TaskState::Completed) {
        return None;
    }
    if tasks.len() > MAX_TASKS {
        tasks.retain(|task| task.state != TaskState::Completed);
        tasks.truncate(MAX_TASKS);
    }
    Some(tasks.iter().map(line).collect::<Vec<_>>().join("\n"))
}

fn apply(tasks: &mut Vec<Task>, tool_use_id: &str, change: TaskChange<'_>) {
    let task = |subject: &str, state| Task {
        call: tool_use_id.to_owned(),
        id: None,
        subject: subject.to_owned(),
        state,
    };
    match change {
        TaskChange::Snapshot(items) => {
            *tasks = items
                .into_iter()
                .map(|(subject, state)| task(subject, state))
                .collect();
        }
        TaskChange::Create { subject } => {
            if !tasks.iter().any(|task| task.call == tool_use_id) {
                tasks.push(task(subject, TaskState::Pending));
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
    if tasks.iter().any(|task| task.call == tool_use_id) {
        tasks.retain(|task| task.call == tool_use_id || task.id.as_deref() != Some(id));
        for task in tasks.iter_mut().filter(|task| task.call == tool_use_id) {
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
    let subject = gent_types::bounded_text(&task.subject, MAX_SUBJECT_BYTES)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    format!("- [{state}] {subject}")
}
