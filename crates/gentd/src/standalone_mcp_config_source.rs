use std::path::Path;

use serde_json::Value;

use super::{InjectedInternalMcp, StandaloneMcpConfig};

impl StandaloneMcpConfig {
    pub(crate) fn refresh(&self) -> Result<bool, String> {
        let (Some(source), Some(injected)) = (&self.source, &self.injected) else {
            return Ok(false);
        };
        let merged = Self::load(source)?.merged_with(injected)?;
        if std::fs::read(&self.path).is_ok_and(|current| current == merged) {
            return Ok(false);
        }
        replace_file(&self.path, &merged)?;
        Ok(true)
    }

    pub(crate) fn follow_source(&self, interval: std::time::Duration) {
        if self.source.is_none() {
            return;
        }
        let config = self.clone();
        std::thread::spawn(move || {
            let mut reported = None;
            loop {
                std::thread::sleep(interval);
                let outcome = config.refresh().err();
                if outcome != reported {
                    if let Some(error) = &outcome {
                        eprintln!("gentd keeps its last MCP config: {error}");
                    }
                    reported = outcome;
                }
            }
        });
    }

    pub(super) fn merged_with(&self, injected: &InjectedInternalMcp) -> Result<Vec<u8>, String> {
        let value = self.value()?;
        let mut servers = value
            .get("mcpServers")
            .and_then(Value::as_object)
            .cloned()
            .ok_or("MCP config is invalid")?;
        for (name, config) in injected
            .servers()
            .as_object()
            .ok_or("MCP config is invalid")?
        {
            servers.insert(name.clone(), config.clone());
        }
        serde_json::to_vec(&serde_json::json!({"mcpServers": servers}))
            .map_err(|_| "MCP config is invalid".into())
    }
}

pub(super) fn replace_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let staged = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&staged, bytes)
        .and_then(|()| std::fs::rename(&staged, path))
        .map_err(|_| {
            let _ = std::fs::remove_file(&staged);
            "MCP config is unavailable".into()
        })
}
