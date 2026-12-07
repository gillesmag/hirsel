//! Exercise the resident worker before Stage, when the preceding Place is still serving.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::{fs, net::Shutdown};

/// Edits after the cold build. They alternate between two files, so each
/// file's retained rows are replaced while the other's are reused.
const EDITS: usize = 50;
/// Settled bytes may move this much over the edits after the fifth.
const SLACK: u64 = 32 << 20;

/// One edit: generation `g` rewrites one body in `main.hirsel` (odd) or in
/// `auth.hirsel` (even), each with a text no earlier generation had.
fn edit(app: &Path, originals: &[(&str, String)], generation: usize) {
    let (file, from, to) = match generation % 2 {
        1 => (
            "main.hirsel",
            "owner: \"local\"",
            format!("owner: \"edit-{generation}\""),
        ),
        _ => (
            "auth.hirsel",
            "\"place-starter\"",
            format!("\"place-starter-{generation}\""),
        ),
    };
    let (_, original) = originals.iter().find(|(name, _)| *name == file).unwrap();
    assert_eq!(original.matches(from).count(), 1, "{file}");
    fs::write(app.join(file), original.replace(from, &to)).unwrap();
}

#[test]
fn packed_body_edits_keep_the_worker_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let hirsel = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .join("hirsel")
        .canonicalize()
        .unwrap();
    let created = Command::new(&hirsel)
        .current_dir(dir.path())
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .args(["new", "app", "--place"])
        .status()
        .unwrap();
    assert!(created.success());
    let app = dir.path().join("app");
    let originals = ["main.hirsel", "auth.hirsel"]
        .map(|file| (file, fs::read_to_string(app.join(file)).unwrap()));
    let (parent, socket) = UnixStream::pair().unwrap();
    let log = dir.path().join("worker.log");
    let mut child = Command::new(&hirsel)
        .current_dir(&app)
        .arg("--dev-build-worker")
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .env("HIRSEL_MEMORY_LIMIT", "4G")
        .env("HIRSEL_TRACE_REQUEST_PHASES", "1")
        .stdin(Stdio::from(OwnedFd::from(socket)))
        .stdout(Stdio::null())
        .stderr(fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let mut channel = BufReader::new(parent);
    let mut active = Value::Null;
    let mut previous_root = None;
    let mut resident_image = None;
    for generation in 0..=EDITS {
        if generation > 0 {
            edit(&app, &originals, generation);
        }
        let image = dir.path().join("gen.mod");
        let args = vec![
            json!("build"),
            json!("."),
            json!("--backend"),
            json!("cranelift"),
            json!("--store"),
            json!(dir.path().join("compiler")),
            json!("--emit"),
            json!("module"),
            json!("--code-store"),
            json!(dir.path().join("code")),
            json!("--output"),
            json!(image),
        ];
        // The worker's `RequestKind::Build` names the resident image.
        writeln!(channel.get_mut(), "{}", json!([args, { "Build": active }])).unwrap();
        let mut reply = String::new();
        channel.read_line(&mut reply).unwrap();
        let log_tail = || {
            let log = fs::read_to_string(&log).unwrap();
            let lines = log.lines().collect::<Vec<_>>();
            lines[lines.len().saturating_sub(30)..].join("\n")
        };
        if reply.is_empty() {
            let status = child.wait().unwrap();
            panic!("generation {generation}: worker {status}:\n{}", log_tail());
        }
        let reply: Value = serde_json::from_str(&reply).unwrap();
        let key = reply
            .get("Built")
            .unwrap_or_else(|| panic!("{reply}: {}", log_tail()));
        active = key.clone();
        let bytes = fs::read(&image).unwrap();
        let module = hirsel_mod::Module::parse(&bytes).unwrap();
        assert_ne!(previous_root, Some(module.header.coreir));
        previous_root = Some(module.header.coreir);
        resident_image = Some(hirsel_mod::digest(&bytes));
        // The worker's output is read; only its digest is compared later.
        fs::remove_file(&image).unwrap();
    }
    channel.get_ref().shutdown(Shutdown::Write).unwrap();
    let peak = peak_rss(child);
    let log = fs::read_to_string(log).unwrap();
    // The worker's own resident bytes once each request settled, which it
    // does after it replies: total, anonymous and file-backed; and its peak
    // so far.
    let settled = log
        .lines()
        .filter_map(|line| line.strip_prefix("hirsel-dev-settled "))
        .map(|line| {
            let settled = serde_json::from_str::<Value>(line).unwrap();
            let bytes = |name: &str| settled[name].as_u64().unwrap();
            [
                bytes("resident_bytes"),
                bytes("anonymous_bytes"),
                bytes("file_bytes"),
                bytes("peak_bytes"),
            ]
        })
        .collect::<Vec<_>>();
    assert_eq!(settled.len(), EDITS + 1);
    let mib = |at: usize| settled[at].map(|bytes| bytes >> 20);
    // The requests that raised the peak, by more than the slack's eighth.
    let raised = settled
        .iter()
        .enumerate()
        .scan(0, |before, (generation, bytes)| {
            let rise = bytes[3].saturating_sub(*before);
            *before = bytes[3];
            Some((rise > SLACK / 8).then_some((generation, bytes[3] >> 20)))
        })
        .flatten()
        .collect::<Vec<_>>();
    let summary = format!(
        "peak {} MiB, raised at (edit, MiB) {raised:?}; settled MiB [total, anonymous, file, peak] at edit 5 {:?}, at edit {EDITS} {:?}",
        peak >> 20,
        mib(5),
        mib(EDITS)
    );
    // Nothing the worker keeps grows with the number of edits: after the
    // fifth, every settled size stays within the slack of the fifth's.
    for (kind, name) in ["total", "anonymous", "file-backed"]
        .into_iter()
        .enumerate()
    {
        let base = settled[5][kind];
        for (generation, bytes) in settled.iter().enumerate().skip(5) {
            assert!(
                bytes[kind] <= base + SLACK,
                "{name} bytes grew by {} MiB at edit {generation}; {summary}",
                (bytes[kind] - base) >> 20
            );
        }
    }
    // The full non-resident source table is the oracle for every relocated
    // site word and byte emitted after the edits.
    let clean = dir.path().join("clean.mod");
    let args = vec![
        "build".into(),
        ".".into(),
        "--backend".into(),
        "cranelift".into(),
        "--store".into(),
        dir.path().join("clean-compiler").into_os_string(),
        "--emit".into(),
        "module".into(),
        "--code-store".into(),
        dir.path().join("code").into_os_string(),
        "--output".into(),
        clean.clone().into_os_string(),
    ];
    let result = Command::new(&hirsel)
        .current_dir(&app)
        .env("XDG_CACHE_HOME", dir.path().join("clean-cache"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        resident_image,
        Some(hirsel_mod::digest(&fs::read(clean).unwrap()))
    );
    let mut checks = Vec::new();
    let mut compiled = Vec::new();
    for line in log
        .lines()
        .filter_map(|line| line.strip_prefix("hirsel-build-work "))
    {
        let work: Value = serde_json::from_str(line).unwrap();
        if let Some(count) = work["body_checks"].as_u64() {
            checks.push(count);
        }
        if let Some(count) = work["native"]["objects_compiled"].as_u64() {
            compiled.push(count);
        }
    }
    // Each edit rewrites one body, so each checks one body again.
    assert_eq!(checks.len(), EDITS + 1, "{checks:?}");
    assert!(
        checks[0] > 1 && checks[1..].iter().all(|&count| count == 1),
        "{checks:?}"
    );
    assert_eq!(compiled.len(), EDITS + 1, "{compiled:?}");
    assert!(
        compiled[1..]
            .iter()
            .all(|&count| count > 0 && count < compiled[0]),
        "{compiled:?}"
    );
    // Last, so a peak over the bound still reports whether the image held.
    assert!(peak < 2560 << 20, "{summary}");
}

/// Reap this worker and take its own lifetime high-water mark, including
/// transients between replies. Other tests may have children in flight.
fn peak_rss(child: std::process::Child) -> u64 {
    let pid = child.id() as libc::pid_t;
    let mut status = 0;
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    loop {
        // SAFETY: this test owns the unreaped child and both out-pointers.
        if unsafe { libc::wait4(pid, &mut status, 0, usage.as_mut_ptr()) } == pid {
            break;
        }
        assert_eq!(
            std::io::Error::last_os_error().kind(),
            std::io::ErrorKind::Interrupted
        );
    }
    assert!(
        libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
        "{status}"
    );
    // SAFETY: wait4 returned this child's usage above.
    let peak = unsafe { usage.assume_init() }.ru_maxrss as u64;
    match crate::host::HOST_TARGET.os() {
        hirsel_core_layout::Os::Linux => peak << 10,
        hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => peak,
    }
}
