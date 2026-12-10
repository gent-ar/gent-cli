use gent_protocol::model_catalog::LocalModelFitLevel;

use super::{HostMemory, total_mebibytes};
use crate::local_model_catalog::ModelMemory;

const GIB: u64 = 1024 * 1024 * 1024;

fn level(memory_gib: u64, gpu_gib: Option<u64>) -> LocalModelFitLevel {
    HostMemory {
        memory_bytes: memory_gib * GIB,
        gpu_memory_bytes: gpu_gib.map(|gib| gib * GIB),
    }
    .fit(
        ModelMemory {
            minimum_bytes: 10 * GIB,
            recommended_bytes: 16 * GIB,
        },
        6 * GIB,
        None,
    )
    .level
}

#[test]
fn levels_leave_room_for_the_system_and_the_display_before_counting_memory() {
    assert_eq!(level(12, None), LocalModelFitLevel::Insufficient);
    assert_eq!(level(8, Some(7)), LocalModelFitLevel::Tight);
    assert_eq!(level(16, None), LocalModelFitLevel::Tight);
    assert_eq!(level(20, None), LocalModelFitLevel::Good);
    assert_eq!(level(12, Some(9)), LocalModelFitLevel::Good);
}

#[test]
fn qwen4_q2_k_is_tight_on_a_32_gb_computer_with_a_10_gb_gpu() {
    let catalog = crate::local_model_catalog::LocalModelCatalog::shipped().unwrap();
    let host = HostMemory {
        memory_bytes: 34_198_867_968,
        gpu_memory_bytes: Some(10 * GIB),
    };
    let level = |id: &str| host.fit(catalog.model(id).unwrap().memory, 0, None).level;
    assert_eq!(level("qwen4-35b-a3b-q2-k"), LocalModelFitLevel::Tight);
    assert_eq!(level("qwen4-35b-a3b-q4-k-m"), LocalModelFitLevel::Tight);
    assert_eq!(level("qwen3-6-35b-a3b-q4-k-m"), LocalModelFitLevel::Good);
}

#[test]
fn fit_reports_the_requirements_host_and_download_it_was_judged_on() {
    let fit = HostMemory {
        memory_bytes: 32 * GIB,
        gpu_memory_bytes: None,
    }
    .fit(
        ModelMemory {
            minimum_bytes: 2,
            recommended_bytes: 3,
        },
        7,
        Some("Quick replies.".into()),
    );
    assert_eq!(
        (
            fit.min_memory_bytes,
            fit.recommended_memory_bytes,
            fit.host_memory_bytes,
            fit.host_gpu_memory_bytes,
            fit.download_bytes,
            fit.info.as_deref()
        ),
        (2, 3, 32 * GIB, None, 7, Some("Quick replies."))
    );
}

#[test]
fn gpu_listing_sums_every_reported_card_and_rejects_garbage() {
    assert_eq!(total_mebibytes("10240\n8192\n"), Some(18_432 * 1024 * 1024));
    assert_eq!(total_mebibytes("[N/A]\n"), None);
    assert_eq!(total_mebibytes(""), None);
}

#[test]
fn host_detection_is_cached_and_reports_installed_memory() {
    let first = HostMemory::detected();
    assert!(first.memory_bytes > 0);
    assert_eq!(HostMemory::detected(), first);
}
