#[test]
fn steer_selection_skips_outstanding_and_uncertain_but_cancel_keeps_them() {
    let queue = ["A", "B", "C", "uncertain"]
        .into_iter()
        .enumerate()
        .map(|(cursor, message)| crate::prompt_queue::QueuedPrompt {
            message_id: message.into(),
            run_id: "run".into(),
            turn_id: format!("turn-{message}"),
            cursor: cursor as u64,
            delivery_unconfirmed: message == "uncertain",
            steer_receipt_id: (message == "B").then(|| "outstanding".into()),
        })
        .collect::<Vec<_>>();
    assert_eq!(super::select_ids(queue.clone(), true).unwrap(), ["A", "C"]);
    assert_eq!(
        super::select_ids(queue, false).unwrap(),
        ["A", "B", "C", "uncertain"]
    );
}
