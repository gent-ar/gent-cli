use gent_types::SubagentModel;
use serde::{Deserialize, Serialize};

use super::ProviderModelCatalog;

pub const MODEL_CATALOG_SUBAGENTS_CAPABILITY: &str = "model-catalog-subagents-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderSubagents {
    pub reach: SubagentDefaultReach,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<SubagentModel>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unavailable: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SubagentDefaultReach {
    AllSubagents,
    ExceptExploreAndPlan,
    LinkedChats,
}

impl ProviderModelCatalog {
    #[must_use]
    pub fn subagent_model(&self) -> Option<&SubagentModel> {
        self.subagents
            .as_ref()
            .filter(|subagents| !subagents.unavailable)
            .and_then(|subagents| subagents.choice.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use gent_types::AgentChatEffort;
    use serde_json::json;

    use crate::model_catalog::{ModelCatalogFrame, ProviderModelCatalog};

    #[test]
    fn a_choice_and_its_removal_have_a_stable_wire_shape() {
        for choice in [json!({"model": "haiku", "effort": "low"}), json!(null)] {
            let wire = json!({"type": "setSubagentModel", "body": {
                "requestId": "request", "provider": "claude", "choice": choice}});
            let frame = serde_json::from_value::<ModelCatalogFrame>(wire.clone()).unwrap();
            frame.validate().unwrap();
            assert_eq!(serde_json::to_value(frame).unwrap(), wire);
        }
    }

    #[test]
    fn only_an_offered_choice_is_the_sub_agent_model() {
        let entry = |subagents| {
            serde_json::from_value::<ProviderModelCatalog>(json!({
                "provider": "claude", "label": "Claude", "availability": {"state": "ready"},
                "listing": {"state": "ready"}, "models": [], "subagents": subagents}))
            .unwrap()
        };
        let offered =
            entry(json!({"reach": "allSubagents", "choice": {"model": "haiku", "effort": "low"}}));
        let chosen = offered.subagent_model().unwrap();
        assert_eq!(chosen.model, "haiku");
        assert_eq!(chosen.effort, Some(AgentChatEffort::Low));
        for unset in [
            json!({"reach": "linkedChats"}),
            json!({"reach": "linkedChats", "choice": {"model": "gone"}, "unavailable": true}),
            json!(null),
        ] {
            assert_eq!(entry(unset).subagent_model(), None);
        }
    }
}
