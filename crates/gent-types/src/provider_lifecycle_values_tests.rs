use super::{NormalizedProviderEvent, ProviderFailureClassification};

fn failure(resets_at: Option<u64>) -> NormalizedProviderEvent {
    NormalizedProviderEvent::ProviderFailure {
        classification: ProviderFailureClassification::RateLimited,
        message: "Claude rate limit reached.".into(),
        resets_at,
    }
}

#[test]
fn a_known_reset_time_is_sent_as_resets_at() {
    assert_eq!(
        serde_json::to_value(failure(Some(1_763_337_600))).unwrap(),
        serde_json::json!({"type":"providerFailure","classification":"rateLimited","message":"Claude rate limit reached.","resetsAt":1_763_337_600_u64})
    );
}

#[test]
fn an_unknown_reset_time_is_absent_and_reads_back_as_none() {
    let value = serde_json::to_value(failure(None)).unwrap();
    assert!(value.get("resetsAt").is_none());
    assert_eq!(
        serde_json::from_value::<NormalizedProviderEvent>(serde_json::json!({"type":"providerFailure","classification":"rateLimited","message":"Claude rate limit reached."})).unwrap(),
        failure(None)
    );
}

#[test]
fn a_huge_provider_text_is_kept_at_the_transcript_bound_with_its_head_and_tail() {
    let text = format!("head{}tail", "x".repeat(20 * 1024 * 1024));
    let crate::NormalizedProviderEvent::ToolOutputDelta { text: bounded, .. } =
        (crate::NormalizedProviderEvent::ToolOutputDelta {
            tool_use_id: "tool".into(),
            text,
            is_partial: false,
        })
        .bounded()
    else {
        panic!("the event kind changed");
    };
    assert!(bounded.len() <= crate::MAX_TRANSCRIPT_TEXT_BYTES);
    assert!(bounded.starts_with("head") && bounded.ends_with("tail"));
    let small = crate::NormalizedProviderEvent::Output {
        text: "small".into(),
        is_partial: true,
    };
    assert_eq!(small.clone().bounded(), small);
}
