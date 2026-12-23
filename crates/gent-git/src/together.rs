pub(crate) fn together<A, B: Send>(
    first: impl FnOnce() -> A,
    second: impl FnOnce() -> B + Send,
) -> (A, B) {
    std::thread::scope(|scope| {
        let second = scope.spawn(second);
        let first = first();
        let second = second
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        (first, second)
    })
}

pub(crate) const AT_ONCE: usize = 8;

pub(crate) fn each<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let work = &work;
    items
        .chunks(AT_ONCE)
        .flat_map(|chunk| {
            std::thread::scope(|scope| {
                chunk
                    .iter()
                    .map(|item| scope.spawn(move || work(item)))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|running| {
                        running
                            .join()
                            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect()
}
