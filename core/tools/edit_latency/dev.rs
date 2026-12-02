use super::{Run, resources::Resources, run_command};
use hirsel_host_tools::monotonic_ns;
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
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
    resources: Option<Resources>,
}

struct Attempt {
    elapsed: Duration,
    receipt: Value,
    work: Value,
    phases: Vec<Value>,
    client: Value,
    resources: Option<Value>,
}

impl Dev {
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
            // The first Serving generation announces each bound service once.
            if record["kind"] != "address" {
                return (observed, record);
            }
        }
    }

    fn attempt(&mut self, run: &Run, start: u64, expected: &str) -> Attempt {
        self.sequence += 1;
        let sequence = self.sequence.to_string();
        let (building, begin) = self.record();
        let serving_generation = (expected == "Activated").then(|| {
            let (_, serving) = self.record();
            assert_eq!(serving["kind"], "event", "{serving}");
            assert!(serving["operation"].is_null(), "{serving}");
            assert_eq!(serving["payload"]["state"], "Serving", "{serving}");
            serving["payload"]["generation"].clone()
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
        assert_eq!(begin["payload"]["active"], self.active, "{begin}");
        assert_eq!(terminal["kind"], "event", "{terminal}");
        assert_eq!(terminal["operation"], sequence, "{terminal}");
        assert_eq!(receipt["attempted"], *attempted, "{terminal}");
        assert_eq!(receipt["state"], expected, "{terminal}\n{notes}");

        // Select the edit independently with dev's disk identity. The stream
        // supplies the timestamp. Waiting here cannot enter that interval.
        let (code, wait) = response(
            run.command(self.source.parent().unwrap())
                .args(["dev", "wait", "--json"]),
        );
        assert_eq!(code, i32::from(expected == "Failed"), "{wait}");
        assert_eq!(wait["result"]["attempted"], *attempted, "{wait}");
        for field in ["active", "superseded", "state"] {
            assert_eq!(wait["result"][field], receipt[field], "{wait}");
        }
        if let Some(serving_generation) = serving_generation {
            let active = &receipt["active"];
            assert!(active["release"].is_string(), "{terminal}");
            assert!(serving_generation.is_string(), "{terminal}");
            assert_eq!(active["generation"], serving_generation, "{terminal}");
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

        if expected == "Unchanged" {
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
        if let Some(resources) = &resources {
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
            work: Value::Object(work),
            phases,
            client: json!({"start_ns": start, "building_ns": building, "terminal_ns": end}),
            resources,
        }
    }

    fn save(&mut self, run: &Run, source: &str, expected: &str) -> Attempt {
        let mut file = tempfile::NamedTempFile::new_in(self.source.parent().unwrap()).unwrap();
        std::io::Write::write_all(&mut file, source.as_bytes()).unwrap();
        let start = monotonic_ns().unwrap();
        file.persist(&self.source).unwrap();
        self.attempt(run, start, expected)
    }

    fn finish(&mut self) {
        run_command(&mut self.stop);
        let (_, end) = self.record();
        assert_eq!(end["kind"], "end", "{end}");
        assert!(self.child.wait().unwrap().success(), "{end}");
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

pub(super) fn measure(run: &mut Run, two_saves: bool, candidate: Option<bool>) {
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
    let log = workspace.join("dev.log");
    let mut command = run.command(&project);
    command.args(["dev", "--json", "--backend", "cranelift"]);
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
        resources,
    };
    let initial = dev.attempt(run, start, "Activated");
    if let Some(source_libraries) = candidate {
        let mut text = fs::read_to_string(&dev.source).unwrap();
        // Keep the query and transact bodies independently warm. Each save
        // changes just one body's checked input, and creates a fresh local.
        let mut query =
            "runner.table_answer(\"notes\", tables.notes, Unbounded, Unbounded)".to_owned();
        let mut transact = "Ok(id)".to_owned();
        assert_eq!(text.matches(&query).count(), 1);
        // The earlier helper returns edit.id. The registered write ends in Ok(id).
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

        // A distinct entry value makes this a real link miss. Both paths
        // activate a candidate through the same supervisor.
        let attempt = dev.save(run, &release(10 + i), "Activated");
        assert_eq!(attempt.work["native"]["linked"], true, "{}", attempt.work);
        sample(run, "dev_relink_activation", attempt);

        let attempt = dev.save(run, "pub fn broken(", "Failed");
        sample(run, "dev_refusal", attempt);
    }
    dev.finish();
}
