use crate::runtime::env_record_runtime;
use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, Driver, Meter, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::recording::{u4_patched, u4_take_to_99};
use hirsel_pkg::grant::kind as grant_kind;
use std::path::Path;

/// Each outer helper joins its child before the next outer helper starts.
/// During replay the edited TAKE ends each outer helper at a divergence,
/// so it stays parked and still holds its unit directory slot.
#[test]
#[ignore = "explicit native integration target"]
fn replay_admits_history_beyond_the_unit_sizing_hint() {
    hirsel_test_platform::openat2_required::require();
    use std::os::unix::fs::FileExt;

    const ROOT_LIMIT: u64 = 16_384;
    const OUTERS: usize = 64;
    let logical_max = 1 + ROOT_LIMIT / 288;

    let source = r#"
type Job { tasks: Tasks, n: u64 }

fn inner(take n: u64) -> u64 { n * 3 }

fn outer(take job: Job) -> u64 waits {
    let h = result.unwrap(task.spawn_unit(job.tasks, bytes 1024, job.n, inner))
    result.unwrap(task.join(take h)) + 1
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let mut n = 0u64
    while n < 64 {
        let h = result.unwrap(task.spawn_unit(tasks, bytes 4096, Job(tasks: tasks, n: 7), outer))
        if result.unwrap(task.join(take h)) != 22 { return Error(Exit(status: 3)) }
        n = n + 1
    }
    result.unwrap(stdout.write(out, "units"))
    Ok(())
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);

    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.root_limit = ROOT_LIMIT;
    options.workers = Some(1);
    options.runtime = env_record_runtime();
    options.recording = true;
    options.grant_mask = ["Tasks", "Stdout"]
        .iter()
        .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
    let program = product.build(&entry, &options).unwrap().executable;
    let tape_path = dir.path().join("recorded.tape");
    let recorded = std::process::Command::new(&program)
        .env("HIRSEL_RECORD", &tape_path)
        .output()
        .unwrap();
    assert_eq!(
        (recorded.status.code(), recorded.stdout.as_slice()),
        (Some(0), b"units".as_slice()),
        "{recorded:?}"
    );

    let file = std::fs::File::open(&tape_path).unwrap();
    let (index, header) =
        hirsel_tape_format::Index::open(|at, bytes| file.read_at(bytes, at)).unwrap();
    assert_eq!(header.limit, ROOT_LIMIT);
    let outer: std::collections::BTreeMap<usize, u32> = index
        .paths()
        .filter_map(|(stream, name)| Some((name.strip_prefix("root.")?.parse().ok()?, stream)))
        .collect();
    assert_eq!(
        outer.keys().copied().collect::<Vec<_>>(),
        (0..OUTERS).collect::<Vec<_>>()
    );
    assert!(outer.len() as u64 > logical_max);
    let mut tape = std::fs::read(&tape_path).unwrap();
    for stream in outer.into_values() {
        tape = u4_patched(&tape, &header.tape_id, stream, u4_take_to_99(&[21]));
    }
    let edited = dir.path().join("diverged.tape");
    std::fs::write(&edited, tape).unwrap();

    let replayed = std::process::Command::new(&program)
        .args(["--hirsel-replay-recording", "same"])
        .arg(edited)
        .env_remove("HIRSEL_RECORD")
        .env_remove("HIRSEL_XSTATS")
        .output()
        .unwrap();
    assert_eq!(replayed.status.code(), Some(1), "{replayed:?}");
    assert!(replayed.stdout.is_empty());
    let stderr = String::from_utf8(replayed.stderr).unwrap();
    let lines = stderr.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), OUTERS, "{stderr}");
    for (i, line) in lines.into_iter().enumerate() {
        assert!(
            line.starts_with(&format!("replay: Diverged(Take) at 3 in root.{i} "))
                && line.contains("no helper with ordinal 99"),
            "{line}"
        );
    }
}

/// A full writer queue truncates the stream at its next block
/// (docs/recording.md, Truncation). `HIRSEL_TAPE_QUEUE_MB=0` bounds the
/// queue at 0 bytes, so by `writer::push` only the header block (seq 0,
/// always queued, 0 frames) goes in: the root's next block, closed mid-run
/// at `CLOSE_FRAMES` well before the program's last write, does not fit,
/// so the stream is cut at 0 frames. The recorder queues one TRUNCATED
/// marker at seq 1 (an empty payload: `BLOCK_HEAD + BLOCK_CHECK` bytes) and
/// writes nothing more, not even END. The run is unchanged; the launcher
/// says `truncated at 0`, and replay stops at the first missing frame, 1.
#[test]
#[ignore = "explicit native integration target"]
fn full_queue_truncates_the_stream_at_its_next_block() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_driver_fixtures::recording::{u4_blocks, u4_replay, u4_stream};
    use hirsel_tape_format::{BLOCK_CHECK, BLOCK_HEAD, CLOSE_FRAMES, TRUNCATED};

    const WRITES: usize = 25_000;
    assert!(WRITES > CLOSE_FRAMES);
    let source = format!(
        r#"
pub fn main(out: Stdout) -> Result[(), Exit] {{
    let mut n = 0u64
    while n < {WRITES} {{
        result.unwrap(stdout.write(out, "x"))
        n = n + 1
    }}
    Ok(())
}}
"#
    );
    let dir = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.runtime = env_record_runtime();
    options.recording = true;
    options.grant_mask = 1 << grant_kind("Stdout").unwrap();
    let program = product.build(&entry, &options).unwrap().executable;
    let tape_path = dir.path().join("cut.tape");
    let recorded = std::process::Command::new(&program)
        .env("HIRSEL_RECORD", &tape_path)
        .env("HIRSEL_TAPE_QUEUE_MB", "0")
        .output()
        .unwrap();
    assert_eq!(
        (
            recorded.status.code(),
            recorded.stdout.as_slice(),
            String::from_utf8(recorded.stderr).unwrap().as_str()
        ),
        (
            Some(0),
            "x".repeat(WRITES).as_bytes(),
            "record: truncated at 0 in root: the recording queue is full\n"
        )
    );

    let tape = std::fs::read(&tape_path).unwrap();
    let blocks = u4_blocks(&tape);
    let heads: Vec<(u8, u32, u64)> = blocks
        .iter()
        .map(|b| {
            (
                b[0],
                u4_stream(b),
                u64::from_le_bytes(b[8..16].try_into().unwrap()),
            )
        })
        .collect();
    assert_eq!(heads, [(0, 0, 0), (TRUNCATED, 0, 1)]);
    assert_eq!(blocks[1].len(), BLOCK_HEAD + BLOCK_CHECK);

    let (code, out, err) = u4_replay(&program, &tape_path, None);
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (Some(1), "", "replay: Truncated at 1 in root\n")
    );
}
