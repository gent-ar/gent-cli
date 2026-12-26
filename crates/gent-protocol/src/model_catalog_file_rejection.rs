use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalModelFileRejection {
    NotGguf,
    MissingChatTemplate,
    ContextTooSmall,
    UnsupportedPath,
    Unreadable,
    NotRemovable,
}

impl LocalModelFileRejection {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::NotGguf => "localModelNotGguf",
            Self::MissingChatTemplate => "localModelMissingChatTemplate",
            Self::ContextTooSmall => "localModelContextTooSmall",
            Self::UnsupportedPath => "localModelUnsupportedPath",
            Self::Unreadable => "localModelUnreadable",
            Self::NotRemovable => "localModelNotRemovable",
        }
    }
}
