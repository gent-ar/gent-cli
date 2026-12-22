use super::super::{ClaudeRunnerEffect, server_error_tests::run};
use crate::public_protocol::PublicWireFact;
use gent_types::NormalizedProviderEvent;
use serde_json::{Value, json};

fn init(model: &str) -> Value {
    json!({"type":"system","subtype":"init","session_id":"s","model":model})
}

fn message_start(model: &str, cache_read: u64, parent: Option<&str>) -> Value {
    json!({"type":"stream_event","event":{"type":"message_start","message":{"model":model,
        "id":"msg","type":"message","role":"assistant","content":[],"usage":{"input_tokens":2,
        "cache_creation_input_tokens":363,"cache_read_input_tokens":cache_read,"output_tokens":2,
        "service_tier":"standard"}}},"session_id":"s","parent_tool_use_id":parent})
}

fn spent(window: u64, max_output: u64) -> Value {
    json!({"inputTokens":8,"outputTokens":6961,"cacheReadInputTokens":2_978_921,
        "cacheCreationInputTokens":970_838,"webSearchRequests":0,"costUSD":11.37,
        "contextWindow":window,"maxOutputTokens":max_output})
}

fn result(model_usage: &Value) -> Value {
    json!({"type":"result","subtype":"success","is_error":false,"num_turns":4,"result":"done",
        "session_id":"s","usage":{"input_tokens":8,"cache_creation_input_tokens":970_838,
        "cache_read_input_tokens":2_978_921,"output_tokens":6961},"modelUsage":model_usage})
}

fn events(frames: &[Value]) -> Vec<Value> {
    let lines = frames
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    run(&[lines])
        .0
        .into_iter()
        .filter_map(|effect| match effect {
            ClaudeRunnerEffect::Fact(PublicWireFact::Event(
                event @ (NormalizedProviderEvent::ContextUsage { .. }
                | NormalizedProviderEvent::TokenUsage { .. }),
            )) => Some(serde_json::to_value(event).unwrap()),
            _ => None,
        })
        .collect()
}

fn contexts(frames: &[Value]) -> Vec<(u64, Option<u64>)> {
    events(frames)
        .iter()
        .filter(|event| event["type"] == "contextUsage")
        .map(|event| {
            (
                event["used_tokens"].as_u64().unwrap(),
                event["window_tokens"].as_u64(),
            )
        })
        .collect()
}

#[test]
fn a_result_reports_the_window_of_the_model_answering_the_conversation() {
    let frames = [
        init("claude-opus-4-8"),
        message_start("claude-opus-4-8", 100_000, None),
        message_start("claude-haiku-4-5-20251001", 5_000, Some("toolu_agent")),
        result(&json!({
            "claude-haiku-4-5-20251001": spent(200_000, 32_000),
            "claude-opus-4-8": spent(1_000_000, 64_000),
            "claude-sonnet-5": spent(2_000_000, 128_000),
        })),
    ];
    assert_eq!(
        contexts(&frames),
        [(100_365, None), (100_365, Some(1_000_000)),]
    );
    assert_eq!(events(&frames).last().unwrap()["type"], "tokenUsage");
}

#[test]
fn later_turns_know_the_window_from_their_first_message_until_the_model_changes() {
    let usage = json!({"claude-opus-4-8": spent(1_000_000, 64_000)});
    assert_eq!(
        contexts(&[
            init("claude-opus-4-8"),
            message_start("claude-opus-4-8", 100, None),
            result(&usage),
            init("claude-opus-4-8"),
            message_start("claude-opus-4-8", 200, None),
            message_start("claude-sonnet-5", 300, None),
        ]),
        [
            (465, None),
            (465, Some(1_000_000)),
            (565, Some(1_000_000)),
            (665, None),
        ]
    );
}

#[test]
fn the_long_context_variant_the_session_runs_wins_over_its_standard_variant() {
    assert_eq!(
        contexts(&[
            init("claude-sonnet-4-6[1m]"),
            message_start("claude-sonnet-4-6", 100, None),
            result(&json!({
                "claude-sonnet-4-6": spent(200_000, 32_000),
                "claude-sonnet-4-6[1m]": spent(1_000_000, 64_000),
            })),
        ])
        .last(),
        Some(&(465, Some(1_000_000)))
    );
}

#[test]
fn usage_that_does_not_name_the_answering_model_gives_no_window() {
    assert_eq!(
        contexts(&[
            init("claude-opus-4-8"),
            message_start("claude-opus-4-8", 100, None),
            result(&json!({
                "claude-haiku-4-5-20251001": spent(200_000, 32_000),
                "claude-sonnet-5": spent(1_000_000, 64_000),
            })),
        ]),
        [(465, None)]
    );
}

#[test]
fn a_compacted_context_is_not_reported_again_with_its_old_size() {
    assert_eq!(
        contexts(&[
            init("claude-opus-4-8"),
            message_start("claude-opus-4-8", 100, None),
            json!({"type":"system","subtype":"compact_boundary","session_id":"s"}),
            result(&json!({"claude-opus-4-8": spent(1_000_000, 64_000)})),
        ]),
        [(465, None)]
    );
}
