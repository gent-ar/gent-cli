use std::{
    path::Path,
    time::{Duration, Instant},
};

use gent_types::WorkspaceGitGraphRefs as Refs;

use crate::{
    graph_support::{History, first, read},
    support::run,
};

const COMMITS: u32 = 50_000;
const BRANCHES: u32 = 40;

fn generate(root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    run(root, &["init", "--quiet", "--initial-branch=main"]);
    let mut history = History::default();
    let mut main = history.commit("refs/heads/main", &[], "root");
    let mut tips = vec![None; BRANCHES as usize];
    let mut counts = vec![0_u32; BRANCHES as usize];
    for step in 2..=COMMITS {
        let branch = (step * 7_919) % (BRANCHES + 1);
        if branch == BRANCHES {
            main = history.commit("refs/heads/main", &[main], &format!("main {step}"));
        } else {
            let index = branch as usize;
            let base = tips[index].unwrap_or(main);
            if counts[index] >= 30 {
                main = history.commit(
                    "refs/heads/main",
                    &[main, base],
                    &format!("merge feature-{branch}"),
                );
                tips[index] = Some(main);
                counts[index] = 0;
            } else {
                let reference = format!("refs/heads/feature-{branch}");
                tips[index] = Some(history.commit(
                    &reference,
                    &[base],
                    &format!("feature-{branch} work {step}"),
                ));
                counts[index] += 1;
            }
        }
        if step % 1_000 == 0 {
            history.reset(&format!("refs/tags/v{step}"), main);
        }
    }
    for (branch, tip) in tips.iter().enumerate() {
        if let Some(tip) = tip {
            history.reset(&format!("refs/heads/feature-{branch}"), *tip);
            history.reset(&format!("refs/remotes/origin/feature-{branch}"), *tip);
        }
    }
    history.reset("refs/remotes/origin/main", main);
    history.import(root);
}

fn timed<T>(read: impl FnOnce() -> T) -> (T, Duration) {
    let started = Instant::now();
    let value = read();
    (value, started.elapsed())
}

fn measure(label: &str, root: &Path) -> Duration {
    let (page, first_page) = timed(|| first(root, 200));
    assert_eq!(page.rows.len(), 200);
    let (next, next_page) =
        timed(|| read(root, 200, page.cursor.clone(), Refs::default(), None).unwrap());
    assert_eq!(next.rows.len(), 200);
    let (_, search) = timed(|| {
        read(
            root,
            200,
            None,
            Refs::default(),
            Some("no commit says this"),
        )
        .unwrap()
    });
    println!(
        "graph timing {label}: first page {} ms, next page {} ms, full-history search {} ms",
        first_page.as_millis(),
        next_page.as_millis(),
        search.as_millis()
    );
    first_page.max(next_page)
}

fn budget() -> Duration {
    let start = (0..3)
        .map(|_| timed(|| run(Path::new("."), &["--version"])).1)
        .min()
        .unwrap();
    println!(
        "git process start on this machine: {} ms",
        start.as_millis()
    );
    Duration::from_secs(1) + start * 4
}

#[test]
#[ignore = "timing: run alone with --ignored --nocapture"]
fn a_fifty_thousand_commit_repository_pages_within_the_budget() {
    let directory = tempfile::tempdir().unwrap();
    let root = gent_git::native(directory.path()).join("large history");
    let ((), generated) = timed(|| generate(&root));
    println!(
        "generated {COMMITS} commits on {BRANCHES} branches in {} ms",
        generated.as_millis()
    );
    assert_eq!(
        run(&root, &["rev-list", "--all", "--count"]).trim(),
        COMMITS.to_string()
    );
    let cold = measure("generated, before the commit-graph file", &root);
    assert!(
        cold < Duration::from_secs(3),
        "a cold graph page took {cold:?}"
    );
    let chain = root.join(".git/objects/info/commit-graph");
    let waiting = Instant::now();
    while !chain.is_file() {
        assert!(
            waiting.elapsed() < Duration::from_secs(120),
            "the first graph read did not write the commit-graph file"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    println!(
        "commit-graph file written {} ms after the first read",
        waiting.elapsed().as_millis()
    );
    let warm = measure("generated, with the commit-graph file", &root);
    let budget = budget();
    assert!(warm < budget, "a graph page took {warm:?}, over {budget:?}");
}

#[test]
fn an_existing_repository_named_by_the_environment_is_timed() {
    let Ok(repository) = std::env::var("GENT_GIT_GRAPH_TIMING_REPOSITORY") else {
        return;
    };
    let budget = budget();
    for _ in 0..3 {
        let slowest = measure(&repository, Path::new(&repository));
        assert!(
            slowest < budget,
            "a graph page took {slowest:?}, over {budget:?}"
        );
    }
}
