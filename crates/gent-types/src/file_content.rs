use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileContent {
    Missing,
    Unknown,
    Bytes(Vec<u8>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileVersion {
    Missing,
    Unknown,
    Sha256(String),
}

impl FileContent {
    #[must_use]
    pub fn version(&self) -> FileVersion {
        match self {
            Self::Missing => FileVersion::Missing,
            Self::Unknown => FileVersion::Unknown,
            Self::Bytes(bytes) => FileVersion::Sha256(format!("{:x}", Sha256::digest(bytes))),
        }
    }

    #[must_use]
    pub fn text(&self) -> Option<Option<&str>> {
        match self {
            Self::Missing => Some(None),
            Self::Unknown => None,
            Self::Bytes(bytes) => std::str::from_utf8(bytes)
                .ok()
                .filter(|text| !text.contains('\0'))
                .map(Some),
        }
    }
}

impl From<Option<String>> for FileContent {
    fn from(text: Option<String>) -> Self {
        text.map_or(Self::Missing, |text| Self::Bytes(text.into_bytes()))
    }
}

impl FileVersion {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Missing => "missing",
            Self::Unknown => "unknown",
            Self::Sha256(digest) => digest,
        }
    }

    #[must_use]
    pub fn from_stored(value: String) -> Self {
        match value.as_str() {
            "missing" => Self::Missing,
            "unknown" => Self::Unknown,
            _ => Self::Sha256(value),
        }
    }
}
