use serde_json::Value;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodexFileEdits {
    pub turn_id: String,
    pub started_at_unix_ms: Option<u64>,
    pub edits: Vec<CodexFileEdit>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodexFileEdit {
    Created {
        path: String,
        content: String,
    },
    Deleted {
        path: String,
        content: String,
    },
    Patched {
        path: String,
        moved_to: Option<String>,
        diff: String,
    },
    TurnDiffed {
        diff: String,
    },
}

#[must_use]
pub fn tool_edited_files(tool_name: &str, input: &Value) -> Vec<String> {
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    match tool_name {
        "Edit" | "Write" => text(input, "file_path").into_iter().collect(),
        "NotebookEdit" => text(input, "notebook_path").into_iter().collect(),
        "BatchEdit" => input
            .get("edits")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|edit| text(edit, "file_path"))
            .collect(),
        "ApplyPatch" => text(input, "patch")
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.strip_prefix("+++ "))
            .map(|path| path.trim_start_matches("b/").trim().to_owned())
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn codex_file_edits(frame: &Value) -> Option<CodexFileEdits> {
    let parameters = frame.get("params")?;
    let turn_id = parameters.get("turnId")?.as_str()?.to_owned();
    let item = match frame.get("method")?.as_str()? {
        "item/completed" => parameters.get("item")?,
        "turn/diff/updated" => {
            let diff = parameters.get("diff")?.as_str()?.to_owned();
            return Some(CodexFileEdits {
                turn_id,
                started_at_unix_ms: None,
                edits: vec![CodexFileEdit::TurnDiffed { diff }],
            });
        }
        _ => return None,
    };
    let is = |key: &str, value: &str| item.get(key).and_then(Value::as_str) == Some(value);
    if !is("type", "fileChange") || !is("status", "completed") {
        return None;
    }
    let edits = item.get("changes")?.as_array()?.iter().filter_map(edit);
    Some(CodexFileEdits {
        turn_id,
        started_at_unix_ms: item.get("startedAtMs").and_then(Value::as_u64),
        edits: edits.collect(),
    })
}

fn edit(change: &Value) -> Option<CodexFileEdit> {
    let text = |pointer: &str| {
        change
            .pointer(pointer)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let (path, diff) = (text("/path")?, text("/diff")?);
    Some(match text("/kind/type")?.as_str() {
        "add" => CodexFileEdit::Created {
            path,
            content: diff,
        },
        "delete" => CodexFileEdit::Deleted {
            path,
            content: diff,
        },
        "update" => {
            let moved_to = text("/kind/move_path");
            let diff = moved_to
                .as_ref()
                .and_then(|target| diff.strip_suffix(&format!("\n\nMoved to: {target}")))
                .unwrap_or(&diff)
                .to_owned();
            CodexFileEdit::Patched {
                path,
                moved_to,
                diff,
            }
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{CodexFileEdit, codex_file_edits, tool_edited_files};

    #[test]
    fn every_editing_tool_names_the_files_it_will_write() {
        for (tool, input, files) in [
            ("Edit", json!({"file_path": "/w/a"}), vec!["/w/a"]),
            ("Write", json!({"file_path": "/w/b"}), vec!["/w/b"]),
            (
                "NotebookEdit",
                json!({"notebook_path": "/w/n.ipynb"}),
                vec!["/w/n.ipynb"],
            ),
            (
                "BatchEdit",
                json!({"edits": [{"file_path": "a"}, {"file_path": "b"}]}),
                vec!["a", "b"],
            ),
            (
                "ApplyPatch",
                json!({"patch": "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n--- y\n+++ y\n"}),
                vec!["x.rs", "y"],
            ),
            ("Bash", json!({"command": "rm a"}), vec![]),
            ("Read", json!({"file_path": "/w/a"}), vec![]),
        ] {
            assert_eq!(tool_edited_files(tool, &input), files, "{tool}");
        }
    }

    #[test]
    fn a_completed_codex_file_change_carries_its_full_edits_and_a_refused_one_none() {
        let frame = |status: &str| {
            json!({"method": "item/completed", "params": {"turnId": "turn", "item": {
                "type": "fileChange", "id": "call", "status": status, "startedAtMs": 7,
                "changes": [
                    {"path": "b", "kind": {"type": "delete"}, "diff": "b1\n"},
                    {"path": "m", "kind": {"type": "update", "move_path": "n"},
                     "diff": "@@ -1 +1 @@\n-m\n+M\n\n\nMoved to: n"},
                    {"path": "c", "kind": {"type": "add"}, "diff": "c\n"}
                ]
            }}})
        };
        let edits = codex_file_edits(&frame("completed")).unwrap();
        assert_eq!(edits.turn_id, "turn");
        assert_eq!(edits.started_at_unix_ms, Some(7));
        assert_eq!(
            edits.edits,
            [
                CodexFileEdit::Deleted {
                    path: "b".into(),
                    content: "b1\n".into()
                },
                CodexFileEdit::Patched {
                    path: "m".into(),
                    moved_to: Some("n".into()),
                    diff: "@@ -1 +1 @@\n-m\n+M\n".into()
                },
                CodexFileEdit::Created {
                    path: "c".into(),
                    content: "c\n".into()
                },
            ]
        );
        assert_eq!(codex_file_edits(&frame("declined")), None);
    }

    #[test]
    fn a_codex_turn_diff_is_carried_whole() {
        let diff = "diff --git a/a b/a\n";
        let frame = json!({"method": "turn/diff/updated", "params": {
            "threadId": "thread", "turnId": "turn", "diff": diff
        }});
        assert_eq!(
            codex_file_edits(&frame).unwrap().edits,
            [CodexFileEdit::TurnDiffed { diff: diff.into() }]
        );
    }
}
