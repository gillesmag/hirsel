use super::roots::{RL9_UNITS, rl9_record_with, rl9_streams};
use super::variants::{RL9_KEY_SURVIVOR, RL9_VARIANTS};
use hirsel_core_driver::Backend;
use hirsel_driver_fixtures::recording::{
    u4_blocks, u4_patched, u4_replay, u4_stream, unit_streams,
};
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

/// The root's shares come back to it twice and it releases them, so their 64
/// bytes return to its limit with no take: a host share crosses out in a
/// helper's entry and back in its result twice, then is dropped, and a
/// virtual share crosses through the root's own connection twice, then
/// agrees. A replay of the root holds each arriving share's charge again, the
/// second arrival taking it from the first, or its `END` charge is 128 bytes
/// over.
const RL9_KEY_HOME: &str = r#"
fn bounce(take k: secret.KeyShare) -> secret.KeyShare waits {
    let (c, i): (Client[secret.KeyShare], Inbox[secret.KeyShare]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.send(c, take k))
    result.unwrap(conn.receive(i))
}

pub fn main(tasks: Tasks, r: Random, out: Stdout) -> Result[(), Exit] waits {
    let mut peer: Bytes = list.with_capacity(32)
    let host = result.unwrap(secret.key_share(r, X25519, mut peer))
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, take host, bounce))
    let back = result.unwrap(task.join(take h))
    let h2 = result.unwrap(task.spawn_unit(tasks, bytes 65536, take back, bounce))
    let home = result.unwrap(task.join(take h2))
    drop(take home)
    let mut point: Bytes = list.with_capacity(32)
    let made = result.unwrap(secret.key_share(provide.random(11), X25519, mut point))
    let (c, i): (Client[secret.KeyShare], Inbox[secret.KeyShare]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.send(c, take made))
    let once = result.unwrap(conn.receive(i))
    result.unwrap(conn.send(c, take once))
    let again = result.unwrap(conn.receive(i))
    let agreed = result.unwrap(secret.agree(take again, peer, "kdf"))
    drop(take agreed)
    result.unwrap(stdout.write(out, "home"))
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

/// Remove the root stream's counted 64-byte `refund` take for an adopted
/// `KeyShare` (`RL9_KEY_SURVIVOR`), folding its event gap into the next
/// gap-bearing frame: replay of `root` alone misses that refund, keeps the 64
/// bytes charged through its end, and diverges `Diverged(Outcome)` at `END`.
fn root_missing_refund_tamper(path: &Path, program: &Path, at: &str, dir: &Path) {
    use hirsel_tape_format::{Arrival, Credit, Encoder, Ending, Frame};
    let streams = unit_streams(path, at, &["root", "root.0"]);
    let mut root = streams[0].1.clone();
    let take_idx = root
        .iter()
        .position(|f| match f {
            Frame::Take { body, .. } => matches!(
                body.arrival(),
                Arrival::Refund(Credit {
                    amount: 64,
                    counted: true,
                    ..
                })
            ),
            _ => false,
        })
        .unwrap_or_else(|| panic!("{at}: no counted 64-byte refund in root: {root:#?}"));
    let Frame::Take {
        gap: dropped_gap, ..
    } = root.remove(take_idx)
    else {
        unreachable!()
    };
    let mut folded = false;
    for frame in &mut root[take_idx..] {
        let g = match frame {
            Frame::Wait { gap, .. }
            | Frame::Done { gap, .. }
            | Frame::Wake { gap, .. }
            | Frame::Turn { gap, .. }
            | Frame::Cancel { gap, .. }
            | Frame::Retired { gap, .. }
            | Frame::Observe { gap, .. }
            | Frame::Choose { gap, .. }
            | Frame::Grant { gap, .. }
            | Frame::Take { gap, .. }
            | Frame::End { gap, .. }
            | Frame::HelperEnd { gap, .. } => gap,
            Frame::Issue { .. } | Frame::Op { .. } | Frame::Repeat { .. } => continue,
        };
        *g += dropped_gap;
        folded = true;
        break;
    }
    assert!(folded, "{at}: no gap-bearing frame after removed refund");
    let mut encoder = Encoder::default();
    let mut payload = Vec::new();
    for frame in &root {
        let (head, data) = encoder.frame(frame).unwrap();
        assert!(data.is_empty(), "{at}: unexpected continuation in root");
        payload.extend_from_slice(&head);
    }
    let tape = std::fs::read(path).unwrap();
    let tape_id = hirsel_tape_format::Index::open(|at: u64, b: &mut [u8]| {
        std::os::unix::fs::FileExt::read_at(&std::fs::File::open(path).unwrap(), b, at)
    })
    .unwrap()
    .1
    .tape_id;
    let mut rebuilt = Vec::new();
    for block in u4_blocks(&tape) {
        let seq = u64::from_le_bytes(block[8..16].try_into().unwrap());
        if u4_stream(block) == 0 && seq != 0 {
            continue;
        }
        rebuilt.extend_from_slice(block);
    }
    rebuilt.extend_from_slice(&hirsel_tape_format::block(
        &tape_id,
        hirsel_tape_format::END,
        1,
        &payload,
    ));
    let corrupt = dir.join(format!("{}-missing-root-refund.tape", at.replace(' ', "-")));
    std::fs::write(&corrupt, rebuilt).unwrap();
    let (code, out, err) = u4_replay(program, &corrupt, Some("root"));
    assert_eq!((code, out.as_str()), (Some(1), ""), "{at}: {err}");
    // The recorded `END` holds the charge with the refund released; replay
    // without it still holds the 64 bytes at its end.
    let Some(Frame::End {
        gap,
        ending: Ending::Finished { charge, .. },
    }) = root.last()
    else {
        panic!("{at}: root does not end Finished: {root:#?}");
    };
    let prefix = format!("replay: Diverged(Outcome) at {} in root ", root.len());
    let suffix = format!(
        "; expected outcome_kind=0 gap={gap} charge={charge}; observed END outcome_kind=0 charge={} (payload redacted)]",
        charge + 64
    );
    assert!(
        matches!(&err.lines().collect::<Vec<_>>()[..], [l] if l.starts_with(&prefix) && l.ends_with(&suffix)),
        "{at}: {err} {root:#?}"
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
/// `RL9_RUN_GRANT`, whose helper's run grant the owner's end take carries,
/// and `RL9_KEY_HOME`, whose shares come back to the root that releases them.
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
        (
            RL9_KEY_HOME,
            "u5s-key-home",
            "home",
            &["Tasks", "Random", "Stdout"][..],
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
            if name == "u5s-keysurv" {
                root_missing_refund_tamper(&path, &program, &at, dir.path());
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

/// A helper issues ledger entries on a TLS 1.3 schedule (Handshake and
/// Application) and two SFrame sending schedules, then hands all three
/// schedules to its middle owner. The owner releases each adopted ledger
/// charge through `key_update`, `retire`, `sframe_sealer` (advancing a step)
/// and `sframe_ratchet`: each site is a take point whose counted `refund`
/// takes replay consumes there, or the owner's `END` charge diverges.
const RL9_SCHEDULE_ADOPTED_TRANSITIONS: &str = r#"
fn bytes16(seed: u8) -> Bytes {
    let mut out: Bytes = list.with_capacity(16)
    let mut i: u8 = 0
    while i < 16 {
        list.push(mut out, seed + i)
        i = i + 1
    }
    out
}

fn make_schedules(take n: u64) -> (schedule.Schedule, schedule.Schedule, schedule.Schedule) {
    let r = provide.random(11)
    let mut point: Bytes = list.with_capacity(32)
    let share = result.unwrap(secret.key_share(r, X25519, mut point))
    let profile: schedule.Profile13 = Tls13(Aes128GcmSha256)
    let hash = string.as_bytes("0123456789abcdef0123456789abcdef")
    let mut tls = result.unwrap(schedule.tls13(profile, Client, take share, hash, hash))
    let hs = result.unwrap(schedule.sealer(mut tls, Handshake, 0, 0))
    drop(take hs)
    result.unwrap(schedule.application(mut tls, hash))
    let app = result.unwrap(schedule.sealer(mut tls, Application, 0, 0))
    drop(take app)

    let k1 = bytes16(1)
    let s1 = result.unwrap(secret.seal(take k1, "sframe_import(send,4,2)"))
    let mut sf1 = result.unwrap(schedule.import_sframe(Aes128GcmSha256_128, take s1))
    let sf1_sealer = result.unwrap(schedule.sframe_sealer(mut sf1, 0, 4, 0))
    drop(take sf1_sealer)

    let k2 = bytes16(33)
    let s2 = result.unwrap(secret.seal(take k2, "sframe_import(send,8,2)"))
    let mut sf2 = result.unwrap(schedule.import_sframe(Aes128GcmSha256_128, take s2))
    let sf2_sealer = result.unwrap(schedule.sframe_sealer(mut sf2, 0, 8, 0))
    drop(take sf2_sealer)

    let _ = n
    (take tls, take sf1, take sf2)
}

fn mid(take tasks: Tasks) -> u64 waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, 7, make_schedules))
    let (take tls0, take sf10, take sf20) = result.unwrap(task.join(take h))
    let mut tls = take tls0
    let mut sf1 = take sf10
    let mut sf2 = take sf20
    result.unwrap(schedule.key_update(mut tls, true))
    result.unwrap(schedule.retire(mut tls, Handshake))
    drop(take tls)
    let next = result.unwrap(schedule.sframe_sealer(mut sf1, 1, 5, 0))
    drop(take next)
    drop(take sf1)
    result.unwrap(schedule.sframe_ratchet(mut sf2, 1))
    drop(take sf2)
    7
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 262144, tasks, mid))
    if result.unwrap(task.join(take h)) != 7 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "sched"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn u5_adopted_schedule_transitions_replay() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::media::KEY_UPDATE;
    use hirsel_tape_format::{Args, Arrival, Credit, Frame, op};
    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let name = "u5s-sched-adopted";
        let grants = &["Tasks", "Stdout"];
        let path = rl9_record_with(
            RL9_SCHEDULE_ADOPTED_TRANSITIONS,
            dir.path(),
            name,
            backend,
            "sched",
            grants,
        );
        let program = dir.path().join(format!("{name}-{backend:?}"));
        // The middle unit's own stream, in the order `mid` issues it: each
        // transition is one `MEDIA_CAPTURE` whose site consumes the counted
        // `refund` of the adopted 16-byte ledger entry it retires
        // (DOMAIN_CHARGE), and each adopted schedule's drop after it consumes
        // that schedule's 512-byte charge. `drop(next)` releases a sealer made
        // here, so it takes no refund.
        let at = format!("{backend:?} {name}");
        let streams = unit_streams(&path, &at, &["root", "root.0", "root.0.0"]);
        let mid = &streams[1].1;
        let seen: Vec<&str> = mid
            .iter()
            .filter_map(|f| match f {
                Frame::Op {
                    op: op::MEDIA_CAPTURE,
                    ..
                } => Some("capture"),
                Frame::Take { body, .. } => match body.arrival() {
                    Arrival::Refund(Credit {
                        amount: 16,
                        counted: true,
                        ..
                    }) => Some("refund 16"),
                    Arrival::Refund(Credit {
                        amount: 512,
                        counted: true,
                        ..
                    }) => Some("refund 512"),
                    Arrival::Refund(_) => Some("other refund"),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            seen,
            [
                "capture",    // key_update
                "refund 16",  //
                "capture",    // retire(Handshake)
                "refund 16",  //
                "refund 512", // drop(tls)
                "capture",    // sframe_sealer(sf1, 1, ..)
                "refund 16",  //
                "refund 512", // drop(sf1)
                "capture",    // sframe_ratchet(sf2, 1)
                "refund 16",  //
                "refund 512", // drop(sf2)
            ],
            "{at}: {mid:#?}"
        );
        // The first transition is `key_update`, whose arguments are literal.
        assert!(
            mid.iter().any(|f| matches!(
                f,
                Frame::Op { op: op::MEDIA_CAPTURE, args, .. }
                    if matches!(args.operands(), Args::Literal(b) if b.first() == Some(&KEY_UPDATE))
            )),
            "{at}: {mid:#?}"
        );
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

/// Each sender helper creates `KeyShare`s, sends them to a sibling unit, and
/// ends immediately so the sibling's drops race against the owner's `take_over`
/// during `end_take`. Every counted `refund` take must follow the helper-end
/// take in the owner's stream so replay always finds the adopted charge.
const RL9_TAKE_OVER_RACE: &str = r#"
fn dropper(take hello: Client[Client[secret.KeyShare]]) -> u64 waits {
    let (c, inbox): (Client[secret.KeyShare], Inbox[secret.KeyShare]) =
        result.unwrap(conn.new(32, bytes 0))
    result.unwrap(conn.send(hello, take c))
    let mut count: u64 = 0
    while count < 32 * 32 {
        let share = result.unwrap(conn.receive(inbox))
        drop(take share)
        count = count + 1
    }
    count
}

fn sender(take input: (Client[secret.KeyShare], u64)) -> u64 waits {
    let (take to_dropper, seed) = take input
    let r = provide.random(seed)
    let mut point: Bytes = list.with_capacity(32)
    let mut i: u64 = 0
    while i < 32 {
        list.clear(mut point)
        let share = result.unwrap(secret.key_share(r, X25519, mut point))
        result.unwrap(conn.send(to_dropper, take share))
        i = i + 1
    }
    seed
}

fn mid(take tasks: Tasks) -> u64 waits {
    let (hello, hello_in): (Client[Client[secret.KeyShare]], Inbox[Client[secret.KeyShare]]) =
        result.unwrap(conn.new(1, bytes 0))
    let d = result.unwrap(task.spawn_unit(tasks, bytes 65536, take hello, dropper))
    let c = result.unwrap(conn.receive(hello_in))
    let mut round: u64 = 0
    while round < 32 {
        let send_c = conn.client(c)
        let s = result.unwrap(task.spawn_unit(tasks, bytes 65536, (take send_c, round + 1), sender))
        if result.unwrap(task.join(take s)) != round + 1 { return 1 }
        round = round + 1
    }
    drop(take c)
    if result.unwrap(task.join(take d)) != 32 * 32 { return 2 }
    7
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 262144, tasks, mid))
    if result.unwrap(task.join(take h)) != 7 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "race"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn u5_take_over_ordering_replay() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, Credit, Frame, SurvivorKind};
    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let name = "u5s-take-over-race";
        let grants = &["Tasks", "Stdout"];
        let path = rl9_record_with(
            RL9_TAKE_OVER_RACE,
            dir.path(),
            name,
            backend,
            "race",
            grants,
        );
        let program = dir.path().join(format!("{name}-{backend:?}"));
        // The middle unit's stream: a counted 64-byte `refund` is the release
        // of a `KeyShare` the dropper drops after its sender's end, so the
        // middle unit takes each one only after a sender's helper-end take
        // adopted that share. Every adopted share is dropped by the end, so
        // the two counts meet there.
        let at = format!("{backend:?} {name}");
        let names: Vec<String> = ["root", "root.0"]
            .into_iter()
            .map(str::to_string)
            .chain((0..=32).map(|i| format!("root.0.{i}")))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let streams = unit_streams(&path, &at, &names);
        let mid = &streams[1].1;
        let (mut adopted, mut refunded) = (0usize, 0usize);
        for (i, frame) in mid.iter().enumerate() {
            let Frame::Take { body, .. } = frame else {
                continue;
            };
            match body.arrival() {
                Arrival::HelperEnd(.., survivors) => {
                    adopted += survivors
                        .iter()
                        .filter(|s| s.name.kind == SurvivorKind::KeyObject && s.amount == 64)
                        .count();
                }
                Arrival::Refund(Credit {
                    amount: 64,
                    counted: true,
                    ..
                }) => {
                    refunded += 1;
                    assert!(
                        refunded <= adopted,
                        "{at}: refund {refunded} at {i} before its share was adopted ({adopted})"
                    );
                }
                _ => {}
            }
        }
        assert!(adopted > 0, "{at}: no sender ended with a share in flight");
        assert_eq!(refunded, adopted, "{at}");
        for only in [None, Some("root"), Some("root.0")] {
            let (code, out, err) = u4_replay(&program, &path, only);
            assert_eq!(
                (code, out.as_str(), err.as_str()),
                (Some(0), "", ""),
                "{backend:?} {name} only={only:?}"
            );
        }
    }
}
