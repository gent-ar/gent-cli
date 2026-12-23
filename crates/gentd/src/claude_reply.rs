use gent_drivers::{
    MAX_PROVIDER_FRAME_BYTES, PublicProvider,
    ndjson::NdjsonFramer,
    public_protocol::{PublicWireFact, normalize_public_frame},
};
use gent_ports::{PortError, SummaryText};
use gent_types::{NormalizedProviderEvent, TokenUsage};

pub(super) struct ClaudeReply {
    frames: NdjsonFramer,
    result: Option<Result<String, PortError>>,
    usage: Option<TokenUsage>,
}

impl ClaudeReply {
    pub(super) fn new() -> Result<Self, PortError> {
        Ok(Self {
            frames: NdjsonFramer::new(MAX_PROVIDER_FRAME_BYTES)
                .map_err(|error| PortError::Provider(error.to_string()))?,
            result: None,
            usage: None,
        })
    }

    pub(super) fn push(&mut self, chunk: &[u8]) {
        for frame in self.frames.push(chunk) {
            let Some(frame) = result_frame(&frame) else {
                continue;
            };
            self.usage = normalize_public_frame(PublicProvider::Claude, &frame)
                .into_iter()
                .find_map(|fact| match fact {
                    PublicWireFact::Event(NormalizedProviderEvent::TokenUsage { usage }) => {
                        Some(usage)
                    }
                    _ => None,
                });
            self.result = Some(answer(&frame));
        }
    }

    pub(super) fn finish(self) -> Result<SummaryText, PortError> {
        let usage = self.usage;
        self.result
            .unwrap_or_else(|| {
                Err(PortError::Provider(
                    "Claude returned no structured result".into(),
                ))
            })
            .map(|text| SummaryText { text, usage })
    }
}

fn result_frame(frame: &[u8]) -> Option<serde_json::Value> {
    serde_json::from_slice::<serde_json::Value>(frame)
        .ok()
        .filter(|frame| frame["type"] == "result")
}

fn answer(frame: &serde_json::Value) -> Result<String, PortError> {
    let text = frame
        .get("result")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if frame.get("is_error").and_then(serde_json::Value::as_bool) == Some(true) {
        Err(PortError::Provider(format!(
            "Claude reported an error: {text}"
        )))
    } else if text.trim().is_empty() {
        Err(PortError::Provider(
            "Claude returned an empty answer".into(),
        ))
    } else {
        Ok(text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::ClaudeReply;

    fn reply(chunks: &[&[u8]]) -> Result<String, gent_ports::PortError> {
        let mut reply = ClaudeReply::new().unwrap();
        for chunk in chunks {
            reply.push(chunk);
        }
        reply.finish().map(|answer| answer.text)
    }

    #[test]
    fn accepts_only_a_nonempty_successful_result() {
        assert_eq!(
            reply(&[b"{\"type\":\"result\",\"result\":\"Title\"}\n"]).unwrap(),
            "Title"
        );
        assert!(reply(&[b"{\"type\":\"assistant\",\"result\":\"Title\"}\n"]).is_err());
        assert!(reply(&[b"{\"type\":\"result\",\"result\":\"  \"}\n"]).is_err());
        assert!(
            reply(&[
                b"{\"type\":\"result\",\"is_error\":true,\"result\":\"Prompt is too long\"}\n"
            ])
            .is_err()
        );
    }

    #[test]
    fn keeps_only_the_answer_of_a_stream_far_larger_than_the_answer() {
        let echoed = "x".repeat(64 * 1024);
        let answer = "y".repeat(48 * 1024);
        let stream = format!(
            "{{\"type\":\"system\",\"subtype\":\"init\"}}\n{}\n{}{}\n",
            serde_json::json!({"type": "user", "isReplay": true, "message": {"role": "user", "content": [{"type": "text", "text": echoed}]}}),
            "{\"type\":\"stream_event\",\"event\":{\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"y\"}}}\n"
                .repeat(2048),
            serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": answer}),
        );
        let chunks: Vec<&[u8]> = stream.as_bytes().chunks(4096).collect();
        assert_eq!(reply(&chunks).unwrap(), answer);
    }
}
