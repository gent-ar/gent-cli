use gent_types::{
    WorkspaceGitErrorCode as Code, WorkspaceGitGraphRef as Label, WorkspaceGitGraphRefKind as Kind,
    WorkspaceGitGraphRefs as Refs,
};

use crate::{
    graph_support::{History, check, commit, first, paged, read, row},
    support::Fixture,
};

fn branchy() -> Fixture {
    let fixture = Fixture::empty("branchy repo ñ");
    let mut history = History::default();
    let base = history.commit("refs/heads/main", &[], "base");
    let mut main = base;
    for round in 0..8 {
        let mut twos = Vec::new();
        for branch in 0..3 {
            let name = format!("r{round}b{branch}");
            let one = history.commit(
                &format!("refs/heads/{name}"),
                &[main],
                &format!("{name} one"),
            );
            twos.push(history.commit(
                &format!("refs/heads/{name}"),
                &[one],
                &format!("{name} two"),
            ));
        }
        main = history.commit("refs/heads/main", &[main], &format!("main {round}"));
        if round % 2 == 0 {
            main = history.commit(
                "refs/heads/main",
                &[main, twos[0], twos[1]],
                &format!("merge round {round}"),
            );
        }
    }
    history.import(&fixture.root);
    fixture
}

fn label(name: &str, kind: Kind) -> Label {
    Label {
        name: name.to_owned(),
        kind,
    }
}

#[test]
fn pages_concatenated_equal_one_big_page() {
    let fixture = branchy();
    let whole = first(&fixture.root, 1_000);
    assert!(whole.cursor.is_none());
    check(&whole.rows);
    for limit in [7, 50] {
        assert_eq!(
            paged(&fixture.root, limit, &Refs::default(), None),
            whole.rows,
            "pages of {limit}"
        );
    }
    let page = first(&fixture.root, 7);
    assert_eq!(page.rows.len(), 7);
    assert!(page.cursor.is_some());
}

#[test]
fn rows_carry_head_branch_remote_and_tag_labels_and_skip_tags_of_trees() {
    let fixture = Fixture::empty("labels");
    let base = commit(&fixture, "base");
    let tip = commit(&fixture, "tip");
    fixture.git(&["tag", "light", &base]);
    fixture.git(&["tag", "-a", "-m", "release", "v1.0", &tip]);
    let tree = fixture.git(&["rev-parse", "HEAD^{tree}"]);
    fixture.git(&["tag", "tree-tag", tree.trim()]);
    fixture.git(&["update-ref", "refs/remotes/origin/main", &base]);
    fixture.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    fixture.git(&["update-ref", "refs/stash-like/x", &base]);
    let rows = first(&fixture.root, 200).rows;
    assert_eq!(
        row(&rows, "tip").refs,
        [
            label("HEAD", Kind::Head),
            label("main", Kind::LocalBranch),
            label("v1.0", Kind::Tag)
        ]
    );
    assert_eq!(
        row(&rows, "base").refs,
        [
            label("origin/main", Kind::RemoteBranch),
            label("light", Kind::Tag)
        ]
    );
    fixture.git(&["switch", "--quiet", "--detach", &base]);
    let rows = first(&fixture.root, 200).rows;
    assert_eq!(row(&rows, "base").refs[0], label("HEAD", Kind::Head));
    assert_eq!(
        row(&rows, "tip").refs,
        [label("main", Kind::LocalBranch), label("v1.0", Kind::Tag)]
    );
}

#[test]
fn a_detached_head_off_every_branch_is_still_drawn() {
    let fixture = Fixture::empty("detached");
    commit(&fixture, "base");
    fixture.git(&["switch", "--quiet", "--detach"]);
    commit(&fixture, "detached work");
    let rows = first(&fixture.root, 200).rows;
    check(&rows);
    assert_eq!(
        row(&rows, "detached work").refs,
        [label("HEAD", Kind::Head)]
    );
}

#[test]
fn a_ref_filter_walks_only_the_named_refs_and_rejects_unknown_names() {
    let fixture = branchy();
    let rows = paged(&fixture.root, 5, &Refs::Names(vec!["r7b2".into()]), None);
    check(&rows);
    assert_eq!(rows[0].subject, "r7b2 two");
    assert!(rows.iter().all(|row| !row.subject.starts_with("r7b1")));
    let both = paged(
        &fixture.root,
        500,
        &Refs::Names(vec!["HEAD".into(), "refs/heads/r7b2".into()]),
        None,
    );
    check(&both);
    assert!(both.len() > rows.len());
    let failure = read(
        &fixture.root,
        10,
        None,
        Refs::Names(vec!["nope".into()]),
        None,
    )
    .err()
    .unwrap();
    assert_eq!(failure.code, Code::InvalidRequest);
}

#[test]
fn search_matches_message_author_and_hash_and_pages_like_one_big_page() {
    let fixture = branchy();
    let all = first(&fixture.root, 1_000).rows;
    let found = paged(&fixture.root, 2, &Refs::default(), Some("ROUND"));
    assert_eq!(
        found
            .iter()
            .map(|row| row.subject.as_str())
            .collect::<Vec<_>>(),
        [
            "merge round 6",
            "merge round 4",
            "merge round 2",
            "merge round 0"
        ]
    );
    assert!(
        found
            .iter()
            .all(|row| row.edges.is_empty() && row.lane == 0)
    );
    assert_eq!(
        paged(&fixture.root, 1_000, &Refs::default(), Some("round")),
        found
    );
    let target = row(&all, "r3b1 one");
    let by_hash = paged(
        &fixture.root,
        50,
        &Refs::default(),
        Some(&target.hash[..10]),
    );
    assert_eq!(by_hash.len(), 1);
    assert_eq!(by_hash[0].hash, target.hash);
    assert_eq!(
        paged(&fixture.root, 50, &Refs::default(), Some("gent@example")).len(),
        all.len()
    );
    fixture.git(&[
        "-c",
        "user.name=Zoë Body",
        "commit",
        "--quiet",
        "--allow-empty",
        "-m",
        "subject",
        "-m",
        "needle in the body",
    ]);
    let found = paged(&fixture.root, 50, &Refs::default(), Some("NEEDLE"));
    assert_eq!(found.len(), 1);
    assert_eq!(
        paged(&fixture.root, 50, &Refs::default(), Some("zoë")),
        found
    );
    assert!(paged(&fixture.root, 50, &Refs::default(), Some("absent text")).is_empty());
}

#[test]
fn a_cursor_fails_typed_once_refs_move_and_belongs_to_its_query() {
    let fixture = branchy();
    let page = first(&fixture.root, 5);
    let cursor = page.cursor.clone().unwrap();
    fixture.write("dirty.txt", "x");
    let again = first(&fixture.root, 5);
    assert_eq!(again.refs_version, page.refs_version);
    let searched = read(
        &fixture.root,
        5,
        Some(cursor.clone()),
        Refs::default(),
        Some("x"),
    )
    .err()
    .unwrap();
    assert_eq!(searched.code, Code::InvalidRequest);
    fixture.git(&["tag", "moved"]);
    let failure = read(&fixture.root, 5, Some(cursor), Refs::default(), None)
        .err()
        .unwrap();
    assert_eq!(failure.code, Code::GraphChanged);
    let moved = first(&fixture.root, 5);
    assert_ne!(moved.refs_version, page.refs_version);
    assert_eq!(
        gent_git::refs_version(&gent_git::Repository::require(&fixture.root).unwrap()).unwrap(),
        moved.refs_version
    );
    fixture.git(&["switch", "--quiet", "r0b0"]);
    assert_ne!(first(&fixture.root, 5).refs_version, moved.refs_version);
    let broken = read(
        &fixture.root,
        5,
        Some("g1.zz".into()),
        Refs::default(),
        None,
    )
    .err()
    .unwrap();
    assert_eq!(broken.code, Code::InvalidRequest);
}

#[test]
fn an_unborn_repository_has_an_empty_graph_and_an_unborn_branch_shows_the_others() {
    let fixture = Fixture::empty("unborn");
    let page = first(&fixture.root, 200);
    assert!(page.rows.is_empty() && page.cursor.is_none());
    commit(&fixture, "base");
    fixture.git(&["switch", "--quiet", "--orphan", "fresh"]);
    let rows = first(&fixture.root, 200).rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].refs, [label("main", Kind::LocalBranch)]);
}

#[test]
fn a_small_history_never_gets_a_commit_graph_file_written() {
    let fixture = branchy();
    first(&fixture.root, 50);
    std::thread::sleep(std::time::Duration::from_secs(2));
    let info = fixture.path(".git/objects/info");
    assert!(!info.join("commit-graph").exists());
    assert!(!info.join("commit-graphs").exists());
}
