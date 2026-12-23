use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::DurableTurnPhase;

pub const MAX_CONVERSATION_NAME_CHARS: usize = 48;
pub const MAX_WORKSPACE_PEERS: usize = 20;

const FILLER_WORDS: [&str; 17] = [
    "a", "an", "and", "as", "at", "by", "for", "from", "in", "into", "of", "on", "or", "the", "to",
    "via", "with",
];

const LATIN_FOLDS: [(&str, &str); 29] = [
    ("a", "àáâãäåāăąǎǟǡǻȁȃȧạảấầẩẫậắằẳẵặḁ"),
    ("ae", "æǣǽ"),
    ("b", "ḃḅḇ"),
    ("c", "çćĉċčḉ"),
    ("d", "ðďđḋḍḏḑḓ"),
    ("e", "èéêëēĕėęěȅȇȩẹẻẽếềểễệḕḗḙḛḝ"),
    ("f", "ḟ"),
    ("g", "ĝğġģǧǵḡ"),
    ("h", "ĥħȟḣḥḧḩḫẖ"),
    ("i", "ìíîïĩīĭįıǐȉȋịỉḭḯ"),
    ("j", "ĵǰ"),
    ("k", "ķǩḱḳḵ"),
    ("l", "ĺļľŀłḷḹḻḽ"),
    ("m", "ḿṁṃ"),
    ("n", "ñńņňǹṅṇṉṋ"),
    ("o", "òóôõöøōŏőơǒǫǭǿȍȏȫȭȯȱọỏốồổỗộớờởỡợṍṏṑṓ"),
    ("oe", "œ"),
    ("p", "ṕṗ"),
    ("r", "ŕŗřȑȓṙṛṝṟ"),
    ("s", "śŝşšșṡṣṥṧṩ"),
    ("ss", "ß"),
    ("t", "ţťŧțṫṭṯṱẗ"),
    ("th", "þ"),
    ("u", "ùúûüũūŭůűųưǔǖǘǚǜȕȗụủứừửữựṳṵṷṹṻ"),
    ("v", "ṽṿ"),
    ("w", "ŵẁẃẅẇẉẘ"),
    ("x", "ẋẍ"),
    ("y", "ýÿŷȳẏẙỳỵỷỹ"),
    ("z", "źżžẑẓẕ"),
];

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspacePeer {
    pub conversation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<DurableTurnPhase>,
    pub last_activity_unix_seconds: u64,
}

#[must_use]
pub fn conversation_name(title: &str) -> Option<String> {
    let words = words(title);
    let telling: Vec<_> = words
        .iter()
        .filter(|word| !FILLER_WORDS.contains(&word.as_str()))
        .collect();
    let kept = if telling.is_empty() {
        words.iter().collect()
    } else {
        telling
    };
    let mut name: String = kept
        .first()?
        .chars()
        .take(MAX_CONVERSATION_NAME_CHARS)
        .collect();
    for word in &kept[1..] {
        if name.chars().count() + 1 + word.chars().count() > MAX_CONVERSATION_NAME_CHARS {
            break;
        }
        name.push('-');
        name.push_str(word);
    }
    Some(name)
}

#[must_use]
pub fn qualified_name(name: &str, conversation_id: &str) -> String {
    let digest = format!("{:x}", Sha256::digest(conversation_id.as_bytes()));
    format!("{name}-{}", &digest[..8])
}

pub fn distinguish_names<'a>(named: impl IntoIterator<Item = (&'a str, &'a mut Option<String>)>) {
    let mut named: Vec<_> = named
        .into_iter()
        .filter_map(|(id, name)| name.as_mut().map(|name| (id, name)))
        .collect();
    for _ in 0..2 {
        let mut uses = BTreeMap::<String, usize>::new();
        for (_, name) in &named {
            *uses.entry((*name).clone()).or_default() += 1;
        }
        for (id, name) in &mut named {
            if uses[name.as_str()] > 1 {
                **name = qualified_name(name, id);
            }
        }
    }
}

fn words(title: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    for letter in title.chars().flat_map(char::to_lowercase) {
        let Some(word) = words.last_mut() else {
            break;
        };
        if let Some((folded, _)) = LATIN_FOLDS
            .iter()
            .find(|(_, accented)| accented.contains(letter))
        {
            word.push_str(folded);
        } else if letter.is_alphanumeric() {
            word.push(letter);
        } else if joins_letters(letter) {
            if !word.is_empty() && !word.ends_with(|last: char| last.is_ascii()) {
                word.push(letter);
            }
        } else if !matches!(letter, '\'' | '\u{2019}') && !word.is_empty() {
            words.push(String::new());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

fn joins_letters(letter: char) -> bool {
    matches!(
        letter,
        '\u{300}'..='\u{36f}'
            | '\u{591}'..='\u{5bd}'
            | '\u{64b}'..='\u{65f}'
            | '\u{900}'..='\u{963}'
            | '\u{966}'..='\u{dff}'
            | '\u{e47}'..='\u{e4e}'
            | '\u{ec8}'..='\u{ece}'
            | '\u{1037}'..='\u{103a}'
            | '\u{17c6}'..='\u{17d3}'
            | '\u{200c}'..='\u{200d}'
            | '\u{3099}'..='\u{309a}'
    )
}

#[cfg(test)]
#[path = "conversation_names_tests.rs"]
mod tests;
