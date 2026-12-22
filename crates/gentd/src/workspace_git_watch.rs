use std::path::PathBuf;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc::UnboundedSender;

pub(super) struct DirectoryWatch {
    events: UnboundedSender<Vec<PathBuf>>,
    watcher: Option<RecommendedWatcher>,
    watched: Vec<PathBuf>,
}

impl std::fmt::Debug for DirectoryWatch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DirectoryWatch")
            .field("watched", &self.watched)
            .finish_non_exhaustive()
    }
}

impl DirectoryWatch {
    pub(super) const fn new(events: UnboundedSender<Vec<PathBuf>>) -> Self {
        Self {
            events,
            watcher: None,
            watched: Vec::new(),
        }
    }

    pub(super) fn track(&mut self, directories: Vec<PathBuf>) -> bool {
        if directories == self.watched {
            return false;
        }
        self.watcher = None;
        let events = self.events.clone();
        let watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
            if let Ok(event) = result
                && !matches!(event.kind, EventKind::Access(_))
            {
                let _ = events.send(event.paths);
            }
        });
        if let Ok(mut watcher) = watcher {
            for directory in &directories {
                let _ = watcher.watch(directory, RecursiveMode::Recursive);
            }
            self.watcher = Some(watcher);
        }
        self.watched = directories;
        true
    }
}
