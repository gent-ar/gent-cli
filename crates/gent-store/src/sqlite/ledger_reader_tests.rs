use std::{sync::mpsc, time::Duration};

use gent_ports::{Ledger, LedgerError, RunRecord};

use crate::SqliteLedger;

const ANSWER_WINDOW: Duration = Duration::from_secs(10);

fn run(id: &str) -> RunRecord {
    RunRecord {
        run_id: id.into(),
        parent_run_id: None,
        provider: "codex".into(),
    }
}

fn on_disk() -> (tempfile::TempDir, SqliteLedger) {
    let root = tempfile::tempdir().unwrap();
    let ledger = SqliteLedger::open(root.path().join("gent.db")).unwrap();
    (root, ledger)
}

#[test]
fn reads_and_writes_are_answered_while_a_slow_read_is_in_progress() {
    let (_root, ledger) = on_disk();
    ledger.create_run(&run("before")).unwrap();
    let snapshot = ledger.read().unwrap();
    let mut slow = snapshot
        .prepare("WITH RECURSIVE step(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM step WHERE n < 3) SELECT n, (SELECT COUNT(*) FROM runs WHERE n > 0) FROM step")
        .unwrap();
    let mut rows = slow.query([]).unwrap();
    assert_eq!(rows.next().unwrap().unwrap().get::<_, u64>(1).unwrap(), 1);

    let client = ledger.clone();
    let (send, answers) = mpsc::channel();
    let request = std::thread::spawn(move || {
        send.send(client.find_run("before").map(|found| found.is_some()))
            .unwrap();
        client.create_run(&run("during")).unwrap();
        send.send(client.find_run("during").map(|found| found.is_some()))
            .unwrap();
    });
    assert!(answers.recv_timeout(ANSWER_WINDOW).unwrap().unwrap());
    assert!(answers.recv_timeout(ANSWER_WINDOW).unwrap().unwrap());
    request.join().unwrap();

    while let Some(row) = rows.next().unwrap() {
        assert_eq!(row.get::<_, u64>(1).unwrap(), 1);
    }
    drop(rows);
    drop(slow);
    drop(snapshot);
    assert!(ledger.find_run("during").unwrap().is_some());
}

#[test]
fn every_thread_reads_a_write_once_it_has_returned() {
    let (_root, ledger) = on_disk();
    let reader = ledger.clone();
    let (written, to_check) = mpsc::channel::<String>();
    let checking = std::thread::spawn(move || {
        for id in to_check {
            assert!(reader.find_run(&id).unwrap().is_some(), "{id}");
        }
    });
    for index in 0..300 {
        let id = format!("run-{index}");
        ledger.create_run(&run(&id)).unwrap();
        assert!(ledger.find_run(&id).unwrap().is_some());
        written.send(id).unwrap();
    }
    drop(written);
    checking.join().unwrap();
}

#[test]
fn a_read_never_sees_part_of_a_transaction() {
    let (_root, ledger) = on_disk();
    let mut writer = ledger.lock().unwrap();
    let transaction = writer.transaction().unwrap();
    transaction
        .execute(
            "INSERT INTO runs (run_id, provider) VALUES ('uncommitted', 'codex')",
            [],
        )
        .unwrap();
    assert!(ledger.find_run("uncommitted").unwrap().is_none());
    transaction.commit().unwrap();
    assert!(ledger.find_run("uncommitted").unwrap().is_some());
}

#[test]
fn a_snapshot_refuses_writes_and_leaves_the_ledger_writable() {
    let (_root, disk) = on_disk();
    for ledger in [disk, SqliteLedger::in_memory().unwrap()] {
        assert!(
            ledger
                .read()
                .unwrap()
                .execute(
                    "INSERT INTO runs (run_id, provider) VALUES ('r', 'codex')",
                    []
                )
                .is_err()
        );
        ledger.create_run(&run("r")).unwrap();
        assert!(ledger.find_run("r").unwrap().is_some());
    }
}

#[test]
fn many_concurrent_reads_each_get_a_connection_and_only_a_few_stay_open() {
    let (_root, ledger) = on_disk();
    let snapshots = (0..super::IDLE_READERS * 3)
        .map(|_| ledger.read())
        .collect::<Result<Vec<_>, LedgerError>>()
        .unwrap();
    for snapshot in &snapshots {
        snapshot
            .query_row("SELECT COUNT(*) FROM runs", [], |row| row.get::<_, u64>(0))
            .unwrap();
    }
    drop(snapshots);
    assert_eq!(
        ledger.readers.as_ref().unwrap().idle().len(),
        super::IDLE_READERS
    );
}

#[test]
fn a_read_is_answered_by_the_writer_when_no_reader_can_be_opened() {
    let (root, mut ledger) = on_disk();
    ledger.create_run(&run("r")).unwrap();
    let missing = root.path().join("missing").join("gent.db");
    ledger.readers = Some(super::ReaderPool(std::sync::Arc::new(super::Readers {
        log: missing.clone(),
        path: missing,
        idle: std::sync::Mutex::new(Vec::new()),
        checkpoints: super::LogCheckpoints::start(&root.path().join("gent.db")).unwrap(),
    })));
    assert!(ledger.find_run("r").unwrap().is_some());
    ledger.create_run(&run("after")).unwrap();
    assert!(ledger.find_run("after").unwrap().is_some());
}

#[test]
fn a_write_waits_only_briefly_for_a_long_read_once_the_log_is_full() {
    let (root, ledger) = on_disk();
    let long = ledger.read().unwrap();
    touch(&long);
    while log_size(&root) <= super::LOG_LIMIT {
        write_a_megabyte(&ledger);
    }
    let started = std::time::Instant::now();
    ledger.create_run(&run("during")).unwrap();
    assert!(started.elapsed() < super::super::connection::WRITE_TIMEOUT);
    drop(long);
    ledger.create_run(&run("after")).unwrap();
    assert!(log_size(&root) < super::LOG_LIMIT);
}

#[test]
fn the_log_is_copied_into_the_database_apart_from_the_writes() {
    let (root, ledger) = on_disk();
    let database = || {
        std::fs::metadata(root.path().join("gent.db"))
            .unwrap()
            .len()
    };
    let before = database();
    ledger
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TABLE bulk (body BLOB); INSERT INTO bulk VALUES (randomblob(5000000));",
        )
        .unwrap();
    assert_eq!(database(), before);
    for index in 0..super::log_checkpoints::WRITES_PER_CHECKPOINT {
        ledger.create_run(&run(&format!("run-{index}"))).unwrap();
    }
    let started = std::time::Instant::now();
    while database() < 5_000_000 {
        assert!(started.elapsed() < ANSWER_WINDOW);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn write_a_megabyte(ledger: &SqliteLedger) {
    ledger
        .lock()
        .unwrap()
        .execute_batch("CREATE TABLE IF NOT EXISTS bulk (body BLOB); DELETE FROM bulk; INSERT INTO bulk VALUES (randomblob(1000000));")
        .unwrap();
}

fn touch(snapshot: &super::LedgerSnapshot<'_>) {
    snapshot
        .query_row("SELECT COUNT(*) FROM runs", [], |row| row.get::<_, u64>(0))
        .unwrap();
}

fn log_size(root: &tempfile::TempDir) -> u64 {
    std::fs::metadata(root.path().join("gent.db-wal"))
        .unwrap()
        .len()
}

#[test]
fn reads_that_always_overlap_do_not_make_the_write_ahead_log_grow_without_limit() {
    let (root, ledger) = on_disk();
    let reader = ledger.clone();
    let (stop, stopped) = mpsc::channel::<()>();
    let reading = std::thread::spawn(move || {
        let mut current = reader.read().unwrap();
        touch(&current);
        while stopped.try_recv() == Err(mpsc::TryRecvError::Empty) {
            std::thread::sleep(Duration::from_millis(5));
            let next = reader.read().unwrap();
            touch(&next);
            current = next;
        }
        touch(&current);
    });
    let mut largest = 0;
    for _ in 0..60 {
        write_a_megabyte(&ledger);
        largest = largest.max(log_size(&root));
    }
    drop(stop);
    reading.join().unwrap();
    assert!(largest <= super::LOG_LIMIT + 3_000_000, "{largest}");
}

#[test]
fn the_write_ahead_log_is_reused_once_a_long_read_ends() {
    let (root, ledger) = on_disk();
    let long = ledger.read().unwrap();
    touch(&long);
    for _ in 0..6 {
        write_a_megabyte(&ledger);
    }
    drop(long);
    let held = log_size(&root);
    for _ in 0..60 {
        write_a_megabyte(&ledger);
    }
    assert!(log_size(&root) <= held + 3_000_000);
}
