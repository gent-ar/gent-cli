const MINUTE_MS: u64 = 60_000;
const RETRY_DELAYS_MS: [u64; 3] = [2 * MINUTE_MS, 5 * MINUTE_MS, 15 * MINUTE_MS];
const MIN_JITTER_MS: u64 = 5_000;
const JITTER_SPAN_MS: u64 = 30_000;

pub const MAX_USAGE_LIMIT_RESUME_ATTEMPTS: u8 = 4;

#[must_use]
pub fn usage_limit_resume_at(
    conversation_id: &str,
    attempt: u8,
    resets_at: Option<u64>,
    now_unix_ms: u64,
) -> Option<u64> {
    let reset = resets_at.map(|seconds| {
        seconds
            .saturating_mul(1_000)
            .saturating_add(jitter(conversation_id))
    });
    let retry = |index: usize| {
        RETRY_DELAYS_MS
            .get(index)
            .map(|delay| now_unix_ms.saturating_add(*delay))
    };
    match attempt {
        0 => None,
        1 => reset.and_then(|at| if at > now_unix_ms { Some(at) } else { retry(0) }),
        attempt => retry(usize::from(attempt) - 2).map(|at| at.max(reset.unwrap_or(0))),
    }
}

#[must_use]
pub const fn usage_limit_resume_prompt() -> &'static str {
    "The provider usage limit that stopped the previous turn has reset. Continue the interrupted \
     work from where it stopped. Do not repeat steps that already finished."
}

fn jitter(conversation_id: &str) -> u64 {
    let spread = conversation_id.bytes().fold(0_u64, |sum, byte| {
        sum.wrapping_mul(31).wrapping_add(u64::from(byte))
    });
    MIN_JITTER_MS + spread % JITTER_SPAN_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000_000_000;

    #[test]
    fn the_first_resume_waits_for_the_reset_plus_a_small_jitter() {
        let resets_at = NOW / 1_000 + 3_600;
        let at = usage_limit_resume_at("conversation", 1, Some(resets_at), NOW).unwrap();
        let after_reset = at - resets_at * 1_000;
        assert!((MIN_JITTER_MS..MIN_JITTER_MS + JITTER_SPAN_MS).contains(&after_reset));
        assert_eq!(usage_limit_resume_at("conversation", 1, None, NOW), None);
    }

    #[test]
    fn a_reset_already_past_waits_two_minutes_instead_of_firing_at_once() {
        assert_eq!(
            usage_limit_resume_at("conversation", 1, Some(10), NOW),
            Some(NOW + 2 * MINUTE_MS)
        );
    }

    #[test]
    fn retries_wait_two_five_and_fifteen_minutes_then_stop() {
        let delays = (2..=5)
            .map(|attempt| usage_limit_resume_at("conversation", attempt, None, NOW))
            .collect::<Vec<_>>();
        assert_eq!(
            delays,
            [
                Some(NOW + 2 * MINUTE_MS),
                Some(NOW + 5 * MINUTE_MS),
                Some(NOW + 15 * MINUTE_MS),
                None
            ]
        );
        assert_eq!(usize::from(MAX_USAGE_LIMIT_RESUME_ATTEMPTS), delays.len());
    }

    #[test]
    fn a_retry_never_runs_before_a_later_reset() {
        let resets_at = NOW / 1_000 + 86_400;
        assert!(
            usage_limit_resume_at("conversation", 2, Some(resets_at), NOW).unwrap()
                > resets_at * 1_000
        );
    }
}
