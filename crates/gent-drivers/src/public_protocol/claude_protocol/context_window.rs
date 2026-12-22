use gent_types::NormalizedProviderEvent;
use serde_json::{Map, Value};

use super::{PublicWireFact, string};

#[derive(Debug, Default)]
pub(crate) struct ContextWindow {
    session_model: String,
    answered: Option<(String, u64)>,
    known: Option<KnownWindow>,
}

#[derive(Debug)]
struct KnownWindow {
    session_model: String,
    answering_model: String,
    tokens: u64,
}

impl ContextWindow {
    pub(crate) fn observe(&mut self, frame: &Value, facts: &mut Vec<PublicWireFact>) {
        match (string(frame, "type"), string(frame, "subtype")) {
            (Some("system"), Some("init")) => {
                self.session_model = string(frame, "model").unwrap_or_default().into();
            }
            (Some("system"), Some("compact_boundary")) => self.answered = None,
            (Some("stream_event"), _) => self.message_started(frame, facts),
            (Some("result"), _) => self.settled(frame, facts),
            _ => {}
        }
    }

    fn message_started(&mut self, frame: &Value, facts: &mut [PublicWireFact]) {
        let Some(model) = frame
            .pointer("/event/message/model")
            .and_then(Value::as_str)
        else {
            return;
        };
        for fact in facts {
            if let PublicWireFact::Event(NormalizedProviderEvent::ContextUsage {
                used_tokens,
                window_tokens,
            }) = fact
            {
                self.answered = Some((model.into(), *used_tokens));
                *window_tokens = self
                    .known
                    .as_ref()
                    .filter(|known| {
                        known.session_model == self.session_model && known.answering_model == model
                    })
                    .map(|known| known.tokens);
            }
        }
    }

    fn settled(&mut self, frame: &Value, facts: &mut Vec<PublicWireFact>) {
        let Some((answering_model, used_tokens)) = self.answered.take() else {
            return;
        };
        let Some(tokens) = frame
            .get("modelUsage")
            .and_then(Value::as_object)
            .and_then(|usage| window(usage, &self.session_model, &answering_model))
        else {
            return;
        };
        facts.insert(
            0,
            PublicWireFact::Event(NormalizedProviderEvent::ContextUsage {
                used_tokens,
                window_tokens: Some(tokens),
            }),
        );
        self.known = Some(KnownWindow {
            session_model: self.session_model.clone(),
            answering_model,
            tokens,
        });
    }
}

fn window(usage: &Map<String, Value>, session: &str, answering: &str) -> Option<u64> {
    let answers = |model: &str| base_model(model) == base_model(answering);
    usage
        .get(session)
        .filter(|_| answers(session))
        .or_else(|| usage.get(answering))
        .or_else(|| {
            usage
                .iter()
                .find(|(id, _)| answers(id))
                .map(|(_, spent)| spent)
        })?
        .get("contextWindow")
        .and_then(Value::as_u64)
        .filter(|tokens| *tokens > 0)
}

fn base_model(model: &str) -> &str {
    model.split_once('[').map_or(model, |(base, _)| base)
}
