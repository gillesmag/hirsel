//! Unit tests (`FORMAT = 36`) for `Posted[T]` in record-capable builds:
//! 1. Recording OFF (`current_group() == None`) runs `posted` normally with 0 leaks.
//! 2. Recording ON emits `POST_PUBLISH`, coalesced `Arrival::PostedRead` (`repeat_count`),
//!    `BLOB_STREAM` entries, `CLOSE`, and `Arrival::PostedRelease`; replays to `Sealed`;
//!    and passes `hirsel_tape_format::verify` C1–C7.
//! 3. Corrupting 1 byte inside a referenced `BLOB_STREAM` payload fails replay with
//!    `Fault::Corrupt` and `hirsel_tape_format::verify` with `BlobDigestMismatch`.
use super::super::*;
use hirsel_core_layout::charge;
use hirsel_rt_kernel::{
    Context, causes, context,
    posted::{
        hirsel_core_posted_new, hirsel_core_posted_publish, hirsel_core_posted_publisher_drop,
        hirsel_core_posted_read, hirsel_core_posted_read_if_newer, hirsel_core_posted_reader,
        hirsel_core_posted_reader_drop,
    },
    shared::{hirsel_core_shared_new, hirsel_core_shared_release},
    tasks::{SchedulerProvider, run_root},
    unit::cross::Cross,
};
use std::convert::Infallible;
use std::ptr;

const SHARED_U64_CHARGE: u64 = charge::SHARED_NODE + 8;

fn cross_u64() -> Cross {
    Cross {
        bytes: 8,
        owners: ptr::null(),
        count: 0,
        at: 0,
        len: 8,
    }
}

fn run_posted_sequence(c: *mut Context) {
    // SAFETY: live root task context.
    unsafe {
        let before = (*c).available();
        let desc = cross_u64();
        let v1 = 41u64;
        let s1 = hirsel_core_shared_new(c, (&raw const v1).cast(), &desc, SHARED_U64_CHARGE);
        assert!(!s1.node.is_null());
        let reg = hirsel_core_posted_new(c, s1.node);
        assert!(!reg.publisher.is_null());

        // 5 consecutive `posted.read` of v1 -> coalesced into repeat_count == 5.
        for _ in 0..5 {
            let snap1 = hirsel_core_posted_read(reg.reader);
            if snap1.node.is_null() {
                return;
            }
            assert_eq!(snap1.version, 1);
            assert_eq!(snap1.node.add(8).cast::<u64>().read_unaligned(), 41);
            hirsel_core_shared_release(c, snap1.node);
        }

        // 7 consecutive `read_if_newer(r, 1)` returning None -> coalesced into repeat_count == 7.
        for _ in 0..7 {
            let none = hirsel_core_posted_read_if_newer(reg.reader, 1);
            assert_eq!(none.version, 0);
            assert!(none.node.is_null());
        }

        let v2 = 42u64;
        let s2 = hirsel_core_shared_new(c, (&raw const v2).cast(), &desc, SHARED_U64_CHARGE);
        assert_eq!(hirsel_core_posted_publish(c, reg.publisher, s2.node), 2);

        let r2 = hirsel_core_posted_reader(reg.reader);
        let snap2 = hirsel_core_posted_read_if_newer(r2, 1);
        if snap2.node.is_null() {
            return;
        }
        assert_eq!(snap2.version, 2);
        assert_eq!(snap2.node.add(8).cast::<u64>().read_unaligned(), 42);
        hirsel_core_shared_release(c, snap2.node);

        hirsel_core_posted_publisher_drop(c, reg.publisher);
        hirsel_core_posted_reader_drop(c, reg.reader);
        hirsel_core_posted_reader_drop(c, r2);
        assert_eq!((*c).available(), before);
    }
}

fn run_with_group(group: Option<hirsel_rt_kernel::recording::group::Group>) -> u8 {
    thread_local! {
        static ACTIVE_GROUP: std::cell::Cell<Option<hirsel_rt_kernel::recording::group::Group>> =
            const { std::cell::Cell::new(None) };
    }
    ACTIVE_GROUP.set(group);

    unsafe extern "C" fn body(c: *mut Context, _out: *mut u8, _input: *mut u8) -> u8 {
        if let Some(group) = ACTIVE_GROUP.take() {
            hirsel_rt_kernel::tasks::attach_tape(group);
        }
        run_posted_sequence(c);
        0
    }

    let mut ctx = context::new(1 << 20);
    causes::task_start(&mut ctx).unwrap();
    let mut arg = 0u64;
    let mut out = 0u64;
    // SAFETY: pinned context and stack slots live for the run.
    unsafe {
        run_root(
            &raw mut ctx,
            body,
            (&raw mut arg).cast(),
            (&raw mut out).cast(),
            8,
            8,
            SchedulerProvider::default(),
        )
    }
}

fn read_slice(tape: &[u8]) -> impl FnMut(u64, &mut [u8]) -> Result<usize, Infallible> + '_ {
    move |offset, out| {
        let start = offset as usize;
        let n = out.len().min(tape.len().saturating_sub(start));
        if n != 0 {
            out[..n].copy_from_slice(&tape[start..start + n]);
        }
        Ok(n)
    }
}

#[test]
fn posted_runs_normally_when_recording_is_off() {
    assert_eq!(run_with_group(None), 0);
}

#[test]
fn posted_records_coalesces_replays_and_verifies_format_36() {
    let mut store = Box::<Store>::default();
    let h = header(REVISION);
    let (tape, _) =
        unsafe { Tape::open(REVISION, store.dir(), b"t", Mode::Record, &h, &expect()) }.unwrap();
    assert_eq!(run_with_group(Some(tape.group())), 0);
    tape.end(&ending()).unwrap();

    let recorded = store.file().to_vec();

    let report = format::verify::verify(read_slice(&recorded)).unwrap();
    assert!(
        report.is_consistent(),
        "expected consistent Format 36 tape, got {:?}",
        report.violations
    );
    assert_eq!(report.sealed, 1);
    assert_eq!(report.blobs, 2);

    let (mut index, _) = format::Index::open(read_slice(&recorded)).unwrap();
    let mut blocks = index.take(0).unwrap();
    let mut decoder = blocks.decoder(read_slice(&recorded)).unwrap();
    let mut posted_reads = Vec::new();
    while let Some((flags, payload)) = blocks.next(read_slice(&recorded)).unwrap() {
        for frame in decoder.block(payload, flags & format::END != 0).unwrap() {
            if let format::Frame::Take { body, .. } = frame
                && let format::Arrival::PostedRead(pr) = body.arrival()
            {
                posted_reads.push((pr.kind, pr.version, pr.repeat_count));
            }
        }
    }
    assert_eq!(
        posted_reads,
        vec![
            (format::PostedReadKind::Read, 1, 5),
            (format::PostedReadKind::ReadIfNewerNone, 1, 7),
            (format::PostedReadKind::ReadIfNewerSome, 2, 1),
        ]
    );

    let (replay_tape, _) =
        unsafe { Tape::open(REVISION, store.dir(), b"t", Mode::Replay, &h, &expect()) }.unwrap();
    assert_eq!(run_with_group(Some(replay_tape.group())), 0);
    replay_tape.end(&ending()).unwrap();

    // Tamper 1 byte inside the second BLOB_STREAM block (re-sealing block xxh3 so
    // block framing stays valid while SHA-256 blob verification catches the tamper).
    let (tamper_index, hdr) = format::Index::open(read_slice(&recorded)).unwrap();
    let second_blob = tamper_index
        .blobs()
        .values()
        .nth(1)
        .expect("second blob entry");
    let slice = second_blob.chunks[0];
    let mut tampered = recorded;
    let blk_off = slice.block_offset as usize;
    let payload_len =
        u32::from_le_bytes(tampered[blk_off + 16..blk_off + 20].try_into().unwrap()) as usize;
    let target_byte =
        blk_off + format::BLOCK_HEAD + slice.payload_offset as usize + slice.len as usize - 1;
    tampered[target_byte] ^= 0x01;
    let check_off = blk_off + format::BLOCK_HEAD + payload_len;
    let new_check = format::xxh3(&[&hdr.tape_id, &tampered[blk_off..check_off]]);
    tampered[check_off..check_off + format::BLOCK_CHECK].copy_from_slice(&new_check.to_le_bytes());

    // Offline verify reports BlobDigestMismatch.
    let bad_report = format::verify::verify(read_slice(&tampered)).unwrap();
    assert!(
        bad_report
            .violations
            .iter()
            .any(|v| matches!(v, format::verify::Violation::BlobDigestMismatch { .. })),
        "expected BlobDigestMismatch, got {:?}",
        bad_report.violations
    );

    // Replay fails on read with Fault::Corrupt.
    store.files.insert(b"t".to_vec(), tampered);
    let (bad_replay, _) =
        unsafe { Tape::open(REVISION, store.dir(), b"t", Mode::Replay, &h, &expect()) }.unwrap();
    let _ = run_with_group(Some(bad_replay.group()));
    assert_eq!(bad_replay.end(&ending()), Err(Fault::Corrupt));
}
