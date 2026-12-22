use gent_types::{WORKSPACE_GIT_GRAPH_COLORS, WorkspaceGitGraphEdgeKind as Kind};

use crate::{
    graph_support::{check, commit, first, merge, row, width},
    support::Fixture,
};

fn merges(row: &gent_types::WorkspaceGitGraphRow) -> Vec<u32> {
    row.edges
        .iter()
        .filter(|edge| edge.kind == Kind::Merge)
        .map(|edge| edge.to)
        .collect()
}

#[test]
fn a_linear_history_is_one_lane_in_one_colour() {
    let fixture = Fixture::empty("linear");
    for message in ["one", "two", "three"] {
        commit(&fixture, message);
    }
    let rows = first(&fixture.root, 200).rows;
    check(&rows);
    assert_eq!(
        rows.iter()
            .map(|row| row.subject.as_str())
            .collect::<Vec<_>>(),
        ["three", "two", "one"]
    );
    assert!(rows.iter().all(|row| (row.lane, row.color) == (0, 0)));
    assert_eq!(row(&rows, "one").parents.len(), 0);
}

#[test]
fn a_fork_and_its_merge_draw_a_second_lane_between_them() {
    let fixture = Fixture::empty("fork merge");
    commit(&fixture, "base");
    fixture.git(&["switch", "--quiet", "-c", "feature"]);
    commit(&fixture, "feature work");
    fixture.git(&["switch", "--quiet", "main"]);
    commit(&fixture, "main work");
    merge(&fixture, &["feature"], "merge feature");
    let rows = first(&fixture.root, 200).rows;
    check(&rows);
    let merged = row(&rows, "merge feature");
    assert_eq!(merged.lane, 0);
    assert_eq!(merges(merged), [0, 1]);
    assert_eq!(row(&rows, "feature work").lane, 1);
    assert_ne!(row(&rows, "feature work").color, merged.color);
    let base = row(&rows, "base");
    assert_eq!(base.lane, 0);
    assert_eq!(
        base.edges
            .iter()
            .filter(|edge| edge.kind == Kind::Fork)
            .count(),
        2
    );
}

#[test]
fn an_octopus_merge_has_one_edge_per_parent() {
    let fixture = Fixture::empty("octopus");
    commit(&fixture, "base");
    for branch in ["a", "b", "c"] {
        fixture.git(&["switch", "--quiet", "-c", branch, "main"]);
        commit(&fixture, &format!("{branch} work"));
    }
    fixture.git(&["switch", "--quiet", "main"]);
    fixture.git(&["merge", "--quiet", "-m", "octopus", "a", "b", "c"]);
    let rows = first(&fixture.root, 200).rows;
    check(&rows);
    let octopus = row(&rows, "octopus");
    assert_eq!(octopus.parents.len(), 3);
    assert_eq!(merges(octopus), [0, 1, 2]);
}

#[test]
fn a_criss_cross_history_draws_both_merge_bases() {
    let fixture = Fixture::empty("criss cross");
    commit(&fixture, "base");
    fixture.git(&["branch", "other"]);
    commit(&fixture, "left");
    fixture.git(&["switch", "--quiet", "other"]);
    commit(&fixture, "right");
    fixture.git(&["branch", "right-tip"]);
    merge(&fixture, &["main"], "merge left into right");
    fixture.git(&["switch", "--quiet", "main"]);
    merge(&fixture, &["right-tip"], "merge right into left");
    let rows = first(&fixture.root, 200).rows;
    check(&rows);
    assert_eq!(rows.len(), 5);
    for subject in ["merge left into right", "merge right into left"] {
        assert_eq!(merges(row(&rows, subject)).len(), 2, "{subject}");
    }
}

#[test]
fn many_parallel_branches_each_get_a_lane_and_open_lanes_never_share_a_colour_early() {
    let fixture = Fixture::empty("parallel");
    commit(&fixture, "base");
    let branches = 20;
    for branch in 0..branches {
        fixture.git(&["switch", "--quiet", "-c", &format!("b{branch:02}"), "main"]);
        commit(&fixture, &format!("work {branch:02}"));
    }
    let rows = first(&fixture.root, 200).rows;
    check(&rows);
    assert_eq!(width(&rows), branches);
    let mut colors = rows
        .iter()
        .filter(|row| row.subject.starts_with("work"))
        .map(|row| row.color)
        .collect::<Vec<_>>();
    colors.truncate(WORKSPACE_GIT_GRAPH_COLORS as usize);
    colors.sort_unstable();
    colors.dedup();
    assert_eq!(colors.len(), WORKSPACE_GIT_GRAPH_COLORS as usize);
    assert!(
        rows.iter()
            .all(|row| row.color < WORKSPACE_GIT_GRAPH_COLORS)
    );
}

#[test]
fn root_and_orphan_commits_close_their_lanes() {
    let fixture = Fixture::empty("orphans");
    commit(&fixture, "main root");
    commit(&fixture, "main tip");
    fixture.git(&["switch", "--quiet", "--orphan", "pages"]);
    commit(&fixture, "pages root");
    commit(&fixture, "pages tip");
    let rows = first(&fixture.root, 200).rows;
    check(&rows);
    for root in ["main root", "pages root"] {
        let root = row(&rows, root);
        assert!(root.parents.is_empty());
        assert!(merges(root).is_empty());
    }
    for tip in ["main tip", "pages tip"] {
        assert!(
            row(&rows, tip)
                .edges
                .iter()
                .all(|edge| edge.kind != Kind::Fork || edge.to != row(&rows, tip).lane)
        );
    }
}

#[test]
fn a_lane_freed_by_a_merged_branch_is_reused_by_the_next_one() {
    let fixture = Fixture::empty("reuse");
    commit(&fixture, "base");
    for feature in 0..6 {
        let branch = format!("f{feature}");
        fixture.git(&["switch", "--quiet", "-c", &branch]);
        commit(&fixture, &format!("{branch} work"));
        fixture.git(&["switch", "--quiet", "main"]);
        commit(&fixture, &format!("main before {branch}"));
        merge(&fixture, &[&branch], &format!("merge {branch}"));
    }
    let rows = first(&fixture.root, 200).rows;
    check(&rows);
    assert_eq!(width(&rows), 2);
    for feature in 0..6 {
        assert_eq!(row(&rows, &format!("f{feature} work")).lane, 1);
    }
}
