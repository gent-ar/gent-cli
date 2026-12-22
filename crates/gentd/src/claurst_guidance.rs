use std::path::{Path, PathBuf};

use gent_types::internal_tools::{CHAT_INSTRUCTION, CHAT_SERVER_NAME};
use serde_json::Value;

pub(crate) const STYLE: &str = "gent";

pub(crate) fn style_for(mcp_servers: &[Value]) -> Option<&'static str> {
    mcp_servers
        .iter()
        .any(|server| server["name"] == CHAT_SERVER_NAME)
        .then_some(STYLE)
}

pub(crate) fn style_file(settings_path: &Path) -> PathBuf {
    settings_path
        .with_file_name("output-styles")
        .join(STYLE)
        .with_extension("md")
}

pub(crate) fn style_contents() -> String {
    format!("# Gent\nHow to work with other Gent chats\n\n{CHAT_INSTRUCTION}\n")
}
