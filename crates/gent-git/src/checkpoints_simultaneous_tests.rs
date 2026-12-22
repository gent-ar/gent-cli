use std::{collections::BTreeSet, fs, sync::Barrier, thread};

use super::{
    capture,
    tests::{git, repository},
};

const CAPTURES: usize = 12;
const FILES: usize = 60;
const ROUNDS: usize = 4;

#[test]
fn simultaneous_captures_of_one_object_store_all_succeed_with_the_same_tree() {
    let (_directory, root) = repository();
    let linked = tempfile::tempdir().unwrap();
    let linked = linked.path().join("linked");
    git(
        &root,
        &["worktree", "add", "--quiet", linked.to_str().unwrap()],
    );
    for round in 0..ROUNDS {
        for file in 0..FILES {
            for workspace in [&root, &linked] {
                fs::write(
                    workspace.join(format!("new-{file}.txt")),
                    format!("round {round} file {file}\n"),
                )
                .unwrap();
            }
        }
        let start = Barrier::new(CAPTURES);
        let trees: BTreeSet<String> = thread::scope(|scope| {
            let captures: Vec<_> = [&root, &linked]
                .into_iter()
                .cycle()
                .take(CAPTURES)
                .map(|workspace| {
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        capture(workspace).unwrap().unwrap().tree
                    })
                })
                .collect();
            captures
                .into_iter()
                .map(|capture| capture.join().unwrap())
                .collect()
        });
        assert_eq!(trees.len(), 1);
    }
}
