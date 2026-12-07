//! Compare eight public Serve builds with a dev compiler that retains its link.
use super::*;
use hirsel_core_driver::code_admission::{
    NativeSemantics, admit_local_installed, limits::local_admission_limits,
};
use hirsel_core_driver::code_store::CodeStore;
use hirsel_core_driver::installation::Installed;
use hirsel_pack::packed_place::{PackedImage, PackedSlot};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

fn reads(log: &str) -> BTreeMap<String, usize> {
    let data = records(log, "hirsel-build-work ");
    let mut counts = BTreeMap::new();
    for (field, prefix) in [
        ("module_objects_read", "elf"),
        ("code_objects_read", "code"),
    ] {
        let hashes = data.iter().find_map(|r| r[field].as_array()).expect(field);
        for hash in hashes {
            *counts
                .entry(format!("{prefix}/{}", hash.as_str().unwrap()))
                .or_default() += 1;
        }
    }
    counts
}

fn records(log: &str, tag: &str) -> Vec<Value> {
    log.lines()
        .filter_map(|line| line.strip_prefix(tag))
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

fn run(sources: bool) {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let prefix = install_toolchain(work);
    let fixture = package_fixture(work, &prefix);
    let driver = prefix.join("hirsel");
    let core = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../core")
        .canonicalize()
        .unwrap();
    let prepare = Command::new(&driver)
        .arg("prepare-libraries")
        .arg(&prefix)
        .arg("x86_64-unknown-linux-gnu")
        .arg(if sources {
            core.as_path()
        } else {
            Path::new("installed")
        })
        .args(["runner", "store"])
        .env("XDG_CACHE_HOME", work.join("install-cache"))
        .output()
        .unwrap();
    assert!(
        prepare.status.success(),
        "host library preparation {}: {}",
        prepare.status,
        String::from_utf8_lossy(&prepare.stderr)
    );
    let prepared = hirsel_core_driver::native::recipe_build::parse_root(
        std::str::from_utf8(&prepare.stdout).unwrap().trim(),
    )
    .unwrap();
    let installed = Installed::at(&prefix).unwrap().unwrap();
    let original = std::fs::read_to_string(fixture.join("main.hirsel")).unwrap();
    let args = |code: Option<&Path>, output: &Path| {
        let mut args = vec![
            "build".into(),
            fixture.to_str().unwrap().into(),
            "--locked".into(),
            "--backend".into(),
            "cranelift".into(),
            "--emit".into(),
            "module".into(),
            "--entry".into(),
            "local/mixed@1/main/main".into(),
            "-o".into(),
            output.to_str().unwrap().into(),
        ];
        if let Some(code) = code {
            args.extend(["--code-store".into(), code.to_str().unwrap().into()]);
        }
        if sources {
            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../core")
                .canonicalize()
                .unwrap();
            args.extend([
                "--source-core".into(),
                "--source-std".into(),
                "--libraries".into(),
                root.to_str().unwrap().to_owned(),
            ]);
        }
        args
    };
    // The programs: 0 is the fixture, 1 to 5 add their number to `compute`'s
    // result, 6 routes it through a new generic function and 7 grows `compute` past
    // its size class. Each has a clean build as its oracle.
    let mut references = Vec::new();
    for edit in 0..PROGRAMS {
        let text = match edit {
            0 => original.clone(),
            // The new function goes first, so every unchanged function after
            // it moves: a retained unit must not keep its old sites.
            6 => {
                "fn specialize[T: send](take x: T) -> T { take x }\n\n".to_owned()
                    + &original.replacen("Ok(x)", "Ok(specialize(x))", 1)
            }
            7 => original.replacen("Ok(x)", GROWN, 1),
            n => original.replacen("Ok(x)", &format!("Ok(x + {n}u64)"), 1),
        };
        std::fs::write(fixture.join("main.hirsel"), &text).unwrap();
        let oracle = tempfile::tempdir_in(work).unwrap();
        let code = oracle.path().join("release");
        let expected_path = work.join(format!("reference-{edit}.mod"));
        let clean = Command::new(&driver)
            .args(args(Some(&code), &expected_path))
            .env("XDG_CACHE_HOME", oracle.path().join("cache"))
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1")
            .output()
            .unwrap();
        let clean_log = String::from_utf8(clean.stderr).unwrap();
        assert!(
            clean.status.success(),
            "clean build {}: {clean_log}",
            clean.status
        );
        let clean_reads = reads(&clean_log);
        // Read the independently published root from the oracle's code store.
        let roots: Vec<_> = std::fs::read_dir(code.join("recipes"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        let [root] = roots.as_slice() else {
            panic!("expected one published recipe")
        };
        let root =
            hirsel_core_driver::native::recipe_build::parse_root(root.to_str().unwrap()).unwrap();
        let release = admit_local_installed(
            hirsel_compiler_id::IDENTITY,
            &CodeStore::new(&code),
            root,
            &local_admission_limits(),
            &NativeSemantics,
            &installed,
        )
        .unwrap();
        assert_eq!(release.recipe().prepared.as_slice(), &[prepared]);
        let recipe = release.serving_recipe().unwrap().unwrap();
        references.push((text, expected_path, clean_reads, recipe));
    }
    let clean: Vec<Vec<u8>> = references
        .iter()
        .map(|(_, path, _, _)| std::fs::read(path).unwrap())
        .collect();
    for at in 1..PATH.len() {
        let (before, after) = (&clean[PATH[at - 1]], &clean[PATH[at]]);
        let changed = changed_blocks(before, after);
        eprintln!(
            "Place changed blocks sources={sources} edit={at} program {}->{} total={} {changed:?}",
            PATH[at - 1],
            PATH[at],
            changed.values().sum::<usize>(),
        );
        // Every edit along `PATH` leaves every section's file offset and length in
        // place (including edits 8 and 9, which cross a `Spans` partition capacity).
        assert_eq!(
            hirsel_mod::Module::parse(before).unwrap().geometry().file(),
            hirsel_mod::Module::parse(after).unwrap().geometry().file(),
            "edit {at} moved a section"
        );
        for (section, &count) in &changed {
            let bound = CHANGED_BOUND
                .iter()
                .find(|(name, _)| name == section)
                .map_or(0, |&(_, bound)| bound);
            assert!(
                count <= bound,
                "edit {at} changed {count} {section} blocks, bound {bound}"
            );
        }
    }
    let caller =
        std::fs::read(input("HIRSEL_MIXED_CRANELIFT_CALLERS").join("callers.mod")).unwrap();
    let loader = place_installer().loader();
    loader.admit_module(&caller).unwrap();
    let compute = caller_entry(loader, &caller, "exercise_compute");
    let (client, server) = UnixStream::pair().unwrap();
    let mut client = BufReader::new(client);
    let log = work.join("worker.log");
    let mut child = Command::new(&driver)
        .arg("--dev-build-worker")
        .env("XDG_CACHE_HOME", work.join("dev-cache"))
        .env("HIRSEL_TRACE_REQUEST_PHASES", "1")
        .stdin(Stdio::from(OwnedFd::from(server)))
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let mut diagnostics = BufReader::new(std::fs::File::open(&log).unwrap());
    let mut previous = BTreeMap::new();
    let mut leaves = Vec::new();
    let mut calls_b = Vec::new();
    let mut live = Vec::new();
    let mut hashes = Vec::new();
    let mut starts = Vec::new();
    for (edit, &program) in PATH.iter().enumerate() {
        let (text, expected_path, clean_reads, recipe) = &references[program];
        let expected = std::fs::read(expected_path).unwrap();
        std::fs::write(fixture.join("main.hirsel"), text).unwrap();
        let output = work.join("dev.mod");
        // The worker's `RequestKind::Build` with no resident image.
        let request = (args(None, &output), serde_json::json!({ "Build": null }));
        let position = diagnostics.seek(SeekFrom::End(0)).unwrap();
        let start = hirsel_rt_kernel::tasks::clock::monotonic_ns();
        serde_json::to_writer(client.get_mut(), &request).unwrap();
        client.get_mut().write_all(b"\n").unwrap();
        let mut reply = String::new();
        client.read_line(&mut reply).unwrap();
        let mut diagnostic = || {
            diagnostics.seek(SeekFrom::Start(position)).unwrap();
            let mut trace = String::new();
            std::io::Read::read_to_string(&mut diagnostics, &mut trace).unwrap();
            trace
        };
        // An empty reply is end of file: the worker has exited, so name how.
        let exit = reply.is_empty().then(|| child.wait().unwrap());
        assert!(
            reply.contains("Built"),
            "dev reply {reply} (worker exit {exit:?}): {}",
            diagnostic()
        );
        // Call B as dev's host takes it: the launcher names the module by the
        // digest its head and table compose to, then the pack host opens the
        // file against that digest, reading the blocks its base does not hold.
        let replied = hirsel_rt_kernel::tasks::clock::monotonic_ns();
        let digest = launcher_digest(&output);
        let named = hirsel_rt_kernel::tasks::clock::monotonic_ns();
        let file = Counted {
            file: std::fs::File::open(&output).unwrap(),
            read: std::cell::Cell::new(0),
        };
        let image = PackedImage::open(place_installer(), recipe, &file, digest).unwrap();
        let admitted = hirsel_rt_kernel::tasks::clock::monotonic_ns();
        let actual = std::fs::read(&output).unwrap();
        eprintln!(
            "Place call B sources={sources} edit={edit} named_ns={} open_ns={} read_bytes={}",
            named - replied,
            admitted - named,
            file.read.get()
        );
        let trace = diagnostic();
        let selection = records(&trace, "hirsel-build-work ")
            .into_iter()
            .find_map(|r| r["library_selection"].as_str().map(str::to_owned))
            .unwrap();
        assert_eq!(
            selection,
            if sources {
                "source checked: explicit library source"
            } else {
                // L57: an installed toolchain reads the package images it shipped.
                "image used: package images"
            }
        );
        assert!(
            actual == expected,
            "bytes differ for edit {edit}, sources={sources}"
        );
        eprintln!(
            "Place admission sources={sources} edit={edit} bytes={} digest={digest}",
            actual.len()
        );
        hashes.push(digest);
        starts.push(
            hirsel_mod::Module::parse(&actual)
                .unwrap()
                .spans()
                .map(|(span, name)| (name.to_owned(), (span.start, span.length)))
                .collect::<BTreeMap<_, _>>(),
        );
        hirsel_rt_kernel::run_stop::ContainedWorker::scope(|runtime| {
            let slot = PackedSlot::new(loader);
            let staged = slot.stage(runtime, 0, &image, 64 << 20, 4 << 20).unwrap();
            let mut place = staged.publish(runtime).unwrap();
            let result = serving::served(
                runtime,
                &mut loader.worker(),
                &mut place,
                (BindingOperation::Compute, 0),
                &compute,
                7,
                hirsel_pack::loader_handle(loader).unwrap(),
            );
            assert_eq!(
                result,
                Ok(match program {
                    1..=5 => 7 + program as i64,
                    // 7 * 3 + 7 / 7 + 7 % 5 + 7 * 7 + 7 / 3.
                    7 => 75,
                    _ => 7,
                })
            );
            place.retire(runtime).unwrap();
        })
        .unwrap();
        // An edit pool retains one copy of each image it serves, so every later
        // open runs with the earlier images live.
        live.push(image);
        if (1..=5).contains(&edit) {
            let phases = records(&trace, "hirsel-request-phases ").pop().unwrap();
            let accepted = phases["start_ns"].as_u64().unwrap();
            let mark = phases["events"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["phase"] == "checked candidate")
                .unwrap()["ns"]
                .as_u64()
                .unwrap();
            let elapsed = accepted.checked_sub(start).unwrap()
                + admitted.checked_sub(accepted + mark).unwrap();
            let changed: BTreeMap<_, _> = clean_reads
                .iter()
                .filter_map(|(h, count)| {
                    let n = if h.starts_with("code/") {
                        usize::from(!previous.contains_key(h))
                    } else {
                        count.saturating_sub(previous.get(h).copied().unwrap_or(0))
                    };
                    (n > 0).then(|| (h.clone(), n))
                })
                .collect();
            let actual_reads = reads(&trace);
            eprintln!("Place leaf trace sources={sources} edit={edit} {phases}");
            let emitted = records(&trace, "hirsel-build-work ")
                .into_iter()
                .find_map(|r| r["native"]["objects_compiled"].as_u64())
                .unwrap();
            eprintln!(
                "Place leaf sources={sources} edit={edit} elapsed_ns={elapsed} changed={} read={} emitted={emitted}",
                changed.values().sum::<usize>(),
                actual_reads.values().sum::<usize>()
            );
            if changed != actual_reads {
                let extra: Vec<_> = actual_reads
                    .iter()
                    .filter(|(h, n)| changed.get(*h) != Some(*n))
                    .take(8)
                    .collect();
                let missing: Vec<_> = changed
                    .iter()
                    .filter(|(h, n)| actual_reads.get(*h) != Some(*n))
                    .take(8)
                    .collect();
                eprintln!("read difference: extra {extra:?}, missing {missing:?}");
            }
            leaves.push((elapsed, changed == actual_reads, emitted));
            calls_b.push(admitted - replied);
        }
        previous = clean_reads.clone();
    }
    drop(client);
    assert!(child.wait().unwrap().success());
    // Removing the function edit 6 added restores edit 0's bytes.
    assert_eq!(hashes[0], hashes[7]);
    assert_eq!(
        hashes[..7]
            .iter()
            .chain([&hashes[8]])
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        8
    );
    // Program 1 reached from program 0 and from the grown program 7 is one image:
    // `compute`'s cell left its size class and came back to the slot it had.
    let grown: Vec<_> = starts[1]
        .iter()
        .filter_map(|(name, &(start, length))| {
            let &(at, grown) = starts[8].get(name)?;
            (grown > length).then_some((name, start, at))
        })
        .collect();
    assert!(grown.iter().any(|(_, start, at)| start != at), "{grown:?}");
    assert_eq!(hashes[9], hashes[1]);
    assert_eq!(leaves.len(), 5);
    drop(live);
    calls_b.sort_unstable();
    let quantile = |q: usize| calls_b[(calls_b.len() * q).div_ceil(100) - 1];
    eprintln!(
        "Place call B sources={sources} live={} p50_ns={} p95_ns={}",
        hashes.len(),
        quantile(50),
        quantile(95)
    );
    leaves.sort_unstable();
    let p95 = leaves[(leaves.len() * 95).div_ceil(100) - 1].0;
    eprintln!("Place leaves sources={sources} p95_ns={p95}");
    assert!(
        leaves
            .iter()
            .all(|(_, equal, emitted)| *equal && *emitted == 1),
        "{leaves:?}"
    );
    assert!(
        p95 <= 50_000_000,
        "checked candidate to host admission {p95} ns"
    );
}

/// The programs `run` builds clean, and the order its dev worker edits through them.
const PROGRAMS: usize = 8;
const PATH: [usize; 10] = [0, 1, 2, 3, 4, 5, 6, 0, 7, 1];
/// `compute`'s body grown past the size class of every other program's.
const GROWN: &str = "Ok(x * 3u64 + x / 7u64 + x % 5u64 + x * x + x / 3u64)";
/// The most 64 KiB blocks of each section one of edits 1 to 9 of `PATH` changes
/// between clean references (`changed_blocks`); a section not named changes none.
/// Every one of these edits leaves the file layout as it was, so no block shifts
/// and a block changes only where a record in it does. Derived from what each edit
/// touches: `compute`'s member adds, drops or resizes at most three text cells (its
/// body, its overflow path, edit 6's `specialize`), and none of these straddles a
/// block. A cell that enters a class table shifts the rest of its run by one slot
/// (short at load 1/2; here one cell), and a moved cell's direct rel32 callers are
/// rewritten in place: this fixture's displaced cell has callers in five other
/// blocks. That caller term belongs to the fixture, not to placement; a cell with
/// callers in every block would change every block. So text: 3 + 5. Text fixups
/// are partitioned by text block: moving `compute` across text size classes (edits
/// 8 and 9) touches its old and new text blocks (2 partitions), and changing its
/// site-word constant between 8 B and 16 B shifts a two-cell Robin Hood run in the
/// 16-byte data class whose `Rel32Data` readers live in two other text blocks:
/// 2 + 2 = 4. A span or name record changes for each cell that moved or resized, in
/// its block's primary slot (even when crossing a power of two within primary cap),
/// and a changed name length shifts the rest of that partition across at most one
/// more file block: spans 3, names 3 + 1. Data: the edited member's literal and
/// descriptor cells, the entry and binding words that name `compute`'s identity,
/// and the revision words, in six blocks. Sites are one table in source order and
/// the edited file's rows lie in one run: two blocks.
const CHANGED_BOUND: [(&str, usize); 6] = [
    ("Text", 8),
    ("TextFixups", 4),
    ("Spans", 3),
    ("Names", 4),
    ("Data", 6),
    ("Sites", 2),
];

/// The blocks of `after` whose digest differs from `before`'s block of the same
/// section and index, counted by section.
fn changed_blocks(before: &[u8], after: &[u8]) -> BTreeMap<String, usize> {
    let old: BTreeMap<_, _> = hirsel_mod::Module::parse(before)
        .unwrap()
        .blocks()
        .map(|block| ((block.section, block.index), block.digest))
        .collect();
    let mut changed = BTreeMap::new();
    for block in hirsel_mod::Module::parse(after).unwrap().blocks() {
        if old.get(&(block.section, block.index)) != Some(&block.digest) {
            *changed.entry(format!("{:?}", block.section)).or_default() += 1;
        }
    }
    changed
}

/// The digest dev's launcher names a Place module by before its host opens it.
fn launcher_digest(module: &Path) -> hirsel_core_ids::ContentHash {
    hirsel_mod::named(&std::fs::File::open(module).unwrap())
        .unwrap()
        .1
}

/// A module file that counts the bytes the host reads from it.
struct Counted {
    file: std::fs::File,
    read: std::cell::Cell<u64>,
}

impl hirsel_mod::Source for Counted {
    fn len(&self) -> std::io::Result<u64> {
        hirsel_mod::Source::len(&self.file)
    }
    fn read_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
        self.read.set(self.read.get() + buf.len() as u64);
        self.file.read_at(buf, offset)
    }
}

#[test]
fn installed_recipe_leaf_edits() {
    run(false);
}

#[test]
fn source_recipe_leaf_edits() {
    run(true);
}

/// Laws of the Place objects a module build keeps in the user's content
/// store and emits on several threads. Oracle: a build on one thread into an
/// empty cache, as every build was before objects were stored. One cache is
/// shared by every build below, so each takes the units an earlier one kept.
/// - Parallel: edit 0 into the empty cache, on every CPU, is the serial
///   bytes. Red when members join out of unit order, or a cleanup object is
///   taken from another thread's emission of different bytes.
/// - Body: edit 1 is its serial bytes. Red when a unit's object is keyed
///   without its CoreIR body: the edited unit takes edit 0's object.
/// - Hit: edit 0 again compiles no unit and is the serial bytes. Red when
///   no stored unit is ever taken, or one is restored with wrong sites or
///   cleanup objects.
/// - Codegen: the LLVM backend over the stored Cranelift objects is its own
///   serial bytes. Red when the key omits the emission environment, which
///   also carries the target, toolchain and optimization
///   (object_key_native holds the laws for those).
#[test]
fn stored_place_objects_are_fresh_emissions() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let fixture = fixture(work);
    let original = std::fs::read_to_string(fixture.join("main.hirsel")).unwrap();
    let edit = |n: u64| {
        let text = match n {
            0 => original.clone(),
            n => original.replacen("Ok(x)", &format!("Ok(x + {n}u64)"), 1),
        };
        std::fs::write(fixture.join("main.hirsel"), text).unwrap();
    };
    let shared = work.join("shared");
    // A build on `backend` into `cache` on `jobs` threads (every CPU for
    // None): its image, and how many units it compiled.
    let build = |cache: &Path, backend: &str, jobs: Option<&str>| {
        let output = work.join("place.mod");
        let mut command = Command::new(work.join("toolchain/hirsel"));
        command
            .arg("build")
            .arg(&fixture)
            .args(["--locked", "--backend", backend, "--emit", "module"])
            .args(["--entry", "local/mixed@1/main/main", "--code-store"])
            .arg(cache.join("release"))
            .arg("-o")
            .arg(&output)
            .env("XDG_CACHE_HOME", cache.join("cache"))
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1")
            .env_remove("HIRSEL_JOBS");
        if let Some(jobs) = jobs {
            command.env("HIRSEL_JOBS", jobs);
        }
        let built = command.output().unwrap();
        let log = String::from_utf8(built.stderr).unwrap();
        assert!(built.status.success(), "{backend} build: {log}");
        let compiled = records(&log, "hirsel-build-work ")
            .into_iter()
            .find_map(|r| r["native"]["objects_compiled"].as_u64());
        (std::fs::read(output).unwrap(), compiled)
    };
    let serial = |backend: &str| {
        let cache = tempfile::tempdir_in(work).unwrap();
        build(cache.path(), backend, Some("1")).0
    };
    edit(0);
    let zero = serial("cranelift");
    assert!(
        build(&shared, "cranelift", None).0 == zero,
        "parallel edit 0"
    );
    edit(1);
    let one = serial("cranelift");
    assert!(
        build(&shared, "cranelift", None).0 == one,
        "edit 1 over edit 0's objects"
    );
    edit(0);
    let (again, compiled) = build(&shared, "cranelift", None);
    assert!(again == zero, "edit 0 from the store");
    assert_eq!(compiled, Some(0), "edit 0 again compiled units");
    let llvm = serial("llvm");
    assert!(
        build(&shared, "llvm", None).0 == llvm,
        "llvm over the cranelift objects"
    );
}
