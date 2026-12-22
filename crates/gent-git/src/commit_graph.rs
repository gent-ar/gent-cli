use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use crate::{repository::Repository, runner::git};

const LARGE_HISTORY: u32 = 5_000;
const RETRY_AFTER: Duration = Duration::from_secs(600);

static ATTEMPTS: OnceLock<Mutex<HashMap<PathBuf, Instant>>> = OnceLock::new();

pub fn prepare_graph(repository: &Repository) {
    if written(repository.common_dir()) {
        return;
    }
    {
        let mut attempts = ATTEMPTS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let key = repository.common_dir().to_path_buf();
        if attempts
            .get(&key)
            .is_some_and(|attempt| attempt.elapsed() < RETRY_AFTER)
        {
            return;
        }
        attempts.insert(key, Instant::now());
    }
    let root = repository.root().to_path_buf();
    std::thread::spawn(move || {
        if large(&root) && enabled(&root) {
            let _ = git(["commit-graph", "write", "--reachable", "--no-progress"]).run(&root);
        }
    });
}

fn written(common_dir: &Path) -> bool {
    let info = common_dir.join("objects").join("info");
    info.join("commit-graph").is_file()
        || info
            .join("commit-graphs")
            .join("commit-graph-chain")
            .is_file()
}

fn large(root: &Path) -> bool {
    git([
        "rev-list".to_owned(),
        "--all".to_owned(),
        "--count".to_owned(),
        format!("--max-count={LARGE_HISTORY}"),
    ])
    .run(root)
    .ok()
    .and_then(|output| output.text().ok()?.trim().parse::<u32>().ok())
    .is_some_and(|count| count >= LARGE_HISTORY)
}

fn enabled(root: &Path) -> bool {
    git(["config", "--type=bool", "--get", "core.commitGraph"])
        .run(root)
        .ok()
        .and_then(|output| output.text().ok().map(|text| text.trim() != "false"))
        .unwrap_or(true)
}
