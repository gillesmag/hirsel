//! Measure the real stdio editor and dev supervisor from the checkout root.
//! Arguments select the Hirsel executable, PIC runtime archive, sample count,
//! and a disk directory for the dev workspace and compiler caches.
#[path = "edit_latency/dev.rs"]
mod dev;
#[path = "edit_latency/editor.rs"]
mod editor;
#[path = "../../crates/hirsel-cli/src/lsp/file_uri.rs"]
mod file_uri;
#[path = "edit_latency/resources.rs"]
mod resources;
#[path = "../../crates/hirsel-cli/src/lsp/stdio_client.rs"]
mod stdio_client;

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

hirsel_guard::install!();

struct Run {
    repository: PathBuf,
    driver: PathBuf,
    runtime: PathBuf,
    dev_scratch: PathBuf,
    directory: PathBuf,
    samples: usize,
    timings: BTreeMap<&'static str, Vec<u64>>,
}

impl Run {
    fn command(&self, directory: &Path) -> Command {
        let mut command = Command::new(&self.driver);
        command
            .current_dir(directory)
            .env("XDG_CACHE_HOME", self.directory.join("cache"))
            .env("XDG_STATE_HOME", self.directory.join("state"))
            .env("XDG_RUNTIME_DIR", self.directory.join("run"));
        command
    }

    fn sample(&mut self, path: &'static str, elapsed: Duration, details: Value) {
        let ns = u64::try_from(elapsed.as_nanos()).unwrap();
        self.timings.entry(path).or_default().push(ns);
        println!("{}", json!({"path": path, "ns": ns, "details": details}));
    }
}

fn main() {
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let serving = args.first().is_some_and(|arg| arg == "--serving");
    if serving {
        args.remove(0);
    }
    let candidate = if args.first().is_some_and(|arg| arg == "--checked-candidate") {
        args.remove(0);
        Some(match args.remove(0).to_str() {
            Some("installed") => false,
            Some("source") => true,
            _ => panic!("--checked-candidate requires installed or source"),
        })
    } else {
        None
    };
    assert!(
        !serving || candidate.is_some(),
        "--serving requires --checked-candidate"
    );
    let two_saves = args.first().is_some_and(|arg| arg == "--two-saves");
    if two_saves {
        args.remove(0);
    }
    let [driver, runtime, samples, dev_scratch] = args.as_slice() else {
        eprintln!(
            "usage: edit-latency [--two-saves | [--serving] --checked-candidate installed|source] HIRSEL RUNTIME_ARCHIVE SAMPLES_PER_PATH DISK_SCRATCH_DIR"
        );
        std::process::exit(2);
    };
    let samples: usize = samples.to_str().unwrap().parse().unwrap();
    assert!(
        (two_saves && samples == 1) || (!two_saves && samples >= 2),
        "use one sample for --two-saves, or at least two samples per path",
    );
    let directory = tempfile::Builder::new()
        .prefix("edit-latency-")
        .tempdir()
        .unwrap();
    let mut run = Run {
        repository: std::env::current_dir().unwrap(),
        driver: fs::canonicalize(driver).unwrap(),
        runtime: fs::canonicalize(runtime).unwrap(),
        dev_scratch: fs::canonicalize(dev_scratch).unwrap(),
        directory: directory.path().canonicalize().unwrap(),
        samples,
        timings: BTreeMap::new(),
    };
    fs::create_dir(run.directory.join("run")).unwrap();
    if !two_saves && candidate.is_none() {
        editor::measure(&mut run);
    }
    dev::measure(&mut run, two_saves, candidate, serving);
    if two_saves {
        return;
    }
    for (path, mut timings) in run.timings {
        timings.sort_unstable();
        let n = timings.len();
        let percentile = |p: usize| timings[(n * p).div_ceil(100) - 1] as f64 / 1e6;
        println!(
            "{}",
            json!({
                "path": path, "n": n, "p50_ms": percentile(50), "p95_ms": percentile(95), "p99_ms": percentile(99)
            })
        );
    }
}

fn run_command(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}
