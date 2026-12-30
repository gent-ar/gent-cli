use serde_json::Value;

use super::{ToolActivity, ToolPhase};

#[must_use]
pub fn tool_edited_files(tool_name: &str, input: &Value) -> Vec<String> {
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let listed = |key: &str, path: &str| {
        input
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| text(item, path))
            .collect()
    };
    match tool_name {
        "Edit" | "Write" => text(input, "file_path").into_iter().collect(),
        "NotebookEdit" => text(input, "notebook_path").into_iter().collect(),
        "BatchEdit" => listed("edits", "file_path"),
        "fileChange" => listed("changes", "path"),
        "ApplyPatch" => text(input, "patch")
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.strip_prefix("+++ "))
            .map(|path| path.trim_start_matches("b/").trim().to_owned())
            .collect(),
        _ => Vec::new(),
    }
}

impl ToolActivity {
    #[must_use]
    pub fn edited_files(&self) -> Vec<String> {
        match (&self.phase, &self.input) {
            (ToolPhase::Failed | ToolPhase::Interrupted, _) | (_, None) => Vec::new(),
            (_, Some(input)) => tool_edited_files(&self.tool_name, input),
        }
    }
}
