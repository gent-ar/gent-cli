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
        window_minutes: window_minutes(window),
        used_percent: info
            .get("utilization")
            .and_then(Value::as_f64)
            .and_then(|fraction| rounded(fraction * 100.0)),
        resets_at: info.get("resetsAt").and_then(Value::as_u64),
        exhausted: string(info, "status") == Some("rejected"),
    })]
}

pub(crate) fn account_rate_limits(usage: &Value) -> Option<Vec<ProviderRateLimit>> {
    if usage.get("rate_limits_available") != Some(&Value::Bool(true)) {
        return None;
    }
    let windows = usage.get("rate_limits")?.as_object()?;
    let named = windows
        .iter()
        .filter(|(window, _)| window_minutes(window).is_some())
        .filter_map(|(window, limit)| account_rate_limit(window.clone(), limit, "utilization"));
    let scoped = windows
        .get("limits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|limit| {
            let model = string(limit.pointer("/scope/model")?, "display_name")?;
            let window = format!(
                "seven_day_{}",
                model.to_lowercase().replace([' ', '.'], "_")
            );
            account_rate_limit(window, limit, "percent")
        });
    let mut limits: Vec<ProviderRateLimit> = named.collect();
    for limit in scoped {
        if !limits.iter().any(|known| known.window == limit.window) {
            limits.push(limit);
        }
    }
    Some(limits)
}

fn account_rate_limit(window: String, limit: &Value, percent: &str) -> Option<ProviderRateLimit> {
    let used_percent = rounded(limit.get(percent)?.as_f64()?)?;
    Some(ProviderRateLimit {
        window_minutes: window_minutes(&window),
        window,
        used_percent: Some(used_percent),
        resets_at: string(limit, "resets_at").and_then(unix_seconds),
        exhausted: used_percent >= 100,
    })
}

fn window_minutes(window: &str) -> Option<u32> {
    match window {
        "five_hour" => Some(300),
        _ if window.starts_with("seven_day") => Some(10_080),
        _ => None,
    }
}

fn rounded<T: std::str::FromStr>(value: f64) -> Option<T> {
    format!("{value:.0}").parse().ok()
}

fn unix_seconds(timestamp: &str) -> Option<u64> {
    let (date, time) = timestamp
        .strip_suffix('Z')
        .or_else(|| timestamp.strip_suffix("+00:00"))?
        .split_once('T')?;
    let mut date = date.split('-').map(|part| part.parse::<u64>().ok());
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year.checked_sub(1)?, month + 9)
    };
    let days = (365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day)
        .checked_sub(719_469)?;
    let mut time = time.split(':');
    let hours = time.next()?.parse::<u64>().ok()?;
    let minutes = time.next()?.parse::<u64>().ok()?;
    let seconds = rounded::<u64>(time.next()?.parse().ok()?)?;
    Some(((days * 24 + hours) * 60 + minutes) * 60 + seconds)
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
    fn the_usage_answer_has_percentages_and_the_window_names_of_the_events() {
        let limit = |window: &str, minutes, used, resets_at| ProviderRateLimit {
            window: window.into(),
            window_minutes: Some(minutes),
            used_percent: Some(used),
            resets_at,
            exhausted: used >= 100,
        };
        let weekly = json!({"utilization":34,"resets_at":"2027-01-05T05:00:00+00:00"});
        let usage = json!({"rate_limits_available":true,"rate_limits":{
        "five_hour":{"utilization":100.0,"resets_at":"2028-02-29T23:59:59.943+00:00"},
        "seven_day":weekly,"seven_day_opus":null,"seven_day_sonnet":{"utilization":0.6,"resets_at":null},
        "seven_day_breakdown":{"rows":[]},"extra_usage":{"utilization":5},
        "limits":[
            {"kind":"session","percent":100,"resets_at":"2028-02-29T23:59:59Z","scope":null},
            {"kind":"weekly_all","percent":34,"resets_at":"2027-01-05T05:00:00Z","scope":null},
            {"kind":"weekly_scoped","percent":9,"resets_at":null,"scope":{"model":{"display_name":"Sonnet"}}},
            {"kind":"weekly_scoped","percent":7,"resets_at":"2027-01-05T05:00:00Z","scope":{"model":{"display_name":"Fable 5.1"}}}
        ]}});
        assert_eq!(
            account_rate_limits(&usage).unwrap(),
            [
                limit("five_hour", 300, 100, Some(1_835_481_600)),
                limit("seven_day", 10_080, 34, Some(1_799_125_200)),
                limit("seven_day_sonnet", 10_080, 1, None),
                limit("seven_day_fable_5_1", 10_080, 7, Some(1_799_125_200)),
            ]
        );
        assert_eq!(
            account_rate_limits(&json!({"rate_limits_available":false,"rate_limits":null})),
            None
        );
    }

    #[test]
    fn a_status_without_a_named_window_is_not_a_limit() {
        let frame = json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}});
        assert_eq!(rate_limit(&frame), []);
    }
}
