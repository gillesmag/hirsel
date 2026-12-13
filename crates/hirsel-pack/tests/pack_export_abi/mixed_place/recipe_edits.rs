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
    let dir = tempfile::tempdir_in(std::env::var_os("XDG_CACHE_HOME").unwrap()).unwrap();
    let work = dir.path();
    let arm = if sources { "SOURCE" } else { "INSTALLED" };
    let install = input(&format!("HIRSEL_RECIPE_{arm}_PREPARE"));
    let prefix = install.join("toolchain");
    let fixture = lock_fixture(work, &prefix);
    let driver = prefix.join("hirsel");
    let prepared = hirsel_core_driver::native::recipe_build::parse_root(
        std::fs::read_to_string(install.join("prepared"))
            .unwrap()
            .trim(),
    )
    .unwrap();
    let installed = Installed::at(&prefix).unwrap().unwrap();
    let args = |output: &Path| -> Vec<String> {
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
    let mut references = Vec::new();
    for edit in 0..PROGRAMS {
        let oracle = input(&format!("HIRSEL_RECIPE_{arm}_{}", edit / 3)).join(edit.to_string());
        let text = std::fs::read_to_string(oracle.join("main.hirsel")).unwrap();
        let code = oracle.join("release");
        let expected_path = oracle.join("place.mod");
        let clean_reads = reads(&std::fs::read_to_string(oracle.join("trace")).unwrap());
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
    for at in 1..PATH.len() {
        let before = std::fs::read(&references[PATH[at - 1]].1).unwrap();
        let after = std::fs::read(&references[PATH[at]].1).unwrap();
        let changed = changed_blocks(&before, &after);
        eprintln!(
            "Place changed blocks sources={sources} edit={at} program {}->{} total={} {changed:?}",
            PATH[at - 1],
            PATH[at],
            changed.values().sum::<usize>(),
        );
        let before = Module::parse(&before).unwrap();
        let after = Module::parse(&after).unwrap();
        assert_eq!(before.header.text_align, after.header.text_align);
        if !LEAF_EDITS.contains(&at) {
            let sizes = |module: &Module<'_>| {
                module
                    .spans()
                    .map(|(span, name)| (name.to_owned(), span.length))
                    .collect::<BTreeMap<_, _>>()
            };
            assert!(
                sizes(&before) != sizes(&after),
                "edit {at} left every function unchanged"
            );
            if before.geometry().text != after.geometry().text {
                eprintln!(
                    "edit {at} packed text {} -> {}",
                    before.geometry().text,
                    after.geometry().text
                );
                continue;
            }
        }
        assert_eq!(
            before.geometry().file(),
            after.geometry().file(),
            "edit {at} moved a section"
        );
        if LEAF_EDITS.contains(&at) {
            assert!(
                before
                    .spans()
                    .map(|(span, name)| (span.start, name))
                    .eq(after.spans().map(|(span, name)| (span.start, name))),
                "edit {at} moved a function"
            );
        }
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
        let request = (args(&output), serde_json::json!({ "Build": null }));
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
        let exit = reply.is_empty().then(|| child.wait().unwrap());
        assert!(
            reply.contains("Built"),
            "dev reply {reply} (worker exit {exit:?}): {}",
            diagnostic()
        );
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
                    1..=5 | 8 => 7 + program as i64,
                    7 => 75,
                    _ => 7,
                })
            );
            place.retire(runtime).unwrap();
        })
        .unwrap();
        live.push(image);
        if LEAF_EDITS.contains(&edit) {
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
    assert_eq!(hashes[0], hashes[7]);
    assert_eq!(
        hashes[..7]
            .iter()
            .chain([&hashes[8], &hashes[10]])
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        PROGRAMS
    );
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

const PROGRAMS: usize = 9;
const PATH: [usize; 11] = [0, 1, 2, 3, 4, 5, 6, 0, 7, 1, 8];
const LEAF_EDITS: [usize; 5] = [2, 3, 4, 5, 10];

const CHANGED_BOUND: [(&str, usize); 6] = [
    ("Text", 8),
    ("TextFixups", 4),
    ("Spans", 3),
    ("Names", 4),
    ("Data", 6),
    ("Sites", 2),
];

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

fn launcher_digest(module: &Path) -> hirsel_core_ids::ContentHash {
    hirsel_mod::named(&std::fs::File::open(module).unwrap())
        .unwrap()
        .1
}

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

#[test]
fn stored_place_objects_are_fresh_emissions() {
    let _alone = alone();
    let dir = tempfile::tempdir_in(std::env::var_os("XDG_CACHE_HOME").unwrap()).unwrap();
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
    let build = |backend: &str| {
        let output = work.join("place.mod");
        let mut command = Command::new(work.join("toolchain/hirsel"));
        command
            .arg("build")
            .arg(&fixture)
            .args(["--locked", "--backend", backend, "--emit", "module"])
            .args(["--entry", "local/mixed@1/main/main", "--code-store"])
            .arg(shared.join("release"))
            .arg("-o")
            .arg(&output)
            .env("XDG_CACHE_HOME", shared.join("cache"))
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1")
            .env_remove("HIRSEL_JOBS");
        let built = command.output().unwrap();
        let log = String::from_utf8(built.stderr).unwrap();
        assert!(built.status.success(), "{backend} build: {log}");
        let compiled = records(&log, "hirsel-build-work ")
            .into_iter()
            .find_map(|r| r["native"]["objects_compiled"].as_u64());
        (std::fs::read(output).unwrap(), compiled)
    };
    let serial = |name| std::fs::read(input(name).join("place.mod")).unwrap();
    edit(0);
    let zero = serial("HIRSEL_SERIAL_CRANELIFT_0");
    assert!(build("cranelift").0 == zero, "parallel edit 0");
    edit(1);
    let one = serial("HIRSEL_SERIAL_CRANELIFT_1");
    assert!(build("cranelift").0 == one, "edit 1 over edit 0's objects");
    edit(0);
    let (again, compiled) = build("cranelift");
    assert!(again == zero, "edit 0 from the store");
    assert_eq!(compiled, Some(0), "edit 0 again compiled units");
    let llvm = serial("HIRSEL_SERIAL_LLVM_0");
    assert!(build("llvm").0 == llvm, "llvm over the cranelift objects");
}
