use std::{
    process::Stdio,
    sync::OnceLock,
    time::{Duration, Instant},
};

use gent_protocol::model_catalog::{LocalModelFit, LocalModelFitLevel};

use super::ModelMemory;

const GPU_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const MEBIBYTE: u64 = 1024 * 1024;
const GIBIBYTE: u64 = 1024 * MEBIBYTE;
const SYSTEM_RESERVE_BYTES: u64 = 4 * GIBIBYTE;
const GPU_RESERVE_BYTES: u64 = GIBIBYTE;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HostMemory {
    pub(crate) memory_bytes: u64,
    pub(crate) gpu_memory_bytes: Option<u64>,
}

static HOST: OnceLock<HostMemory> = OnceLock::new();

impl HostMemory {
    pub(crate) fn detected() -> Self {
        *HOST.get_or_init(|| Self {
            memory_bytes: installed_memory(),
            gpu_memory_bytes: gpu_memory(),
        })
    }

    pub(crate) fn detect_in_background() {
        std::thread::spawn(Self::detected);
    }

    pub(crate) fn fit(
        self,
        memory: ModelMemory,
        download_bytes: u64,
        info: Option<String>,
    ) -> LocalModelFit {
        let capacity = self
            .memory_bytes
            .saturating_sub(SYSTEM_RESERVE_BYTES)
            .saturating_add(
                self.gpu_memory_bytes
                    .map_or(0, |gpu| gpu.saturating_sub(GPU_RESERVE_BYTES)),
            );
        let level = if capacity < memory.minimum_bytes {
            LocalModelFitLevel::Insufficient
        } else if capacity < memory.recommended_bytes {
            LocalModelFitLevel::Tight
        } else {
            LocalModelFitLevel::Good
        };
        LocalModelFit {
            level,
            min_memory_bytes: memory.minimum_bytes,
            recommended_memory_bytes: memory.recommended_bytes,
            host_memory_bytes: self.memory_bytes,
            host_gpu_memory_bytes: self.gpu_memory_bytes,
            download_bytes,
            info,
        }
    }
}

fn installed_memory() -> u64 {
    let refresh = sysinfo::RefreshKind::nothing()
        .with_memory(sysinfo::MemoryRefreshKind::nothing().with_ram());
    sysinfo::System::new_with_specifics(refresh).total_memory()
}

fn gpu_memory() -> Option<u64> {
    if cfg!(target_os = "macos") {
        return None;
    }
    nvidia_memory().or_else(amd_memory)
}

fn nvidia_memory() -> Option<u64> {
    let mut command = gent_types::hidden_command("nvidia-smi");
    command
        .args(["--query-gpu=memory.total", "--format=csv,noheader,nounits"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    let started = Instant::now();
    while child.try_wait().ok()?.is_none() {
        if started.elapsed() > GPU_PROBE_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let output = child.wait_with_output().ok()?;
    output
        .status
        .success()
        .then(|| total_mebibytes(&String::from_utf8_lossy(&output.stdout)))
        .flatten()
}

fn total_mebibytes(listing: &str) -> Option<u64> {
    listing
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| line.parse::<u64>().ok())
        .sum::<Option<u64>>()
        .filter(|total| *total > 0)
        .map(|total| total.saturating_mul(MEBIBYTE))
}

fn amd_memory() -> Option<u64> {
    let cards = std::fs::read_dir("/sys/class/drm").ok()?;
    cards
        .filter_map(Result::ok)
        .filter_map(|card| {
            std::fs::read_to_string(card.path().join("device/mem_info_vram_total")).ok()
        })
        .filter_map(|bytes| bytes.trim().parse::<u64>().ok())
        .reduce(u64::saturating_add)
        .filter(|total| *total > 0)
}

#[cfg(test)]
#[path = "local_model_fit_tests.rs"]
mod tests;
