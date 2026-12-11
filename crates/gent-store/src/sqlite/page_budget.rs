use gent_types::MAX_PAGE_BYTES;

pub(super) fn truncate<T>(items: &mut Vec<T>, bytes: impl Fn(&T) -> usize) -> bool {
    let mut total = 0_usize;
    let kept = items
        .iter()
        .position(|item| {
            total = total.saturating_add(bytes(item));
            total > MAX_PAGE_BYTES
        })
        .map_or(items.len(), |index| index.max(1));
    let truncated = kept < items.len();
    items.truncate(kept);
    truncated
}

pub(super) fn projection_bytes(event: &gent_types::AgentChatProjectionEvent) -> usize {
    event.payload.to_string().len() + event.source_event_id.len()
}

#[cfg(test)]
mod tests {
    use gent_types::MAX_PAGE_BYTES;

    use super::truncate;

    #[test]
    fn a_page_keeps_items_within_its_byte_budget_and_always_keeps_one() {
        let mut items = vec![MAX_PAGE_BYTES / 2, MAX_PAGE_BYTES / 2, 1];
        assert!(truncate(&mut items, |item| *item));
        assert_eq!(items.len(), 2);
        let mut oversized = vec![MAX_PAGE_BYTES * 2, 1];
        assert!(truncate(&mut oversized, |item| *item));
        assert_eq!(oversized, [MAX_PAGE_BYTES * 2]);
        let mut small = vec![1, 2, 3];
        assert!(!truncate(&mut small, |item| *item));
        assert_eq!(small, [1, 2, 3]);
    }
}
