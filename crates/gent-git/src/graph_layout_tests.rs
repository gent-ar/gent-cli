use gent_types::{
    WORKSPACE_GIT_GRAPH_COLORS, WorkspaceGitGraphEdge as Edge, WorkspaceGitGraphEdgeKind as Kind,
};

use super::{Layout, Placement};

fn lay(commits: &[(&str, &[&str])]) -> Vec<Placement> {
    let mut layout = Layout::default();
    let placements = commits
        .iter()
        .map(|(hash, parents)| {
            let parents = parents
                .iter()
                .map(|&parent| parent.to_owned())
                .collect::<Vec<_>>();
            layout.place(hash, &parents)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        layout,
        Layout {
            lanes: Vec::new(),
            turn: layout.turn
        },
        "every lane closes at the roots"
    );
    placements
}

const fn straight(lane: u32, color: u32) -> Edge {
    Edge {
        from: lane,
        to: lane,
        kind: Kind::Straight,
        color,
    }
}

const fn fork(from: u32, to: u32, color: u32) -> Edge {
    Edge {
        from,
        to,
        kind: Kind::Fork,
        color,
    }
}

const fn merge(from: u32, to: u32, color: u32) -> Edge {
    Edge {
        from,
        to,
        kind: Kind::Merge,
        color,
    }
}

fn at(placement: &Placement) -> (u32, u32) {
    (placement.lane, placement.color)
}

#[test]
fn a_linear_history_stays_in_one_lane_and_colour() {
    let rows = lay(&[("c", &["b"]), ("b", &["a"]), ("a", &[])]);
    assert_eq!(
        rows.iter().map(at).collect::<Vec<_>>(),
        [(0, 0), (0, 0), (0, 0)]
    );
    assert_eq!(rows[0].edges, [merge(0, 0, 0)]);
    assert_eq!(rows[1].edges, [fork(0, 0, 0), merge(0, 0, 0)]);
    assert_eq!(rows[2].edges, [fork(0, 0, 0)]);
}

#[test]
fn a_merge_opens_a_lane_for_the_second_parent_and_joins_it_at_the_fork_point() {
    let rows = lay(&[("m", &["a", "b"]), ("a", &["r"]), ("b", &["r"]), ("r", &[])]);
    assert_eq!(
        rows.iter().map(at).collect::<Vec<_>>(),
        [(0, 0), (0, 0), (1, 1), (0, 0)]
    );
    assert_eq!(rows[0].edges, [merge(0, 0, 0), merge(0, 1, 1)]);
    assert_eq!(
        rows[1].edges,
        [straight(1, 1), fork(0, 0, 0), merge(0, 0, 0)]
    );
    assert_eq!(
        rows[2].edges,
        [straight(0, 0), fork(1, 1, 1), merge(1, 1, 1)]
    );
    assert_eq!(rows[3].edges, [fork(0, 0, 0), fork(1, 0, 1)]);
}

#[test]
fn two_branches_from_one_commit_converge_on_it() {
    let rows = lay(&[("x", &["x1"]), ("y", &["r"]), ("x1", &["r"]), ("r", &[])]);
    assert_eq!(
        rows.iter().map(at).collect::<Vec<_>>(),
        [(0, 0), (1, 1), (0, 0), (0, 0)]
    );
    assert_eq!(rows[1].edges, [straight(0, 0), merge(1, 1, 1)]);
    assert_eq!(
        rows[2].edges,
        [straight(1, 1), fork(0, 0, 0), merge(0, 0, 0)]
    );
    assert_eq!(rows[3].edges, [fork(0, 0, 0), fork(1, 0, 1)]);
}

#[test]
fn an_octopus_merge_opens_one_lane_per_extra_parent() {
    let rows = lay(&[
        ("o", &["a", "b", "c"]),
        ("a", &["r"]),
        ("b", &["r"]),
        ("c", &["r"]),
        ("r", &[]),
    ]);
    assert_eq!(
        rows[0].edges,
        [merge(0, 0, 0), merge(0, 1, 1), merge(0, 2, 2)]
    );
    assert_eq!(
        rows.iter().map(at).collect::<Vec<_>>(),
        [(0, 0), (0, 0), (1, 1), (2, 2), (0, 0)]
    );
    assert_eq!(
        rows[2].edges,
        [
            straight(0, 0),
            straight(2, 2),
            fork(1, 1, 1),
            merge(1, 1, 1)
        ]
    );
    assert_eq!(
        rows[3].edges,
        [
            straight(0, 0),
            straight(1, 1),
            fork(2, 2, 2),
            merge(2, 2, 2)
        ]
    );
    assert_eq!(rows[4].edges, [fork(0, 0, 0), fork(1, 0, 1), fork(2, 0, 2)]);
}

#[test]
fn a_criss_cross_merge_keeps_both_lanes_until_the_shared_base() {
    let rows = lay(&[
        ("m1", &["a", "b"]),
        ("m2", &["b", "a"]),
        ("a", &["r"]),
        ("b", &["r"]),
        ("r", &[]),
    ]);
    assert_eq!(
        rows.iter().map(at).collect::<Vec<_>>(),
        [(0, 0), (2, 2), (0, 0), (1, 1), (0, 0)]
    );
    assert_eq!(
        rows[1].edges,
        [
            straight(0, 0),
            straight(1, 1),
            merge(2, 2, 2),
            merge(2, 0, 0)
        ]
    );
    assert_eq!(
        rows[3].edges,
        [straight(0, 0), fork(1, 1, 1), fork(2, 1, 2), merge(1, 1, 1)]
    );
}

#[test]
fn a_second_parent_already_awaited_joins_its_lane() {
    let rows = lay(&[("t", &["a"]), ("m", &["c", "a"]), ("c", &["a"]), ("a", &[])]);
    assert_eq!(
        rows[1].edges,
        [straight(0, 0), merge(1, 1, 1), merge(1, 0, 0)]
    );
}

#[test]
fn a_freed_lane_and_its_colour_are_reused_by_the_next_branch() {
    let rows = lay(&[
        ("a", &["b"]),
        ("x", &["y"]),
        ("m", &["n"]),
        ("y", &[]),
        ("t", &["u"]),
        ("u", &[]),
        ("n", &[]),
        ("b", &[]),
    ]);
    assert_eq!(at(&rows[3]), (1, 1));
    assert_eq!(
        rows[3].edges,
        [straight(0, 0), straight(2, 2), fork(1, 1, 1)]
    );
    assert_eq!(at(&rows[4]), (1, 1));
    assert_eq!(
        rows[4].edges,
        [straight(0, 0), straight(2, 2), merge(1, 1, 1)]
    );
}

#[test]
fn duplicate_parents_draw_one_edge() {
    let rows = lay(&[("m", &["a", "a"]), ("a", &[])]);
    assert_eq!(rows[0].edges, [merge(0, 0, 0)]);
}

#[test]
fn colours_cycle_once_every_colour_is_held() {
    let tips = (0..=WORKSPACE_GIT_GRAPH_COLORS + 1)
        .map(|tip| (format!("t{tip}"), vec![format!("r{tip}")]))
        .collect::<Vec<_>>();
    let mut layout = Layout::default();
    let colors = tips
        .iter()
        .map(|(hash, parents)| layout.place(hash, parents).color)
        .collect::<Vec<_>>();
    let palette = (0..WORKSPACE_GIT_GRAPH_COLORS).collect::<Vec<_>>();
    assert_eq!(colors[..palette.len()], palette[..]);
    assert_eq!(colors[palette.len()..], [0, 1]);
}
