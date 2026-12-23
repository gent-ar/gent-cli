use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gent_ports::PortError;

pub(crate) const TEXT_RUNTIME: Duration =
    crate::provider_launch_budget::launch_budget(Duration::from_secs(120));

#[derive(Clone, Debug, Default)]
pub(crate) struct Requester(Arc<AtomicBool>);

impl Requester {
    pub(crate) fn leave(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(crate) fn has_left(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TextOnlyRun {
    directory: PathBuf,
    requester: Requester,
}

impl TextOnlyRun {
    pub(crate) fn new(directory: &Path, requester: Requester) -> Self {
        Self {
            directory: directory.to_path_buf(),
            requester,
        }
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(crate) fn require_requester(&self) -> Result<(), PortError> {
        (!self.requester.has_left())
            .then_some(())
            .ok_or_else(|| PortError::Provider("the text is no longer wanted".into()))
    }
}
