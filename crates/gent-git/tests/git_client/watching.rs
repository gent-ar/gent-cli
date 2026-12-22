use std::path::Path;

use crate::support::Fixture;

fn changes(fixture: &Fixture, paths: &[&Path]) -> bool {
    let repository = gent_git::Repository::require(&fixture.root).unwrap();
    gent_git::changes_status(&repository, paths).unwrap()
}

#[test]
fn ignored_and_object_churn_never_counts_as_a_status_change() {
    let fixture = Fixture::committed("watch filter");
    fixture.write(".gitignore", "target/\n*.log\n");
    fixture.git(&["add", ".gitignore"]);
    fixture.git(&["commit", "--quiet", "-m", "ignore"]);
    let ignored = [fixture.path("target/debug/out.o"), fixture.path("run.log")];
    let ignored = ignored
        .iter()
        .map(|path| path.as_path())
        .collect::<Vec<_>>();
    assert!(!changes(&fixture, &ignored));
    let objects = fixture.path(".git/objects/ab/cdef");
    let lock = fixture.path(".git/index.lock");
    assert!(!changes(&fixture, &[&objects, &lock]));
    let tracked = fixture.path("README.md");
    assert!(changes(&fixture, &[ignored[0], &tracked]));
    let head = fixture.path(".git/HEAD");
    assert!(changes(&fixture, &[&head]));
    let fresh = fixture.path("caf\u{e9} new.txt");
    assert!(changes(&fixture, &[&fresh]));
}

#[test]
fn a_build_that_deletes_or_floods_an_ignored_directory_is_not_a_status_change() {
    let fixture = Fixture::committed("watch flood");
    fixture.write(".gitignore", "target/\n");
    fixture.git(&["add", ".gitignore"]);
    fixture.git(&["commit", "--quiet", "-m", "ignore"]);
    let deleted = [fixture.path("target"), fixture.path("target/debug/old.o")];
    let deleted = deleted
        .iter()
        .map(|path| path.as_path())
        .collect::<Vec<_>>();
    assert!(!changes(&fixture, &deleted));
    let flood = (0..6_000)
        .map(|index| fixture.path(&format!("target/debug/deps/unit-{index}.o")))
        .collect::<Vec<_>>();
    let mut repeated = flood.iter().map(|path| path.as_path()).collect::<Vec<_>>();
    repeated.extend(flood.iter().map(|path| path.as_path()));
    assert!(!changes(&fixture, &repeated));
    let tracked = fixture.path("README.md");
    repeated.push(&tracked);
    assert!(changes(&fixture, &repeated));
}
