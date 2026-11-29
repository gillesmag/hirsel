use crate::tape_run;
use std::{collections::BTreeMap, path::Path};

// RL7's recording half (docs/recording.md, slice U2): each helper of a
// recorded run writes its own stream.
/// RL7's program at U2: the root hands its `Random` to one helper and spawns a
/// second through a function parameter. Connections between helpers cross as
/// handle snapshots, which U3 writes.
pub const RL7_UNITS: &str = r#"
type Draw: cross {
    r: Random,
    n: u64
}

fn draw(take d: Draw) -> u64 {
    let Draw(r: r, n: n) = take d
    let mut b: Bytes = list.with_capacity(8)
    host.random(r, mut b)
    n + list.len(b)
}

fn twice(take n: u64) -> u64 { n * 2 }

fn launch(tasks: Tasks, f: fn(take u64) -> u64, n: u64) -> u64 waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, n, f))
    result.unwrap(task.join(take h))
}

pub fn main(tasks: Tasks, r: Random, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, Draw(r: r, n: 3), draw))
    let a = launch(tasks, twice, 21)
    let b = result.unwrap(task.join(take h))
    if a != 42 || b != 11 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "units"))
    Ok(())
}
"#;

pub fn unit_streams(
    path: &Path,
    at: &str,
    names: &[&str],
) -> Vec<(
    Option<hirsel_tape_format::Entry>,
    Vec<hirsel_tape_format::Frame>,
)> {
    use hirsel_tape_format::Index;
    use std::os::unix::fs::FileExt;
    let file = std::fs::File::open(path).unwrap();
    let read = |at: u64, b: &mut [u8]| file.read_at(b, at);
    let (mut index, _) = Index::open(read).unwrap();
    let paths: Vec<_> = index.paths().collect();
    let found: Vec<_> = paths.iter().map(|(_, n)| n.as_str()).collect();
    assert_eq!(found, names, "{at}");
    let mut streams = Vec::new();
    for (id, _) in &paths {
        let mut blocks = index.take(*id).unwrap();
        let mut decoder = blocks.decoder(read).unwrap();
        let mut frames = Vec::new();
        while let Some((flags, payload)) = blocks.next(read).unwrap() {
            frames.extend(
                decoder
                    .block(payload, flags & hirsel_tape_format::END != 0)
                    .unwrap(),
            );
        }
        streams.push((decoder.take_entry(), frames));
    }
    streams
}

/// The streams of a recording whose units are `names`, in index order: each
/// one's entry and frames.
/// Convert a position among a fixture's operations to its position in the tape.
pub fn frame_position(frames: &[hirsel_tape_format::Frame], ordinal: usize) -> usize {
    frames
        .iter()
        .enumerate()
        .filter(|(_, f)| !matches!(f, hirsel_tape_format::Frame::Turn { .. }))
        .nth(ordinal - 1)
        .expect("fixture frame")
        .0
        + 1
}

/// The root stream's frames of a recording with no helpers.
pub fn rl8_root_frames(path: &Path) -> Vec<hirsel_tape_format::Frame> {
    use hirsel_tape_format::Index;
    use std::os::unix::fs::FileExt;
    let file = std::fs::File::open(path).unwrap();
    let read = |at: u64, b: &mut [u8]| file.read_at(b, at);
    let (mut index, _) = Index::open(read).unwrap();
    let paths: Vec<_> = index.paths().collect();
    assert_eq!(paths.len(), 1, "one stream: {paths:?}");
    let mut blocks = index.take(paths[0].0).unwrap();
    let mut decoder = blocks.decoder(read).unwrap();
    let mut frames = Vec::new();
    while let Some((flags, payload)) = blocks.next(read).unwrap() {
        frames.extend(
            decoder
                .block(payload, flags & hirsel_tape_format::END != 0)
                .unwrap(),
        );
    }
    frames
}

/// A tape file's blocks in file order: each block's bytes, whole.
pub fn u4_blocks(tape: &[u8]) -> Vec<&[u8]> {
    use hirsel_tape_format::{BLOCK_CHECK, BLOCK_HEAD};
    let mut blocks = Vec::new();
    let mut at = 0;
    while at < tape.len() {
        let len = u32::from_le_bytes(tape[at + 16..at + 20].try_into().unwrap()) as usize;
        let end = at + BLOCK_HEAD + len + BLOCK_CHECK;
        blocks.push(&tape[at..end]);
        at = end;
    }
    blocks
}

/// The block's stream number (its head's bytes 4..8).
pub fn u4_stream(block: &[u8]) -> u32 {
    u32::from_le_bytes(block[4..8].try_into().unwrap())
}

/// The tape with the first block of `stream` whose payload `patch` changes
/// (it returns true) resealed, every other block as it was.
pub fn u4_patched(
    tape: &[u8],
    tape_id: &[u8; 16],
    stream: u32,
    mut patch: impl FnMut(&mut [u8]) -> bool,
) -> Vec<u8> {
    use hirsel_tape_format::{BLOCK_CHECK, BLOCK_HEAD};
    let mut out = Vec::new();
    let mut done = false;
    for block in u4_blocks(tape) {
        let mut bytes = block[..block.len() - BLOCK_CHECK].to_vec();
        if done || u4_stream(block) != stream || !patch(&mut bytes[BLOCK_HEAD..]) {
            out.extend_from_slice(block);
            continue;
        }
        done = true;
        let seq = u64::from_le_bytes(block[8..16].try_into().unwrap());
        hirsel_tape_format::seal(tape_id, block[0], stream, seq, &mut bytes);
        out.extend_from_slice(&bytes);
    }
    assert!(done, "no block of stream {stream} to patch");
    out
}

/// Patch the first helper-end `TAKE` delivering a u64 in `values` to name
/// ordinal 99:
/// arrival tag 4, the ordinal, Returned (0), then the value's 8 plain bytes
/// and no parts or survivors.
pub fn u4_take_to_99(values: &[u8]) -> impl FnMut(&mut [u8]) -> bool + '_ {
    move |payload| {
        let Some(at) = payload.windows(14).position(|w| {
            w[0] == 4
                && w[2..4] == [0, 8]
                && values.contains(&w[4])
                && w[5..14].iter().all(|&b| b == 0)
        }) else {
            return false;
        };
        assert!(payload[at + 1] < 99);
        payload[at + 1] = 99;
        true
    }
}

/// Replay the recorded image itself as `hirsel replay` does, with the unit
/// `unit` alone when given: exit code, stdout, stderr.
pub fn u4_replay(program: &Path, tape: &Path, unit: Option<&str>) -> (Option<i32>, String, String) {
    let tape = tape.to_str().unwrap();
    let mut argv = vec!["--hirsel-replay-recording", "same", tape];
    argv.extend(unit);
    tape_run(program, &argv, None)
}
