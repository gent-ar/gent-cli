use super::{UiEffect, UiState, notices::notice};

pub(super) fn attachment_command(
    state: &mut UiState,
    command: &str,
    argument: &str,
) -> Option<UiEffect> {
    if command == "/detach" {
        if !argument.is_empty() {
            return None;
        }
        let count = state.attachments.len();
        state.attachments.clear();
        state.input.clear();
        state.notice = Some(format!("Removed {count} pending attachment(s)."));
        return Some(UiEffect::Continue);
    }
    if argument.is_empty() {
        return Some(notice(state, "/attach requires a file path."));
    }
    Some(match attachment_path(argument) {
        Some(path) => attach_input(state, vec![path]),
        None => notice(state, "Attach requires a local file path."),
    })
}
pub(super) fn paste(state: &mut UiState, value: String) -> UiEffect {
    if let Some(path) = existing_file_path(&value) {
        attach(state, path);
    } else {
        state.input.push_str(&value);
    }
    UiEffect::Continue
}
pub(super) fn attach_input(state: &mut UiState, paths: Vec<std::path::PathBuf>) -> UiEffect {
    let attached = paths
        .into_iter()
        .filter(|path| attach(state, path.clone()))
        .count();
    if attached > 0 {
        state.input.clear();
    }
    UiEffect::Continue
}
pub(super) fn existing_file_paths(value: &str) -> Option<Vec<std::path::PathBuf>> {
    existing_file_path(value)
        .map(|path| vec![path])
        .or_else(|| {
            path_words(value)
                .into_iter()
                .map(existing_file_path)
                .collect()
        })
        .filter(|paths| !paths.is_empty())
}

fn path_words(value: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (index, character) in value.char_indices() {
        if character == '"' && !escaped {
            quoted = !quoted;
        }
        if character.is_whitespace() && !quoted && !escaped {
            words.push(&value[start..index]);
            start = index + character.len_utf8();
        }
        escaped = character == '\\' && !escaped && !cfg!(windows);
    }
    words.push(&value[start..]);
    words.retain(|word| !word.is_empty());
    words
}
fn existing_file_path(value: &str) -> Option<std::path::PathBuf> {
    let path = attachment_path(value)?;
    path.is_file().then_some(path)
}

fn attachment_path(value: &str) -> Option<std::path::PathBuf> {
    let value = value.trim();
    let quoted = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'));
    let value = match quoted {
        Some(value) if !cfg!(windows) => unescaped(value),
        Some(value) => value.to_owned(),
        None => value.replace("\\ ", " "),
    };
    if let Some(value) = value.strip_prefix("file://") {
        return file_url_path(value).map(std::path::PathBuf::from);
    }
    (!value.is_empty()).then(|| std::path::PathBuf::from(value))
}

fn unescaped(value: &str) -> String {
    let mut plain = String::with_capacity(value.len());
    let mut characters = value.chars().peekable();
    while let Some(character) = characters.next() {
        let escaped = characters.next_if(|next| character == '\\' && "\\\"$`".contains(*next));
        plain.push(escaped.unwrap_or(character));
    }
    plain
}

fn file_url_path(value: &str) -> Option<String> {
    let path = if value.starts_with('/') {
        value.to_owned()
    } else {
        format!("/{}", value.strip_prefix("localhost/")?)
    };
    let mut bytes = Vec::with_capacity(path.len());
    let source = path.as_bytes();
    let mut index = 0;
    while index < source.len() {
        if source[index] == b'%' {
            let high = *source.get(index + 1)?;
            let low = *source.get(index + 2)?;
            bytes.push((hex(high)? << 4) | hex(low)?);
            index += 3;
        } else {
            bytes.push(source[index]);
            index += 1;
        }
    }
    String::from_utf8(bytes).ok().map(native_path)
}

fn native_path(path: String) -> String {
    let bytes = path.as_bytes();
    if cfg!(windows)
        && bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        path[1..].to_owned()
    } else {
        path
    }
}

const fn hex(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}
fn attach(state: &mut UiState, path: std::path::PathBuf) -> bool {
    if !path.is_file() {
        state.notice = Some("Attach requires a readable file path.".into());
        return false;
    }
    if state.attachments.iter().any(|value| value == &path) {
        state.notice = Some("That file is already attached.".into());
        return false;
    }
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file")
        .to_owned();
    state.attachments.push(path);
    state.notice = Some(format!("Attached {name}. Enter sends it with the prompt."));
    true
}
