use super::{Run, resources::Resources, run_command};
use hirsel_host_tools::monotonic_ns;
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Output, Stdio};
use std::time::Duration;

const PLACE: &str = include_str!("../../../crates/hirsel-cli/src/testdata/dev_place.hirsel");

struct Dev {
    child: Child,
    stop: Command,
    output: BufReader<ChildStdout>,
    log: BufReader<File>,
    source: PathBuf,
    sequence: u64,
    active: Value,
    serving: Value,
    resources: Option<Resources>,
    /// Whether the compiler prints `hirsel-build-work` and
    /// `hirsel-request-phases`, fixed by the first attempt. A release
    /// compiler built without `-c hirsel.dev_diagnostics=true` ignores
    /// `HIRSEL_TRACE_REQUEST_PHASES` and prints neither.
    traced: Option<bool>,
}

struct Attempt {
    elapsed: Duration,
    receipt: Value,
    work: Value,
    phases: Vec<Value>,
    traced: bool,
    client: Value,
    resources: Option<Value>,
}

impl Dev {
    fn require_trace(&self, mode: &str) {
        assert!(
            self.traced == Some(true),
            "{mode} needs the compiler's request trace; build it with -c hirsel.dev_diagnostics=true"
        );
    }

    fn record(&mut self) -> (u64, Value) {
        loop {
            let mut line = String::new();
            assert_ne!(
                self.output.read_line(&mut line).unwrap(),
                0,
                "dev stream ended"
            );
            let observed = monotonic_ns().unwrap();
            let record: Value = serde_json::from_str(&line).unwrap();
            if record["kind"] == "event"
                && record["operation"].is_null()
                && record["payload"]["event"] == "address"
            {
                continue;
            }
            return (observed, record);
        }
    }

    fn attempt(&mut self, run: &Run, start: u64, expected: &str) -> Attempt {
        self.attempt_with_live(run, start, expected, || {})
    }

    fn attempt_with_live(
        &mut self,
        run: &Run,
        start: u64,
        expected: &str,
        live: impl FnOnce(),
    ) -> Attempt {
        self.sequence += 1;
        let sequence = self.sequence.to_string();
        let (building, begin) = self.record();
        let serving_generation = (expected == "Activated").then(|| {
            let (_, serving) = self.record();
            if serving["kind"] != "event"
                || !serving["operation"].is_null()
                || serving["payload"]["state"] != "Serving"
            {
                let mut notes = String::new();
                self.log.read_to_string(&mut notes).unwrap();
                panic!("expected Serving, got {serving}\n{notes}");
            }
            let generation = serving["payload"]["generation"].clone();
            self.serving = serving["payload"].clone();
            live();
            generation
        });
        let (end, terminal) = self.record();
        let resources = self
            .resources
            .as_mut()
            .map(|resources| resources.sample(self.child.id()));
        let mut work = serde_json::Map::new();
        let mut phases = Vec::new();
        let mut notes = String::new();
        loop {
            let mut line = String::new();
            if self.log.read_line(&mut line).unwrap() == 0 {
                break;
            }
            if let Some(json) = line.strip_prefix("hirsel-build-work ") {
                let entry: serde_json::Map<String, Value> = serde_json::from_str(json).unwrap();
                for (name, value) in entry {
                    assert!(work.insert(name, value).is_none(), "{line}");
                }
            } else if let Some(json) = line.strip_prefix("hirsel-request-phases ") {
                phases.push(serde_json::from_str(json).unwrap());
            }
            notes.push_str(&line);
        }

        let attempted = &begin["payload"]["attempted"];
        let receipt = &terminal["payload"];
        assert_eq!(begin["payload"]["state"], "Building", "{begin}");
        assert_eq!(begin["operation"], sequence, "{begin}");
        assert_eq!(attempted["sequence"], sequence, "{begin}");
        assert!(attempted["edit"].is_string(), "{begin}");
        assert!(attempted.get("generation").is_none(), "{begin}");
        assert_eq!(begin["payload"]["active"], self.active, "{begin}");
        assert_eq!(terminal["kind"], "event", "{terminal}");
        assert_eq!(terminal["operation"], sequence, "{terminal}");
        let generation = &receipt["attempted"]["generation"];
        let number = generation
            .as_str()
            .and_then(|text| text.parse::<std::num::NonZeroU64>().ok())
            .unwrap_or_else(|| panic!("expected a candidate generation: {terminal}"));
        assert_eq!(*generation, number.to_string(), "{terminal}");
        assert_ne!(*generation, self.active["generation"], "{terminal}");
        let mut selected = attempted.clone();
        selected["generation"] = generation.clone();
        assert_eq!(receipt["attempted"], selected, "{terminal}");
        assert_eq!(receipt["state"], expected, "{terminal}\n{notes}");

        let (code, wait) = response(
            run.command(self.source.parent().unwrap())
                .args(["dev", "wait", "--json"]),
        );
        assert_eq!(code, i32::from(expected == "Failed"), "{wait}");
        assert_eq!(wait["result"]["attempted"], selected, "{wait}");
        for field in ["active", "superseded", "state"] {
            assert_eq!(wait["result"][field], receipt[field], "{wait}");
        }
        if let Some(serving_generation) = serving_generation {
            let active = &receipt["active"];
            assert!(active["release"].is_string(), "{terminal}");
            assert!(serving_generation.is_string(), "{terminal}");
            assert_eq!(active["generation"], serving_generation, "{terminal}");
            assert_eq!(*generation, serving_generation, "{terminal}");
            assert_ne!(
                active["generation"], self.active["generation"],
                "{terminal}"
            );
            assert_eq!(receipt["superseded"], self.active, "{terminal}");
            self.active = active.clone();
        } else {
            assert!(receipt["superseded"].is_null(), "{terminal}");
            assert_eq!(receipt["active"], self.active, "{terminal}");
        }
        if expected != "Activated" || resources.is_some() {
            let (code, ready) = response(run.command(self.source.parent().unwrap()).args([
                "status",
                "--context",
                "dev",
                "--ready",
                "--json",
            ]));
            assert_eq!(code, 0, "{ready}");
            assert_eq!(ready["result"]["active"], self.active, "{ready}");
        }

        let traced = *self
            .traced
            .get_or_insert(!work.is_empty() || !phases.is_empty());
        if !traced {
            assert!(work.is_empty() && phases.is_empty(), "{notes}");
        } else if expected == "Unchanged" {
            assert!(
                work.iter().all(|(name, value)| {
                    name == "code_objects_read" && value.as_array().is_some_and(Vec::is_empty)
                }),
                "{notes}"
            );
        } else {
            assert!(work.contains_key("parsed_bytes"), "{notes}");
            if expected == "Activated" {
                assert!(work["native"]["linked"].is_boolean(), "{notes}");
            }
        }
        if traced && let Some(resources) = &resources {
            let linked = work
                .get("native")
                .and_then(|native| native["linked"].as_bool())
                .unwrap_or(false);
            assert_eq!(
                linked,
                !resources["linker_exits"].as_array().unwrap().is_empty(),
                "{resources}"
            );
        }
        Attempt {
            elapsed: Duration::from_nanos(end - start),
            receipt: receipt.clone(),
            work: if traced {
                Value::Object(work)
            } else {
                Value::Null
            },
            phases,
            traced,
            client: json!({"start_ns": start, "building_ns": building, "terminal_ns": end}),
            resources,
        }
    }

    fn save(&mut self, run: &Run, source: &str, expected: &str) -> Attempt {
        self.save_with_live(run, source, expected, || {})
    }

    fn save_with_live(
        &mut self,
        run: &Run,
        source: &str,
        expected: &str,
        live: impl FnOnce(),
    ) -> Attempt {
        let mut file = tempfile::NamedTempFile::new_in(self.source.parent().unwrap()).unwrap();
        std::io::Write::write_all(&mut file, source.as_bytes()).unwrap();
        let start = monotonic_ns().unwrap();
        file.persist(&self.source).unwrap();
        self.attempt_with_live(run, start, expected, live)
    }

    fn finish(&mut self) {
        run_command(&mut self.stop);
        let (_, end) = self.record();
        assert_eq!(end["kind"], "end", "{end}");
        assert!(self.child.wait().unwrap().success(), "{end}");
    }

    fn check_packed(&self) {
        let generation = self.serving["generation"].as_str().unwrap();
        let image = self
            .source
            .parent()
            .unwrap()
            .join(".hirsel-dev/gen")
            .join(generation)
            .join("place");
        let mut signature = [0; hirsel_mod::MAGIC.len()];
        File::open(&image)
            .unwrap()
            .read_exact(&mut signature)
            .unwrap();
        assert_eq!(signature, hirsel_mod::MAGIC, "{}", image.display());
    }
}

impl Drop for Dev {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            if !self.stop.status().is_ok_and(|status| status.success()) {
                let _ = self.child.kill();
            }
            let _ = self.child.wait();
        }
    }
}

fn response(command: &mut Command) -> (i32, Value) {
    let Output {
        status,
        stdout,
        stderr,
    } = command.output().unwrap();
    let value = serde_json::from_slice(&stdout).unwrap_or_else(|error| {
        panic!(
            "{command:?}: {error}\n{}\n{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        )
    });
    (status.code().unwrap(), value)
}

fn release(revision: usize) -> String {
    PLACE.replace(
        "DEV_FIXTURE_RELEASE: u64 = 0u64",
        &format!("DEV_FIXTURE_RELEASE: u64 = {revision}u64"),
    )
}

fn sample(run: &mut Run, path: &'static str, attempt: Attempt) {
    let mut details = json!({
        "receipt": attempt.receipt,
        "work": attempt.work,
        "phases": attempt.phases,
        "traced": attempt.traced,
        "client": attempt.client,
    });
    if let Some(resources) = attempt.resources {
        details["resources"] = resources;
    }
    run.sample(path, attempt.elapsed, details);
}

fn begin_phase(path: &str, resources: &mut Resources, supervisor: Option<u32>) {
    resources.reset(supervisor);
    println!("{}", json!({"phase":path, "status":"begin"}));
}

pub(super) fn measure(run: &mut Run, two_saves: bool, candidate: Option<bool>, serving: bool) {
    let mut resources = two_saves.then(|| Resources::new(&run.directory));
    if let Some(resources) = &mut resources {
        begin_phase("dev_initial", resources, None);
    }
    let fixture = run.repository.join("crates/hirsel-cli/src/testdata");
    let scratch = tempfile::Builder::new()
        .prefix("edit-latency-dev-")
        .tempdir_in(&run.dev_scratch)
        .unwrap();
    let workspace = scratch.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let (project, source) = if candidate.is_some() {
        run_command(run.command(&workspace).args(["new", "app", "--place"]));
        let project = workspace.join("app");
        let source = project.join("main.hirsel");
        (project, source)
    } else {
        run_command(
            Command::new("/bin/sh")
                .arg(fixture.join("dev_fixture.sh"))
                .arg(run.repository.join("core"))
                .arg(&fixture)
                .arg(&workspace),
        );

        let project = workspace.join("runner");
        let source = project.join("dev_place.hirsel");

        (project, source)
    };
    if serving {
        let text = fs::read_to_string(&source).unwrap();
        let text = replace_once(
            &text,
            "Result[runner.Answer[()], Capacity] {\n    runner.table_answer(\"notes\", tables.notes, Unbounded, Unbounded)",
            "Result[runner.Answer[u32], Capacity] {\n    let runner.Answer(covers: take covers, ..) = runner.table_answer(\"notes\", tables.notes, Unbounded, Unbounded)?\n    Ok(runner.Answer(value: 0u32, covers: take covers))",
        );
        let text = replace_once(
            &text,
            "    let id = runner.with_rows",
            "    if edit.id != 0u32 { return Error(Invalid) }\n    let id = runner.with_rows",
        );
        let text = replace_once(
            &text,
            "        put_note(mut rows, tables, caller, edit)",
            "        let existing = store.fetch(rows, tables.notes, edit.id) ?=> |_| Store\n        if let Some(_) = existing { return Error(Invalid) }\n        put_note(mut rows, tables, caller, edit)",
        );
        fs::write(&source, text).unwrap();
    }
    let store = workspace.join("store");
    let log = workspace.join("dev.log");
    let mut command = run.command(&project);
    command.args(["dev", "--json", "--backend", "cranelift"]);
    if serving {
        command.arg("--store").arg(&store);
        if let Some(host) = std::env::var_os("HIRSEL_EDIT_LATENCY_PLATFORM_HOST") {
            command.arg("--platform-host").arg(host);
        }
    }
    if candidate.is_none() {
        command.args(["--set", "place.n_place=8388608"]);
    }
    if candidate != Some(false) {
        let libraries = if candidate.is_some() {
            run.repository.join("core")
        } else {
            workspace.join("libraries")
        };
        command
            .args(["--source-core", "--source-std", "--runtime"])
            .arg(&run.runtime)
            .arg("--libraries")
            .arg(libraries);
    }
    if candidate.is_some() {
        command.args(["--", "--origin", "{origin}"]);
    }
    command
        .env("XDG_CACHE_HOME", scratch.path().join("cache"))
        .env("XDG_STATE_HOME", scratch.path().join("state"))
        .env("HIRSEL_TRACE_REQUEST_PHASES", "1")
        .stdout(Stdio::piped())
        .stderr(File::create(&log).unwrap());
    if let Some(resources) = &resources {
        resources.configure(&mut command);
    }

    let start = monotonic_ns().unwrap();
    let mut child = command.spawn().unwrap();
    let output = BufReader::new(child.stdout.take().unwrap());
    let mut stop = run.command(&project);
    stop.args(["dev", "stop", "--json"]).stdout(Stdio::null());
    let mut dev = Dev {
        child,
        stop,
        output,
        log: BufReader::new(File::open(log).unwrap()),
        source,
        sequence: 0,
        active: Value::Null,
        serving: Value::Null,
        resources,
        traced: None,
    };
    let initial = dev.attempt(run, start, "Activated");
    if serving {
        sample(run, "dev_initial", initial);
        serve_edits(run, dev, candidate.unwrap(), store);
        return;
    }
    if let Some(source_libraries) = candidate {
        dev.require_trace("--checked-candidate without --serving");
        let mut text = fs::read_to_string(&dev.source).unwrap();
        let mut query =
            "runner.table_answer(\"notes\", tables.notes, Unbounded, Unbounded)".to_owned();
        let mut transact = "Ok(id)".to_owned();
        assert_eq!(text.matches(&query).count(), 1);
        assert_eq!(text.matches(&transact).count(), 1);
        for revision in 1..=run.samples + 1 {
            for (scenario, previous, replacement) in [
                (
                    "query",
                    &mut query,
                    format!(
                        "let floor_{revision} = {revision}u32\n    runner.table_answer(\"notes\", tables.notes, Included(floor_{revision}), Unbounded)"
                    ),
                ),
                (
                    "transact",
                    &mut transact,
                    format!("let reply_{revision} = id + {revision}u32\n    Ok(reply_{revision})"),
                ),
            ] {
                text = text.replacen(previous.as_str(), &replacement, 1);
                *previous = replacement;
                let attempt = dev.save(run, &text, "Activated");
                let trace = attempt
                    .phases
                    .iter()
                    .find(|trace| {
                        trace["events"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|e| e["phase"] == "checked candidate")
                    })
                    .unwrap();
                let mark = trace["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|e| e["phase"] == "checked candidate")
                    .unwrap();
                let checked = trace["start_ns"].as_u64().unwrap() + mark["ns"].as_u64().unwrap();
                let saved = attempt.client["start_ns"].as_u64().unwrap();
                let path = match (source_libraries, scenario) {
                    (true, "query") => "source_query_checked",
                    (true, _) => "source_transact_checked",
                    (false, "query") => "installed_query_checked",
                    (false, _) => "installed_transact_checked",
                };
                let expected = if source_libraries {
                    "source checked: explicit library source"
                } else {
                    "image used: installed std product"
                };
                assert_eq!(
                    attempt.work["library_selection"], expected,
                    "{}",
                    attempt.work
                );
                if revision > 1 {
                    run.sample(path, Duration::from_nanos(checked - saved), json!({"work": attempt.work, "phases": attempt.phases, "client": attempt.client}));
                    assert_eq!(attempt.work["parse_misses"], 1, "{}", attempt.work);
                    assert_eq!(attempt.work["body_checks"], 1, "{}", attempt.work);
                    assert!(attempt.work["parse_retained_bytes"].as_u64().unwrap() <= 128 << 20);
                }
            }
        }
        dev.finish();
        return;
    }
    dev.require_trace("the dev activation paths");
    let original = release(0);
    if two_saves {
        assert_eq!(initial.work["native"]["linked"], true, "{}", initial.work);
        sample(run, "dev_initial", initial);
        begin_phase(
            "dev_unchanged",
            dev.resources.as_mut().unwrap(),
            Some(dev.child.id()),
        );
        let unchanged = dev.save(run, &original, "Unchanged");
        sample(run, "dev_unchanged", unchanged);
        begin_phase(
            "dev_relink_activation",
            dev.resources.as_mut().unwrap(),
            Some(dev.child.id()),
        );
        let relink = dev.save(run, &release(10), "Activated");
        assert_eq!(relink.work["native"]["linked"], true, "{}", relink.work);
        sample(run, "dev_relink_activation", relink);
        dev.finish();
        return;
    }
    let warmed = release(2);

    // Rewrite byte-identical input so the watcher's edit identity changes.
    for _ in 0..run.samples {
        let attempt = dev.save(run, &original, "Unchanged");
        sample(run, "dev_unchanged", attempt);
    }
    dev.save(run, &warmed, "Activated");
    dev.save(run, &original, "Activated");

    for i in 0..run.samples {
        let attempt = dev.save(run, &warmed, "Activated");
        assert_eq!(attempt.work["native"]["linked"], false, "{}", attempt.work);
        sample(run, "dev_cached_activation", attempt);

        // A new source snapshot keeps the same recipe. Switch away first
        // so this save has to activate the cached executable again.
        let attempt = dev.save(run, &original, "Activated");
        assert_eq!(attempt.work["native"]["linked"], false, "{}", attempt.work);
        let respelled = format!("{warmed}\n// Save {i}\n");
        let attempt = dev.save(run, &respelled, "Activated");
        assert_eq!(attempt.work["native"]["linked"], false, "{}", attempt.work);
        sample(run, "dev_recipe_cached_activation", attempt);

        let attempt = dev.save(run, &release(10 + i), "Activated");
        assert_eq!(attempt.work["native"]["linked"], true, "{}", attempt.work);
        sample(run, "dev_relink_activation", attempt);

        let attempt = dev.save(run, "pub fn broken(", "Failed");
        sample(run, "dev_refusal", attempt);
    }
    dev.finish();
}

fn replace_once(text: &str, old: &str, new: &str) -> String {
    assert_eq!(text.matches(old).count(), 1, "fixture should contain {old}");
    text.replacen(old, new, 1)
}

struct Probe {
    address: String,
    credential: String,
    project: PathBuf,
}

impl Probe {
    fn refresh_credential(&mut self, run: &Run) {
        let token = run
            .command(&self.project)
            .args(["dev", "token"])
            .output()
            .unwrap();
        assert!(token.status.success());
        self.credential = String::from_utf8(token.stdout)
            .unwrap()
            .trim()
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect();
    }

    fn call(&self, run: &Run, args: &[&str]) -> Result<Value, String> {
        let output = run
            .command(&self.project)
            .args([
                "call",
                "--url",
                &self.address,
                "--set",
                "cli.call_timeout_ms=1000",
                "--credential-env",
                "HIRSEL_EDIT_LATENCY_CREDENTIAL",
                "--",
            ])
            .args(args)
            .env("HIRSEL_EDIT_LATENCY_CREDENTIAL", &self.credential)
            .output()
            .unwrap();
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned());
        }
        serde_json::from_slice(&output.stdout).map_err(|error| error.to_string())
    }

    fn observe(&self, run: &Run, write: bool, revision: usize) -> u64 {
        let id = revision.to_string();
        let args = if write {
            vec!["main/write_note", "--id", &id, "--text", &id]
        } else {
            vec!["main/notes"]
        };
        let value = self
            .call(run, &args)
            .unwrap_or_else(|error| panic!("no public reply for edit {revision}: {error}"));
        let replied = monotonic_ns().unwrap();
        if write {
            assert_eq!(value["tag"], "Returned", "{value}");
            assert_eq!(value["value"], json!({"tag":"Ok", "value":revision}));
        } else {
            assert_eq!(value["tag"], "Cut", "{value}");
            assert_eq!(value["value"], revision, "{value}");
        }
        replied
    }
}

fn serve_edits(run: &mut Run, mut dev: Dev, source_libraries: bool, store: PathBuf) {
    use std::os::unix::fs::MetadataExt;
    let initial = dev.serving.clone();
    let listener = initial["listen"].as_str().unwrap();
    let supervisor = dev.child.id();
    assert!(initial["pid"].as_u64().unwrap() > 0);
    dev.check_packed();
    let mut probe = Probe {
        address: format!("ws://{listener}/hirsel"),
        credential: String::new(),
        project: dev.source.parent().unwrap().to_owned(),
    };
    let lock = store.join("fleet/catalog/LOCK");
    let inode = fs::metadata(&lock).unwrap().ino();
    let mut text = fs::read_to_string(&dev.source).unwrap();
    probe.refresh_credential(run);
    probe.observe(run, false, 0);
    assert!(run.samples < 128, "the starter has 128 unique write keys");
    for revision in 1..=run.samples + 1 {
        let unchanged = dev.save(run, &text, "Unchanged");
        if revision > 1 {
            sample(run, "dev_unchanged", unchanged);
        }
        for (write, previous, next) in [
            (
                false,
                format!("value: {}u32, covers: take covers", revision - 1),
                format!("value: {revision}u32, covers: take covers"),
            ),
            (
                true,
                format!("if edit.id != {}u32 {{", revision - 1),
                format!("if edit.id != {revision}u32 {{"),
            ),
        ] {
            text = replace_once(&text, &previous, &next);
            probe.refresh_credential(run);
            let (attempt, probe_started, replied) = std::thread::scope(|scope| {
                let (ready, wait) = std::sync::mpsc::channel();
                let (probe, run) = (&probe, &*run);
                let live = scope.spawn(move || {
                    wait.recv().expect("dev ended before its Serving event");
                    let started = monotonic_ns().unwrap();
                    (started, probe.observe(run, write, revision))
                });
                let attempt = dev.save_with_live(run, &text, "Activated", move || {
                    ready.send(()).unwrap();
                });
                let (started, replied) = live.join().unwrap();
                (attempt, started, replied)
            });
            assert_eq!(initial["pid"], dev.serving["pid"]);
            assert_eq!(initial["listen"], dev.serving["listen"]);
            assert_eq!(fs::metadata(&lock).unwrap().ino(), inode);
            assert!(!probe.project.join("LOCK").exists());
            dev.check_packed();
            if attempt.traced {
                assert_eq!(attempt.work["parse_misses"], 1, "{}", attempt.work);
                assert_eq!(attempt.work["body_checks"], 1, "{}", attempt.work);
                assert_eq!(
                    attempt.work["library_selection"],
                    if source_libraries {
                        "source checked: explicit library source"
                    } else {
                        "image used: package images"
                    }
                );
            }
            for trace in &attempt.phases {
                let events = trace["events"].as_array().unwrap();
                assert!(
                    !events
                        .iter()
                        .any(|event| event["phase"] == "executable link"),
                    "{trace}"
                );
            }
            if write {
                let query = probe.call(run, &["main/notes"]).unwrap();
                let id = revision.to_string();
                let rows = query["rows"].as_array().unwrap();
                assert_eq!(
                    rows.iter()
                        .filter(|row| row["value"]["value"]["text"] == id)
                        .count(),
                    1
                );
            }
            let launcher = attempt.traced.then(|| {
                let launcher = attempt
                    .phases
                    .iter()
                    .find(|trace| trace["pid"] == supervisor)
                    .expect("the dev launcher reported phases");
                (launcher, phase_ns(launcher, "resident published", "mark"))
            });
            if revision == 1 {
                continue;
            }
            let saved = attempt.client["start_ns"].as_u64().unwrap();
            let done = attempt.client["terminal_ns"].as_u64().unwrap().max(replied);
            let (serving, total) = if write {
                ("transact_serving", "transact_total")
            } else {
                ("query_serving", "query_total")
            };
            let mut details = json!({"receipt":attempt.receipt, "work":attempt.work,
                "phases":attempt.phases, "traced":attempt.traced, "client":attempt.client,
                "reply_ns":replied, "probe_started_ns":probe_started,
                "pid":dev.serving["pid"], "listener":listener, "store_lock_inode":inode});
            if let Some((launcher, published)) = launcher {
                let admitted = phase_ns(launcher, "assemble/admit", "end");
                let activated = phase_ns(launcher, "activate", "end");
                let compiler = attempt
                    .phases
                    .iter()
                    .find(|trace| trace["pid"] != supervisor)
                    .expect("the dev compiler reported phases");
                let checked = phase_ns(compiler, "checked candidate", "mark");
                assert!(saved <= checked && checked <= admitted);
                assert!(admitted <= published && published <= activated && activated <= done);
                details["checked_ns"] = json!(checked);
                details["admitted_ns"] = json!(admitted);
                details["activated_ns"] = json!(activated);
                run.sample(
                    serving,
                    Duration::from_nanos(done - admitted),
                    details.clone(),
                );
            }
            run.sample(total, Duration::from_nanos(done - saved), details);
        }
    }
    dev.finish();
}

fn phase_ns(trace: &Value, phase: &str, boundary: &str) -> u64 {
    let events = trace["events"].as_array().unwrap();
    let event = events
        .iter()
        .find(|event| event["phase"] == phase && event["boundary"] == boundary)
        .unwrap_or_else(|| panic!("missing {phase} {boundary}: {trace}"));
    trace["start_ns"].as_u64().unwrap() + event["ns"].as_u64().unwrap()
}
