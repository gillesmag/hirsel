use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) struct Resources {
    cgroup_peak: File,
    exits: BufReader<File>,
    exit_path: PathBuf,
    preload: PathBuf,
}

impl Resources {
    pub(super) fn new(directory: &Path) -> Self {
        let relative = fs::read_to_string("/proc/self/cgroup").unwrap();
        let group = relative
            .lines()
            .find_map(|line| line.strip_prefix("0::/"))
            .expect("dev canary needs a cgroup v2 scope");
        let cgroup = Path::new("/sys/fs/cgroup").join(group);
        let cgroup_peak =
            File::open(cgroup.join("memory.peak")).expect("dev canary needs cgroup memory.peak");
        let exit_path = directory.join("child-rusage.log");
        File::create(&exit_path).unwrap();
        Self {
            cgroup_peak,
            exits: BufReader::new(File::open(&exit_path).unwrap()),
            exit_path,
            preload: fs::canonicalize(std::env::var_os("HIRSEL_CANARY_RUSAGE_LIBRARY").unwrap())
                .unwrap(),
        }
    }

    pub(super) fn configure(&self, command: &mut Command) {
        command
            .env("LD_PRELOAD", &self.preload)
            .env("HIRSEL_CANARY_RUSAGE_LOG", &self.exit_path);
    }

    pub(super) fn reset(&mut self, supervisor: Option<u32>) {
        self.exits.seek(SeekFrom::End(0)).unwrap();
        if let Some(pid) = supervisor {
            for member in persistent_processes(pid) {
                fs::write(format!("/proc/{member}/clear_refs"), "5\n").unwrap();
            }
        }
    }

    pub(super) fn sample(&mut self, supervisor: u32) -> Value {
        let persistent = persistent_processes(supervisor)
            .into_iter()
            .map(rss)
            .collect::<Vec<_>>();
        assert_eq!(
            persistent.len(),
            2,
            "expected the supervisor and live compiler worker"
        );
        let mut links = Vec::new();
        loop {
            let mut line = String::new();
            if self.exits.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let fields = line.split_whitespace().collect::<Vec<_>>();
            if let [_, pid, amount, "ld.lld"] = fields.as_slice() {
                links.push(json!({"pid": pid.parse::<u32>().unwrap(), "peak_rss_kib": amount.parse::<u64>().unwrap()}));
            }
        }
        let maximum = persistent
            .iter()
            .chain(&links)
            .map(|sample| sample["peak_rss_kib"].as_u64().unwrap())
            .max()
            .unwrap();
        let mut peak_bytes = String::new();
        self.cgroup_peak.seek(SeekFrom::Start(0)).unwrap();
        self.cgroup_peak.read_to_string(&mut peak_bytes).unwrap();
        json!({"peak_rss_kib":maximum, "cgroup_peak_bytes":peak_bytes.trim().parse::<u64>().unwrap(),
               "cgroup_peak_scope":"supervisor lifetime",
               "supervisor_and_compiler":persistent,"linker_exits":links})
    }
}

fn persistent_processes(supervisor: u32) -> Vec<u32> {
    let children =
        fs::read_to_string(format!("/proc/{supervisor}/task/{supervisor}/children")).unwrap();
    let mut pids = vec![supervisor];
    for pid in children.split_whitespace() {
        if fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|args| {
            args.split(|&byte| byte == 0)
                .any(|arg| arg == b"--dev-build-worker")
        }) {
            pids.push(pid.parse().unwrap());
        }
    }
    pids
}

fn rss(pid: u32) -> Value {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let high = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    json!({"pid":pid, "peak_rss_kib":high})
}
