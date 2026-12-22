use gent_types::ProviderRateLimit;
use serde_json::Value;

use super::{PublicWireFact, string};

const MAIN_LIMIT: &str = "codex";

pub(super) fn updated(frame: &Value) -> Vec<PublicWireFact> {
    let Some(limits) = frame.pointer("/params/rateLimits") else {
        return Vec::new();
    };
    let bucket = string(limits, "limitId").filter(|id| !id.is_empty() && *id != MAIN_LIMIT);
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|name| {
            let limit = limits.get(name).filter(|limit| limit.is_object())?;
            let used_percent = number(limit, "usedPercent");
            Some(PublicWireFact::RateLimit(ProviderRateLimit {
                window: bucket.map_or_else(|| name.into(), |bucket| format!("{bucket}:{name}")),
                window_minutes: number(limit, "windowDurationMins"),
                used_percent,
                resets_at: limit.get("resetsAt").and_then(Value::as_u64),
                exhausted: used_percent.is_some_and(|used| used >= 100),
            }))
        })
        .collect()
}

fn number(limit: &Value, field: &str) -> Option<u32> {
    limit
        .get(field)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}
