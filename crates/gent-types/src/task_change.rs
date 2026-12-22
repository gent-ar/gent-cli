use serde_json::Value;

use crate::ToolActivity;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskState {
    Pending,
    InProgress,
    Completed,
    Deleted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TaskChange<'a> {
    Snapshot(Vec<(&'a str, TaskState)>),
    Create {
        subject: &'a str,
    },
    Update {
        task_id: &'a str,
        subject: Option<&'a str>,
        state: Option<TaskState>,
    },
}

impl ToolActivity {
    #[must_use]
    pub fn task_change(&self) -> Option<TaskChange<'_>> {
        let input = self.input.as_ref()?;
        match self.tool_name.as_str() {
            "TodoWrite" => snapshot(&input["todos"]),
            "update_plan" => snapshot(&input["plan"]),
            "TaskCreate" => Some(TaskChange::Create {
                subject: text(&input["subject"])?,
            }),
            "TaskUpdate" => {
                let subject = text(&input["subject"]);
                let state = text(&input["status"]).map(state);
                (subject.is_some() || state.is_some()).then_some(TaskChange::Update {
                    task_id: text(&input["taskId"])?,
                    subject,
                    state,
                })
            }
            _ => None,
        }
    }
}

#[must_use]
pub fn created_task_id(output: &str) -> Option<&str> {
    let (id, rest) = output.strip_prefix("Task #")?.split_once(' ')?;
    rest.starts_with("created").then_some(id)
}

fn snapshot(items: &Value) -> Option<TaskChange<'_>> {
    Some(TaskChange::Snapshot(
        items
            .as_array()?
            .iter()
            .filter_map(|item| {
                let state = text(&item["status"]).map_or(TaskState::Pending, state);
                Some((text(&item["content"])?, state))
            })
            .collect(),
    ))
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

fn state(status: &str) -> TaskState {
    match status {
        "in_progress" | "inProgress" => TaskState::InProgress,
        "completed" => TaskState::Completed,
        "deleted" => TaskState::Deleted,
        _ => TaskState::Pending,
    }
}
