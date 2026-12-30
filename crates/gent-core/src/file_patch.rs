use std::fmt::Write;
use std::time::Duration;

use similar::{ChangeTag, TextDiff};

const CONTEXT_LINES: usize = 3;
const DIFF_BUDGET: Duration = Duration::from_secs(1);
const CREATED: &str = "new file mode ";
const DELETED: &str = "deleted file mode ";
const ORIGINAL_UNKNOWN: &str = "original content unknown\n";
const UNTERMINATED: &str = "\\ No newline at end of file\n";

#[must_use]
pub fn file_patch_header(path: &str) -> String {
    format!("diff --git a/{path} b/{path}\n")
}

#[must_use]
pub fn file_patch(path: &str, before: Option<&str>, after: Option<&str>) -> String {
    if before == after {
        return String::new();
    }
    let mut text = file_patch_header(path);
    match (before, after) {
        (None, _) => text.push_str("new file mode 100644\n"),
        (_, None) => text.push_str("deleted file mode 100644\n"),
        _ => {}
    }
    let (old, new) = (
        lines(before.unwrap_or_default()),
        lines(after.unwrap_or_default()),
    );
    if old.is_empty() && new.is_empty() {
        return text;
    }
    let side = |content: Option<&str>, prefix| {
        content.map_or_else(|| "/dev/null".to_owned(), |_| format!("{prefix}/{path}"))
    };
    let _ = writeln!(text, "--- {}\n+++ {}", side(before, 'a'), side(after, 'b'));
    let diff = TextDiff::configure()
        .timeout(DIFF_BUDGET)
        .diff_slices(&old, &new);
    for group in diff.grouped_ops(CONTEXT_LINES) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let range = |start: usize, end: usize| {
            let count = end - start;
            format!("{},{count}", if count == 0 { start } else { start + 1 })
        };
        let _ = writeln!(
            text,
            "@@ -{} +{} @@",
            range(first.old_range().start, last.old_range().end),
            range(first.new_range().start, last.new_range().end)
        );
        for change in group.iter().flat_map(|op| diff.iter_changes(op)) {
            text.push(match change.tag() {
                ChangeTag::Equal => ' ',
                ChangeTag::Delete => '-',
                ChangeTag::Insert => '+',
            });
            text.push_str(change.value());
            if !change.value().ends_with('\n') {
                text.push('\n');
                text.push_str(UNTERMINATED);
            }
        }
    }
    text
}

#[must_use]
pub fn file_patch_without_original(path: &str, after: Option<Option<&str>>) -> String {
    let header = file_patch_header(path);
    let written = after
        .map(|after| file_patch(path, Some(""), after))
        .unwrap_or_default();
    let written = written.strip_prefix(&header).unwrap_or_default();
    format!("{header}{ORIGINAL_UNKNOWN}{written}")
}

#[must_use]
pub fn lacks_original(patch: &str) -> bool {
    patch
        .split_inclusive('\n')
        .any(|line| line == ORIGINAL_UNKNOWN)
}

#[must_use]
pub fn patch_of_file<'a>(patch: &'a str, file: &str) -> Option<&'a str> {
    let header = file_patch_header(file);
    let start = if patch.starts_with(&header) {
        0
    } else {
        patch.find(&format!("\n{header}"))? + 1
    };
    let rest = &patch[start..];
    let end = rest.find("\ndiff --git ").map_or(rest.len(), |end| end + 1);
    Some(&rest[..end])
}

#[must_use]
pub fn undo_file_patch(patch: &str, after: Option<&str>) -> Option<Option<String>> {
    if lacks_original(patch) || after.is_none() != patched_header(patch, DELETED) {
        return None;
    }
    let before = apply(patch, after.unwrap_or_default(), '+')?;
    if patched_header(patch, CREATED) {
        return before.is_empty().then_some(None);
    }
    Some(Some(before))
}

#[must_use]
pub fn redo_file_patch(patch: &str, before: &str) -> Option<String> {
    apply(patch, before, '-')
}

#[must_use]
pub fn file_patch_counts(patch: &str) -> (u64, u64) {
    hunks(patch)
        .into_iter()
        .flatten()
        .flat_map(|hunk| hunk.lines)
        .fold((0, 0), |(added, removed), (tag, _)| match tag {
            '+' => (added + 1, removed),
            '-' => (added, removed + 1),
            _ => (added, removed),
        })
}

struct Hunk<'a> {
    old_start: usize,
    new_start: usize,
    lines: Vec<(char, &'a str)>,
}

fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

fn patched_header(patch: &str, header: &str) -> bool {
    patch
        .lines()
        .take_while(|line| !line.starts_with("@@ "))
        .any(|line| line.starts_with(header))
}

fn apply(patch: &str, content: &str, present: char) -> Option<String> {
    let content = lines(content);
    let mut rest = 0;
    let mut result = String::new();
    for hunk in hunks(patch)? {
        let start = if present == '+' {
            hunk.new_start
        } else {
            hunk.old_start
        };
        result.extend(content.get(rest..start)?.iter().copied());
        rest = start;
        for (tag, line) in hunk.lines {
            if tag == ' ' || tag == present {
                if content.get(rest) != Some(&line) {
                    return None;
                }
                rest += 1;
            }
            if tag != present {
                result.push_str(line);
            }
        }
    }
    result.extend(content.get(rest..)?.iter().copied());
    Some(result)
}

fn hunks(patch: &str) -> Option<Vec<Hunk<'_>>> {
    let mut lines = patch
        .split_inclusive('\n')
        .skip_while(|line| !line.starts_with("@@ "))
        .peekable();
    let mut hunks = Vec::new();
    while let Some(header) = lines.next() {
        let mut ranges = header.strip_prefix("@@ -")?.split(' ');
        let (old_start, mut old_left) = range(ranges.next()?)?;
        let (new_start, mut new_left) = range(ranges.next()?.strip_prefix('+')?)?;
        let mut body = Vec::new();
        while old_left > 0 || new_left > 0 {
            let line = lines.next()?;
            let tag = line.chars().next()?;
            old_left = old_left.checked_sub(usize::from(tag != '+'))?;
            new_left = new_left.checked_sub(usize::from(tag != '-'))?;
            if !matches!(tag, ' ' | '+' | '-') {
                return None;
            }
            let mut text = &line[1..];
            if lines.next_if(|next| next.starts_with('\\')).is_some() {
                text = text.strip_suffix('\n')?;
            }
            body.push((tag, text));
        }
        hunks.push(Hunk {
            old_start,
            new_start,
            lines: body,
        });
    }
    Some(hunks)
}

fn range(text: &str) -> Option<(usize, usize)> {
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    let (start, count) = (start.parse::<usize>().ok()?, count.parse().ok()?);
    let start = if count == 0 {
        start
    } else {
        start.checked_sub(1)?
    };
    Some((start, count))
}

#[cfg(test)]
#[path = "file_patch_tests.rs"]
mod tests;
