use gent_types::{NormalizedLifecycleSignal, NormalizedProviderEvent, ToolActivity, ToolPhase};
use serde_json::{Value, json};

use super::{
    PublicWireFact,
    support::{diagnostic, string},
};

pub(super) fn updated(frame: &Value) -> Vec<PublicWireFact> {
    let params = &frame["params"];
    let plan: Vec<Value> = params["plan"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| {
            let text = string(step, "step")?.trim();
            (!text.is_empty()).then(|| json!({"content": text, "status": step["status"]}))
        })
        .collect();
    let Some(turn_id) = string(params, "turnId").filter(|id| !id.is_empty() && !plan.is_empty())
    else {
        return diagnostic("malformedCodexPlanUpdate");
    };
    let mut input = json!({"plan": plan});
    if let Some(explanation) = string(params, "explanation").filter(|text| !text.trim().is_empty())
    {
        input["explanation"] = explanation.into();
    }
    vec![PublicWireFact::Lifecycle(
        NormalizedLifecycleSignal::ToolActivity {
            activity: ToolActivity {
                tool_use_id: format!("{turn_id}:plan"),
                tool_name: "update_plan".into(),
                phase: ToolPhase::Completed,
                output_digest: None,
                input: gent_types::operation_preview(&input),
                parent_tool_use_id: None,
            },
        },
    )]
}

pub(super) fn proposed(item: &Value) -> Vec<PublicWireFact> {
    string(item, "text")
        .filter(|text| !text.trim().is_empty())
        .map_or_else(
            || diagnostic("malformedCodexPlanItem"),
            |text| {
                vec![PublicWireFact::Event(
                    NormalizedProviderEvent::PlanProposed { text: text.into() },
                )]
            },
        )
}

#[cfg(test)]
mod tests {
    use super::updated;
    use crate::public_protocol::PublicWireFact;
    use gent_types::NormalizedProviderEvent;
    use serde_json::json;

    #[test]
    fn rejects_an_empty_or_malformed_provider_plan() {
        for frame in [
            json!({"params":{"turnId":"turn","plan":[]}}),
            json!({"params":{"turnId":"turn","plan":[{}]}}),
            json!({"params":{"plan":[{"step":"Inspect","status":"pending"}]}}),
            json!({"params":{}}),
        ] {
            assert!(matches!(
                updated(&frame).as_slice(),
                [PublicWireFact::Event(NormalizedProviderEvent::TransportDiagnostic { classification })]
                    if classification == "malformedCodexPlanUpdate"
            ));
        }
    }
}
