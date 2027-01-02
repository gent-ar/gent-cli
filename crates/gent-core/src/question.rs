const MAX_OPTIONS: usize = 10;
const QUESTION_MARKS: [char; 12] = [
    '?', '\u{37e}', '\u{61f}', '\u{1367}', '\u{203d}', '\u{2047}', '\u{2048}', '\u{2e2e}',
    '\u{a60f}', '\u{fe16}', '\u{fe56}', '\u{ff1f}',
];
const ARMENIAN_QUESTION_MARK: char = '\u{55e}';

#[must_use]
pub fn asks_question(message: &str) -> bool {
    let lines = prose(message);
    let mut options = 0;
    for line in lines.iter().rev() {
        if ends_in_question(line) {
            return true;
        }
        if is_option(line) {
            options += 1;
            if options > MAX_OPTIONS {
                return false;
            }
        } else if !line.starts_with(char::is_whitespace) {
            return false;
        }
    }
    false
}

fn prose(message: &str) -> Vec<&str> {
    let mut fence: Option<&str> = None;
    let mut lines = Vec::new();
    for line in message.lines() {
        let text = line.trim();
        let marker = fence_marker(text);
        match (fence, marker) {
            (Some(open), Some(close)) if close.starts_with(open) && close == text => fence = None,
            (Some(_), _) => {}
            (None, Some(open)) => fence = Some(open),
            (None, None) if text.starts_with('>') || trimmed(text).is_empty() => {}
            (None, None) => lines.push(line),
        }
    }
    lines
}

fn fence_marker(text: &str) -> Option<&str> {
    ['`', '~'].into_iter().find_map(|mark| {
        let rest = text.trim_start_matches(mark);
        let marker = &text[..text.len() - rest.len()];
        (marker.len() >= 3 && !(mark == '`' && rest.contains('`'))).then_some(marker)
    })
}

fn ends_in_question(line: &str) -> bool {
    let line = line.trim_end();
    let aside = line
        .ends_with([')', ']', '）'])
        .then(|| line.rfind(['(', '[', '（']))
        .flatten()
        .map(|open| &line[..open]);
    [Some(line), aside].into_iter().flatten().any(|text| {
        let text = trimmed(text).trim_end_matches(['!', '！']);
        text.ends_with(QUESTION_MARKS)
            || text.ends_with(';') && text.contains(is_greek)
            || text
                .rsplit(' ')
                .next()
                .is_some_and(|word| word.contains(ARMENIAN_QUESTION_MARK))
    })
}

fn is_option(line: &str) -> bool {
    let line = line.trim_start();
    if ["- ", "* ", "+ ", "• "]
        .iter()
        .any(|bullet| line.starts_with(bullet))
    {
        return true;
    }
    let label = line.trim_start_matches(['*', '_', '(', '[']);
    let rest = label.trim_start_matches(char::is_alphanumeric);
    let length = label.len() - rest.len();
    (1..=2).contains(&length) && rest.starts_with(['.', ')', ']'])
}

fn trimmed(text: &str) -> &str {
    text.trim_end_matches(is_decoration)
}

fn is_decoration(character: char) -> bool {
    character.is_whitespace()
        || "*_~`|#-\"'()[]{}<>«»‹›“”„‘’「」『』【】（）".contains(character)
        || matches!(character, '\u{200d}' | '\u{fe0e}' | '\u{fe0f}' | '\u{20e3}')
        || matches!(character, '\u{2190}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}' | '\u{e0020}'..='\u{e007f}')
}

fn is_greek(character: char) -> bool {
    matches!(character, '\u{370}'..='\u{3ff}' | '\u{1f00}'..='\u{1fff}')
}

#[cfg(test)]
#[path = "question_tests.rs"]
mod tests;
