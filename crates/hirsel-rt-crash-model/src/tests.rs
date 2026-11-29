use crate::crash::{FileSystem, Op, run_until_restart};

#[test]
fn every_cut_loses_only_unsynced_bytes_and_names() {
    let ops = [
        Op::Create("a"),
        Op::Write("a", b"x"),
        Op::Sync("a"),
        Op::Rename("a", "b"),
        Op::SyncDir,
    ];
    let mut seen = 0;
    for cut in FileSystem::cuts(ops.len()) {
        let fs = run_until_restart(&ops, cut);
        match cut {
            0..=3 => assert_eq!(fs.read("a"), None),
            4 => assert_eq!(fs.read("a"), None),
            5 => assert_eq!(fs.read("b"), Some(&b"x"[..])),
            _ => unreachable!(),
        }
        seen += 1;
    }
    assert_eq!(seen, ops.len() + 1);
}

#[test]
fn a_second_run_is_deterministic_and_does_not_reuse_inodes() {
    let ops = [
        Op::Create("a"),
        Op::Write("a", b"x"),
        Op::Sync("a"),
        Op::SyncDir,
    ];
    let first = run_until_restart(&ops, ops.len()).snapshot();
    let second = run_until_restart(&ops, ops.len()).snapshot();
    assert_eq!(first, second);
    assert_eq!(first.data.len(), 1);
}

#[test]
fn append_survives_only_after_file_sync() {
    let ops = [
        Op::Create("a"),
        Op::Write("a", b"x"),
        Op::Sync("a"),
        Op::SyncDir,
        Op::Append("a", b"y"),
        Op::Sync("a"),
    ];
    assert_eq!(run_until_restart(&ops, 5).read("a"), Some(&b"x"[..]));
    assert_eq!(run_until_restart(&ops, 6).read("a"), Some(&b"xy"[..]));
}

#[test]
fn rename_overwrite_and_remove_survive_only_after_directory_sync() {
    let rename = [
        Op::Create("a"),
        Op::Write("a", b"a"),
        Op::Sync("a"),
        Op::Create("b"),
        Op::Write("b", b"b"),
        Op::Sync("b"),
        Op::SyncDir,
        Op::Rename("a", "b"),
        Op::SyncDir,
    ];
    assert_eq!(run_until_restart(&rename, 8).read("b"), Some(&b"b"[..]));
    assert_eq!(run_until_restart(&rename, 9).read("b"), Some(&b"a"[..]));

    let remove = [
        Op::Create("a"),
        Op::Write("a", b"a"),
        Op::Sync("a"),
        Op::SyncDir,
        Op::Remove("a"),
        Op::SyncDir,
    ];
    assert_eq!(run_until_restart(&remove, 5).read("a"), Some(&b"a"[..]));
    assert_eq!(run_until_restart(&remove, 6).read("a"), None);
}

use crate::lock_spool::{LockResult, Provider};

#[test]
fn two_runs_share_one_lock_and_one_deterministic_spool() {
    let mut provider = Provider::default();
    assert_eq!(provider.try_lock(1, "store"), LockResult::Acquired);
    assert_eq!(provider.try_lock(2, "store"), LockResult::Held);
    provider.unlock(1, "store");
    assert_eq!(provider.try_lock(2, "store"), LockResult::Acquired);

    provider.append(1, "reply", 0, b"one");
    provider.append(2, "reply", 0, b"two");
    assert_eq!(provider.pending("reply"), 2);
    assert_eq!(provider.receive("reply").unwrap().bytes, b"one");
    assert_eq!(provider.receive("reply").unwrap().bytes, b"two");
    assert_eq!(provider.receive("reply"), None);
}

#[test]
#[should_panic(expected = "spool positions must be consecutive")]
fn spool_rejects_a_position_gap() {
    let mut provider = Provider::default();
    provider.append(1, "reply", 1, b"gap");
}
