use gent_types::ProviderRateLimit;
use serde_json::Value;

use super::{PublicWireFact, string};

pub(crate) fn rate_limit(frame: &Value) -> Vec<PublicWireFact> {
    let Some(info) = frame.get("rate_limit_info") else {
        return Vec::new();
    };
    let Some(window) = string(info, "rateLimitType").filter(|window| !window.is_empty()) else {
        return Vec::new();
    };
    vec![PublicWireFact::RateLimit(ProviderRateLimit {
        window: window.into(),
        window_minutes: match window {
            "five_hour" => Some(300),
            _ if window.starts_with("seven_day") => Some(10_080),
            _ => None,
        },
        used_percent: info
            .get("utilization")
            .and_then(Value::as_f64)
            .and_then(percent),
        resets_at: info.get("resetsAt").and_then(Value::as_u64),
        exhausted: string(info, "status") == Some("rejected"),
    })]
}

fn percent(fraction: f64) -> Option<u32> {
    format!("{:.0}", fraction * 100.0).parse().ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn utilization_is_a_fraction_and_becomes_a_percentage() {
        let facts = rate_limit(&json!({"type":"rate_limit_event","rate_limit_info":{
            "status":"allowed_warning","resetsAt":1_794_891_600_u64,
            "rateLimitType":"five_hour","utilization":0.915}}));
        assert_eq!(
            facts,
            [PublicWireFact::RateLimit(ProviderRateLimit {
                window: "five_hour".into(),
                window_minutes: Some(300),
                used_percent: Some(92),
                resets_at: Some(1_794_891_600),
                exhausted: false,
            })]
        );
    }

    #[test]
    fn a_status_without_a_named_window_is_not_a_limit() {
        let frame = json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}});
        assert_eq!(rate_limit(&frame), []);
    }
}
