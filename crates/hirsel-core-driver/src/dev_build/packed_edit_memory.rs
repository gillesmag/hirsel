//! Exercise the resident worker before Stage, when the preceding Place is still serving.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::{fs, net::Shutdown};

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
    let source = app.join("main.hirsel");
    let original = fs::read_to_string(&source).unwrap();
    assert_eq!(original.matches("owner: \"local\"").count(), 1);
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
    for (generation, owner) in ["local", "edited", "second"].into_iter().enumerate() {
        fs::write(
            &source,
            original.replace("owner: \"local\"", &format!("owner: \"{owner}\"")),
        )
        .unwrap();
        let image = dir.path().join(format!("gen-{generation}.mod"));
        let args = json!([
            "build",
            ".",
            "--backend",
            "cranelift",
            "--store",
            dir.path().join("compiler"),
            "--emit",
            "module",
            "--code-store",
            dir.path().join("code"),
            "--output",
            image
        ]);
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
        let bytes = fs::read(image).unwrap();
        let module = hirsel_mod::Module::parse(&bytes).unwrap();
        assert_ne!(previous_root, Some(module.header.coreir));
        previous_root = Some(module.header.coreir);
        resident_image = Some(hirsel_mod::digest(&bytes));
    }
    channel.get_ref().shutdown(Shutdown::Write).unwrap();
    let peak = peak_rss(child);
    let log = fs::read_to_string(log).unwrap();
    // The worker's own resident bytes once each request settled, which it
    // does after it replies.
    let settled = log
        .lines()
        .filter_map(|line| line.strip_prefix("hirsel-dev-settled "))
        .map(|line| {
            serde_json::from_str::<Value>(line).unwrap()["resident_bytes"]
                .as_u64()
                .unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(settled.len(), 3, "{settled:?}");
    assert!(
        peak < 2560 << 20,
        "worker peak {peak} bytes, idle {settled:?}"
    );
    assert!(
        settled[2] <= settled[1] + (32 << 20),
        "idle RSS bytes {settled:?}"
    );
    // The full non-resident source table is the oracle for every relocated
    // site word and byte emitted after the two edits.
    let clean = dir.path().join("clean.mod");
    let result = Command::new(&hirsel)
        .current_dir(&app)
        .env("XDG_CACHE_HOME", dir.path().join("clean-cache"))
        .args(["build", ".", "--backend", "cranelift", "--store"])
        .arg(dir.path().join("clean-compiler"))
        .args(["--emit", "module", "--code-store"])
        .arg(dir.path().join("code"))
        .arg("--output")
        .arg(&clean)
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
    assert!(
        matches!(checks.as_slice(), [cold, 1, 1] if *cold > 1),
        "{checks:?}"
    );
    assert!(
        matches!(compiled.as_slice(), [cold, first, second] if *first > 0 && *second > 0 && first < cold && second < cold),
        "{compiled:?}"
    );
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
