use super::roots::{RL9_UNITS, rl9_record_with, rl9_streams};
use super::variants::{RL9_KEY_SURVIVOR, RL9_VARIANTS};
use hirsel_core_driver::Backend;
use hirsel_driver_fixtures::recording::{u4_patched, u4_replay, unit_streams};
use std::path::Path;

// Helper-end survivors and the counted releases whose `refund` takes replay
// derives each refund from (docs/recording.md, "Charges released by a
// run-wide count"). Included from recording_units_native.rs.

/// A sealed `Secret` and a `share` of it: the root keeps one holder and hands
/// the other to a helper in its entry. In `RL9_SECRET_HELPER_LAST` the root
/// drops its holder before it lets the helper drop the last, so the helper's
/// drop posts both refunds to the root; in `RL9_SECRET_ROOT_LAST` the helper
/// drops first and the root's own drop is the last.
const RL9_SECRET_HELPER_LAST: &str = r#"
fn keeper(take input: (Secret, Client[Client[u64]])) -> u64 waits {
    let (take k, take hello) = take input
    let (back, back_in): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.send(hello, take back))
    let go = result.unwrap(conn.receive(back_in))
    drop(take k)
    go
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let mut b: Bytes = list.with_capacity(1)
    list.push(mut b, 5)
    let s = result.unwrap(secret.seal(take b, "mac"))
    let t = secret.share(s)
    let (hello, hello_in): (Client[Client[u64]], Inbox[Client[u64]]) = result.unwrap(conn.new(1, bytes 0))
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, (take t, take hello), keeper))
    let back = result.unwrap(conn.receive(hello_in))
    drop(take s)
    result.unwrap(conn.send(back, 7))
    if result.unwrap(task.join(take h)) != 7 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "secret"))
    Ok(())
}
"#;

const RL9_SECRET_ROOT_LAST: &str = r#"
fn keeper(take k: Secret) -> u64 {
    drop(take k)
    7
}

fn mid(take tasks: Tasks) -> u64 waits {
    let mut b: Bytes = list.with_capacity(1)
    list.push(mut b, 5)
    let s = result.unwrap(secret.seal(take b, "mac"))
    let t = secret.share(s)
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, take t, keeper))
    let got = result.unwrap(task.join(take h))
    drop(take s)
    got
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 262144, tasks, mid))
    if result.unwrap(task.join(take h)) != 7 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "secret"))
    Ok(())
}
"#;

/// A helper seals a `Secret` and returns it: the middle unit keeps the seal's
/// charge as the helper's survivor (kind 7), so it pays it from then on, and
/// its own drop of the last holder is where its stream refunds it. A replay
/// of the middle unit alone must release the survivor at that `refund` take,
/// or the middle unit's limit still holds it at its `END`.
const RL9_SECRET_RETURNED: &str = r#"
fn maker(take n: u64) -> Secret {
    let mut b: Bytes = list.with_capacity(1)
    list.push(mut b, 5)
    result.unwrap(secret.seal(take b, "mac"))
}

fn mid(take tasks: Tasks) -> u64 waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, 7, maker))
    let s = result.unwrap(task.join(take h))
    drop(take s)
    7
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 262144, tasks, mid))
    if result.unwrap(task.join(take h)) != 7 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "secret"))
    Ok(())
}
"#;

/// A helper agrees with a fresh share while the middle unit holds an older
/// one, so the helper's registry entry (48 bytes, TLS-8) outlives its `END`
/// as a survivor (kind 4) the middle unit pays. The middle unit's drop of
/// the older share retires the entry: its stream refunds it at that drop.
/// A replay of the middle unit alone must release the survivor at that
/// `refund` take, or the middle unit's limit still holds it at its `END`.
/// The helper's share is a host one, whose agreement names it by its own
/// unit's ordinal.
const RL9_REGISTRY_RETIRED: &str = r#"
fn agreer(take r: Random) -> u64 {
    let mut point: Bytes = list.with_capacity(32)
    let share = result.unwrap(secret.key_share(r, X25519, mut point))
    let profile: schedule.Profile13 = Quic(Aes128GcmSha256)
    let hash = string.as_bytes("0123456789abcdef0123456789abcdef")
    let keys = result.unwrap(schedule.tls13(profile, Client, take share, hash, hash))
    drop(take keys)
    7
}

fn mid(take input: (Tasks, Random)) -> u64 waits {
    let (tasks, r) = take input
    let mut point: Bytes = list.with_capacity(32)
    let older = result.unwrap(secret.key_share(r, X25519, mut point))
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, r, agreer))
    let got = result.unwrap(task.join(take h))
    drop(take older)
    got
}

pub fn main(tasks: Tasks, r: Random, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 262144, (tasks, r), mid))
    if result.unwrap(task.join(take h)) != 7 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "registry"))
    Ok(())
}
"#;

/// A helper's `KeyShare` its middle owner keeps and drops before its own end:
/// the key object's 64 bytes are a survivor the owner refunds locally at its
/// drop, so a replay of the owner alone releases them there too, or the
/// owner's `END` charge differs.
const RL9_KEY_KEPT_MID: &str = r#"
fn sharer(take r: Random) -> secret.KeyShare {
    let mut point: Bytes = list.with_capacity(32)
    result.unwrap(secret.key_share(r, X25519, mut point))
}

fn mid(take input: (Tasks, Random)) -> u64 waits {
    let (tasks, r) = take input
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, r, sharer))
    let kept = result.unwrap(task.join(take h))
    drop(take kept)
    7
}

pub fn main(tasks: Tasks, r: Random, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 262144, (tasks, r), mid))
    if result.unwrap(task.join(take h)) != 7 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "keymid"))
    Ok(())
}
"#;

/// The root makes a virtual share before its helper makes one and agrees
/// with it: the helper's `MEDIA_AGREEMENT` arguments name its share within
/// its own unit (no count is run-wide), so the helper replays alone and in
/// the whole run with the same arguments it recorded.
const RL9_VIRTUAL_AGREE: &str = r#"
fn agreer(take n: u64) -> u64 {
    let r = provide.random(7)
    let mut point: Bytes = list.with_capacity(32)
    let share = result.unwrap(secret.key_share(r, X25519, mut point))
    let profile: schedule.Profile13 = Quic(Aes128GcmSha256)
    let hash = string.as_bytes("0123456789abcdef0123456789abcdef")
    let keys = result.unwrap(schedule.tls13(profile, Client, take share, hash, hash))
    drop(take keys)
    n
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let r = provide.random(9)
    let mut point: Bytes = list.with_capacity(32)
    let first = result.unwrap(secret.key_share(r, X25519, mut point))
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, 7, agreer))
    if result.unwrap(task.join(take h)) != 7 { return Error(Exit(status: 3)) }
    drop(take first)
    result.unwrap(stdout.write(out, "virtual"))
    Ok(())
}
"#;

/// A helper draws from a `provide.random`: its run grant stays charged on
/// its owner through the owner's own end. The owner's end take carries the
/// amount, so a replay of the owner alone holds it there too, or the
/// owner's `END` charge differs.
const RL9_RUN_GRANT: &str = r#"
fn drawer(take n: u64) -> u64 {
    let r = provide.random(7)
    let mut b: Bytes = list.with_capacity(8)
    host.random(r, mut b)
    n
}

fn mid(take tasks: Tasks) -> u64 waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, 7, drawer))
    result.unwrap(task.join(take h))
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 262144, tasks, mid))
    if result.unwrap(task.join(take h)) != 7 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "drawn"))
    Ok(())
}
"#;

/// `RL9_SECRET_ROOT_LAST`'s middle unit pays for the seal and drops its last
/// holder itself: its stream holds the seal's `refund` take at that drop. A
/// replay of that unit alone releases the seal there and nowhere else; the
/// take with another amount names no charge the holder holds and ends the
/// replay `Diverged(Take)` at that frame.
fn secret_refund_tamper(path: &Path, program: &Path, at: &str, dir: &Path) {
    use hirsel_tape_format::{Arrival, Credit, Frame};
    let streams = unit_streams(path, at, &["root", "root.0", "root.0.0"]);
    let mid = &streams[1].1;
    let (take, limit) = mid
        .iter()
        .enumerate()
        .find_map(|(i, f)| match f {
            Frame::Take { body, .. } => match body.arrival() {
                Arrival::Refund(Credit {
                    limit,
                    amount: 40,
                    counted: true,
                }) => Some((i, limit)),
                _ => None,
            },
            _ => None,
        })
        .unwrap_or_else(|| panic!("{at}: no refund of the seal in root.0: {mid:#?}"));
    let tape = std::fs::read(path).unwrap();
    let tape_id = hirsel_tape_format::Index::open(|at: u64, b: &mut [u8]| {
        std::os::unix::fs::FileExt::read_at(&std::fs::File::open(path).unwrap(), b, at)
    })
    .unwrap()
    .1
    .tape_id;
    // Arrival tag 9, counted, the limit ordinal (one varint byte), then 40
    // as u64 LE.
    let pattern = [9u8, 1, limit as u8, 40, 0, 0, 0, 0, 0, 0, 0];
    let wrong = u4_patched(&tape, &tape_id, 1, |payload| {
        let Some(i) = payload.windows(11).position(|w| w == pattern) else {
            return false;
        };
        payload[i + 3] = 41;
        true
    });
    let corrupt = dir.join(format!("{}-refund.tape", at.replace(' ', "-")));
    std::fs::write(&corrupt, wrong).unwrap();
    let (code, out, err) = u4_replay(program, &corrupt, Some("root.0"));
    assert_eq!((code, out.as_str()), (Some(1), ""), "{at}: {err}");
    let prefix = format!("replay: Diverged(Take) at {} in root.0 ", take + 1);
    assert!(
        matches!(&err.lines().collect::<Vec<_>>()[..], [l] if l.starts_with(&prefix)),
        "{at}: {err} {mid:#?}"
    );
}

/// Helper-end survivors and their release takes replay: at the owner's end
/// take, each survivor's amount stays charged under its `SurvivorName` until
/// the `LastRelease` / `SharedRelease` / `RETIRED` or tag-9 `Refund` take
/// releases it. Before, every helper end with survivors was refused. The
/// RL9 programs record and replay `Sealed`, whole, `--unit root` and
/// `--unit root.0`, on Cranelift and LLVM: `RL9_UNITS` and `RL9_VARIANTS`
/// (surviving connections released at the root's drop of their client),
/// `RL9_KEY_SURVIVOR` (surviving `KeyShare`), the three `Secret` programs,
/// whose seal the paying unit refunds at its own last drop or at the drain
/// after a helper's, and `RL9_REGISTRY_RETIRED`, whose registry entry the
/// paying unit refunds at the share drop that retires it, and
/// `RL9_RUN_GRANT`, whose helper's run grant the owner's end take carries.
/// A helper's `END` carries its charge, so a unit replay
/// that misses a refund ends `Diverged(Outcome)`. Corrupting the surviving connection's ordinal in
/// `RL9_UNITS`'s `LastRelease` take ends replay `Diverged(Take)` at that
/// frame in `root` with one line.
#[test]
#[ignore = "explicit native integration target"]
fn u5_survivors_and_refunds_replay() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, Frame};

    let dir = tempfile::tempdir().unwrap();
    let cases = [
        (RL9_UNITS, "u5s-units", "conn", &["Tasks", "Stdout"][..]),
        (
            RL9_VARIANTS,
            "u5s-variants",
            "variants",
            &["Tasks", "Stdout"][..],
        ),
        (
            RL9_KEY_SURVIVOR,
            "u5s-keysurv",
            "kept",
            &["Tasks", "Random", "Stdout"][..],
        ),
        (
            RL9_SECRET_HELPER_LAST,
            "u5s-secret-helper",
            "secret",
            &["Tasks", "Stdout"][..],
        ),
        (
            RL9_SECRET_ROOT_LAST,
            "u5s-secret-root",
            "secret",
            &["Tasks", "Stdout"][..],
        ),
        (
            RL9_SECRET_RETURNED,
            "u5s-secret-returned",
            "secret",
            &["Tasks", "Stdout"][..],
        ),
        (
            RL9_REGISTRY_RETIRED,
            "u5s-registry-retired",
            "registry",
            &["Tasks", "Random", "Stdout"][..],
        ),
        (
            RL9_RUN_GRANT,
            "u5s-run-grant",
            "drawn",
            &["Tasks", "Stdout"][..],
        ),
        (
            RL9_VIRTUAL_AGREE,
            "u5s-virtual-agree",
            "virtual",
            &["Tasks", "Stdout"][..],
        ),
    ];
    for backend in [Backend::Cranelift, Backend::Llvm] {
        for (source, name, printed, grants) in cases {
            let path = rl9_record_with(source, dir.path(), name, backend, printed, grants);
            let program = dir.path().join(format!("{name}-{backend:?}"));
            let at = format!("{backend:?} {name}");
            for only in [None, Some("root"), Some("root.0")] {
                let (code, out, err) = u4_replay(&program, &path, only);
                assert_eq!(
                    (code, out.as_str(), err.as_str()),
                    (Some(0), "", ""),
                    "{at} only={only:?}"
                );
            }
            if name == "u5s-secret-root" {
                secret_refund_tamper(&path, &program, &at, dir.path());
            }
            if name == "u5s-units" {
                let streams = rl9_streams(&path, &at);
                let root = &streams[0].1;
                let lr = root
                    .iter()
                    .position(|f| match f {
                        Frame::Take { body, .. } => {
                            matches!(body.arrival(), Arrival::LastRelease(1, 2, ..))
                        }
                        _ => false,
                    })
                    .unwrap_or_else(|| panic!("{at}: no LastRelease(1, 2): {root:#?}"));
                let tape = std::fs::read(&path).unwrap();
                let tape_id = hirsel_tape_format::Index::open(|at: u64, b: &mut [u8]| {
                    std::os::unix::fs::FileExt::read_at(&std::fs::File::open(&path).unwrap(), b, at)
                })
                .unwrap()
                .1
                .tape_id;
                // LastRelease(stream=1, ordinal=2): body length 22, tag 6,
                // stream 1 (4 bytes LE), ordinal 2.
                let pattern = [22u8, 6, 1, 0, 0, 0, 2];
                let wrong = u4_patched(&tape, &tape_id, 0, |payload| {
                    let Some(i) = payload.windows(7).position(|w| w == pattern) else {
                        return false;
                    };
                    payload[i + 6] = 99;
                    true
                });
                let corrupt = dir.path().join(format!("{name}-{backend:?}-lr.tape"));
                std::fs::write(&corrupt, wrong).unwrap();
                let (code, out, err) = u4_replay(&program, &corrupt, Some("root"));
                assert_eq!((code, out.as_str()), (Some(1), ""), "{at}: {err}");
                let lines: Vec<_> = err.lines().collect();
                let prefix = format!("replay: Diverged(Take) at {} in root ", lr + 1);
                assert!(
                    matches!(&lines[..], [l] if l.starts_with(&prefix)),
                    "{at}: {err} {root:#?}"
                );
            }
        }
    }
}

/// `RL9_KEY_KEPT_MID` replays, whole and as each unit alone: the middle
/// unit's replay keeps the adopted key object's charge counted and releases
/// it at the counted `refund` take of its drop.
#[test]
#[ignore = "explicit native integration target"]
fn u5_kept_key_object_mid_replay() {
    hirsel_test_platform::openat2_required::require();
    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let name = "u5s-key-kept-mid";
        let grants = &["Tasks", "Random", "Stdout"];
        let path = rl9_record_with(
            RL9_KEY_KEPT_MID,
            dir.path(),
            name,
            backend,
            "keymid",
            grants,
        );
        let program = dir.path().join(format!("{name}-{backend:?}"));
        for only in [None, Some("root"), Some("root.0"), Some("root.0.0")] {
            let (code, out, err) = u4_replay(&program, &path, only);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} {name} only={only:?}"
            );
        }
    }
}
