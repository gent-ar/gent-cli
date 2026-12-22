use std::sync::mpsc;
use std::time::Duration;

use super::{admit, remove, restore};

const SETTLE: Duration = Duration::from_millis(150);

#[test]
fn a_removal_waits_for_an_admission_under_it_and_holds_off_later_ones_until_it_ends() {
    let admission = admit("/occupancy-a/trees/feature/src");
    let (removed, on_removed) = mpsc::channel();
    let removing = std::thread::spawn(move || {
        let removal = remove(r"\occupancy-a\trees\feature\");
        removed.send(()).unwrap();
        std::thread::sleep(SETTLE);
        drop(removal);
    });
    assert!(on_removed.recv_timeout(SETTLE).is_err());
    drop(admission);
    on_removed.recv_timeout(Duration::from_secs(5)).unwrap();
    let (admitted, on_admitted) = mpsc::channel();
    let admitting = std::thread::spawn(move || {
        let _admission = admit("/occupancy-a/trees/feature");
        admitted.send(()).unwrap();
    });
    assert!(on_admitted.recv_timeout(SETTLE / 3).is_err());
    on_admitted.recv_timeout(Duration::from_secs(5)).unwrap();
    removing.join().unwrap();
    admitting.join().unwrap();
}

#[test]
fn claims_on_other_folders_never_wait() {
    let _admission = admit("/occupancy-b/trees/feature-2");
    let _removal = remove("/occupancy-b/trees/feature");
    let _main = admit("/occupancy-b/repository");
    let _other = remove("/occupancy-b/trees/other");
}

#[test]
fn a_restore_also_holds_off_conversations_running_above_its_folder() {
    let held = restore("/occupancy-c/repository/packages/app");
    let (admitted, on_admitted) = mpsc::channel();
    let admitting = std::thread::spawn(move || {
        let _admission = admit("/occupancy-c/repository");
        admitted.send(()).unwrap();
    });
    let _sibling = admit("/occupancy-c/repository/packages/other");
    assert!(on_admitted.recv_timeout(SETTLE).is_err());
    drop(held);
    on_admitted.recv_timeout(Duration::from_secs(5)).unwrap();
    admitting.join().unwrap();
}

#[test]
fn an_exclusion_that_is_still_waiting_never_blocks_a_second_admission() {
    let outer = admit("/occupancy-d/repository");
    let (granted, on_granted) = mpsc::channel();
    let restoring = std::thread::spawn(move || {
        let _held = restore("/occupancy-d/repository");
        granted.send(()).unwrap();
    });
    assert!(on_granted.recv_timeout(SETTLE).is_err());
    let (admitted, on_admitted) = mpsc::channel();
    let nested = std::thread::spawn(move || {
        drop(admit("/occupancy-d/repository"));
        admitted.send(()).unwrap();
    });
    on_admitted.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(outer);
    on_granted.recv_timeout(Duration::from_secs(5)).unwrap();
    restoring.join().unwrap();
    nested.join().unwrap();
}
