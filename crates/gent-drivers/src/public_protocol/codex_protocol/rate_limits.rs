use gent_types::ProviderRateLimit;
use serde_json::Value;

use super::{PublicWireFact, string};

const MAIN_LIMIT: &str = "codex";

pub(super) fn updated(frame: &Value) -> Vec<PublicWireFact> {
    frame
        .pointer("/params/rateLimits")
        .into_iter()
        .flat_map(windows)
        .map(PublicWireFact::RateLimit)
        .collect()
}

pub(crate) fn account_rate_limits(response: &Value) -> Option<Vec<ProviderRateLimit>> {
    let main = response.get("rateLimits").filter(|main| main.is_object())?;
    let buckets = response
        .get("rateLimitsByLimitId")
        .and_then(Value::as_object)
        .filter(|buckets| !buckets.is_empty());
    Some(buckets.map_or_else(
        || windows(main),
        |buckets| buckets.values().flat_map(windows).collect(),
    ))
}

fn windows(limits: &Value) -> Vec<ProviderRateLimit> {
    let bucket = string(limits, "limitId").filter(|id| !id.is_empty() && *id != MAIN_LIMIT);
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|name| {
            let limit = limits.get(name).filter(|limit| limit.is_object())?;
            let used_percent = number(limit, "usedPercent");
            Some(ProviderRateLimit {
                window: bucket.map_or_else(|| name.into(), |bucket| format!("{bucket}:{name}")),
                window_minutes: number(limit, "windowDurationMins"),
                used_percent,
                resets_at: limit.get("resetsAt").and_then(Value::as_u64),
                exhausted: used_percent.is_some_and(|used| used >= 100),
            })
        })
        .collect()
}

fn number(limit: &Value, field: &str) -> Option<u32> {
    limit
        .get(field)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_read_and_a_notification_name_the_same_windows() {
        let main = json!({"limitId":"codex","primary":{"usedPercent":34,"windowDurationMins":10080,"resetsAt":1_799_204_791},"secondary":null});
        let model = json!({"limitId":"codex_mini","primary":{"usedPercent":100},"secondary":null});
        let notified = |limits: &Value| updated(&json!({"params":{"rateLimits":limits}}));
        let read = account_rate_limits(&json!({"rateLimits":main,
            "rateLimitsByLimitId":{"codex":main,"codex_mini":model}}))
        .unwrap();
        assert_eq!(
            read.iter()
                .map(|limit| (limit.window.as_str(), limit.used_percent, limit.exhausted))
                .collect::<Vec<_>>(),
            [
                ("primary", Some(34), false),
                ("codex_mini:primary", Some(100), true)
            ]
        );
        assert_eq!(
            read.into_iter()
                .map(PublicWireFact::RateLimit)
                .collect::<Vec<_>>(),
            [notified(&main), notified(&model)].concat()
        );
        assert_eq!(
            account_rate_limits(&json!({"rateLimits":main,"rateLimitsByLimitId":null}))
                .map(|limits| limits.len()),
            Some(1)
        );
        assert_eq!(account_rate_limits(&Value::Null), None);
    }
}
