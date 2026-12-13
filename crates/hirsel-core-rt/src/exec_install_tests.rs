//! EXEC-2 installed profiles: a movable installation runs its own helper from
//! wherever it now lies, and refuses bytes or paths its record does not bind.
use super::*;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const SLEEPER: &str = "/bin/sleep 60 >/dev/null 2>&1 & echo $!; wait";

/// Stage an installation at `root` for `target`: a copy of the host shell as
/// `bin/helper`, a read-only asset, and the policy that records both. The
/// policy also declares a host profile that no test grants.
fn stage(root: &Path, target: &str) -> PathBuf {
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::create_dir_all(root.join("assets")).unwrap();
    let shell = std::fs::canonicalize("/bin/sh").unwrap();
    let helper = root.join("bin/helper");
    std::fs::copy(&shell, &helper).unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o555)).unwrap();
    let asset = root.join("assets/a.txt");
    std::fs::write(&asset, b"installed asset\n").unwrap();
    std::fs::set_permissions(&asset, std::fs::Permissions::from_mode(0o444)).unwrap();
    let (helper_pin, asset_pin) = (sha256_hex(&helper), sha256_hex(&asset));
    let policy = root.join("policy.hcfg");
    std::fs::write(
        &policy,
        format!(
            "exec_v1.Policy(install: Some(Install(target: {target:?}, files: [(\"bin/helper\", {helper_pin:?}), (\"assets/a.txt\", {asset_pin:?})])), profiles: [\
             (\"helper\", Profile(image: \"bin/helper\", sha256: {helper_pin:?}, argv0: \"helper\", args: [[Lit(\"-c\"), Lit(\"cat a.txt\")], [Lit(\"-c\"), Lit({SLEEPER:?})]], env: [], dirs: [(\"assets\", \"assets\")], installed: true)),\
             (\"other\", Profile(image: {shell:?}, sha256: {:?}, argv0: \"sh\", args: [[]], env: [], dirs: [(\"work\", \"/\")]))])",
            sha256_hex(&shell),
        ),
    )
    .unwrap();
    policy
}

fn request(policy: &Path) -> hirsel_core_net::exec::Request {
    hirsel_core_net::exec::Request::parse(&format!("{} helper", policy.display())).unwrap()
}

/// One read from `pipe`, without waiting for its end.
unsafe fn read_some(context: &mut hirsel_rt_kernel::Context, pipe: u64, site: u64) -> Vec<u8> {
    let mut chunk = [0u8; 64];
    let mut buffer = Buffer {
        data: chunk.as_mut_ptr(),
        len: 0,
        capacity: chunk.len(),
    };
    let got = unsafe {
        hirsel_rt_host::net::hirsel_core_host_recv_bounded(
            context,
            pipe,
            &mut buffer,
            chunk.len() as u64,
            0,
            0,
            0,
            site,
        )
    };
    assert_eq!(got.error, IoError::OK);
    chunk[..buffer.len].to_vec()
}

/// Whether `pid` is gone. The supervisor reaps a group member it kills.
fn ended(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only probes for the process.
    let probed = unsafe { libc::kill(pid, 0) };
    probed != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Case 4 of the App acceptance (EXEC-2, EXEC-6): an installation moved to a
/// new directory keeps its policy digest, verifies its recorded files where it
/// now lies, runs its helper there under the granted profile with the asset
/// directory as its cwd, and an ordinary release of the helper's `Proc` ends
/// the helper's descendants. A profile the policy declares but the grant does
/// not name stays unlaunchable.
#[test]
fn exec_installed_helper_runs_after_the_installation_moves() {
    use hirsel_rt_host::{
        exec::Grant,
        exec_runtime::{hirsel_core_exec_spawn, hirsel_core_exec_wait},
        host::exec::Supervisor,
    };
    use std::sync::Arc;

    crate::openat2_required::require();
    if hirsel_test_platform::process::run_isolated(
        "provider_tests::exec_provider_tests::exec_install_tests::exec_installed_helper_runs_after_the_installation_moves",
    ) {
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let staged = fixture.path().join("staged/app");
    let before = request(&stage(&staged, hirsel_core_net::exec::HOST_TARGET))
        .load()
        .unwrap()
        .digest;
    std::fs::create_dir(fixture.path().join("elsewhere")).unwrap();
    let moved = fixture.path().join("elsewhere/moved app");
    std::fs::rename(&staged, &moved).unwrap();
    std::fs::remove_dir(fixture.path().join("staged")).unwrap();

    let policy = request(&moved.join("policy.hcfg")).load().unwrap();
    assert_eq!(
        policy.digest, before,
        "moving the installation changed its digest"
    );
    let rules = policy.rules();
    let (profiles, approval) = policy.pin_images().unwrap();
    let real = std::fs::canonicalize(&moved).unwrap();
    assert_eq!(
        profiles["helper"].image.path.to_str().unwrap(),
        real.join("bin/helper").to_str().unwrap()
    );
    assert!(
        approval[0].starts_with(&format!(
            "exec: helper: image {}, ",
            real.join("bin/helper").display()
        )),
        "{approval:?}"
    );
    assert!(!profiles.contains_key("other"));

    let supervisor = Arc::new(Supervisor::start(hirsel_rt_host::exec::probe).unwrap());
    let grant = Grant::Native {
        custody: hirsel_rt_host::host::exec_helper::Custody::Local(supervisor),
        profiles: Arc::new(profiles),
        rules,
    };
    with_exec_context(&grant, |context, files| unsafe {
        let spawn = |context: *mut hirsel_rt_kernel::Context, program: &[u8], script: &[u8]| {
            let args = [exec_bytes(b"-c"), exec_bytes(script)];
            let list = Buffer {
                data: args.as_ptr().cast_mut().cast(),
                len: args.len(),
                capacity: 0,
            };
            hirsel_core_exec_spawn(
                context,
                1,
                &exec_bytes(program),
                &list,
                &exec_bytes(b""),
                &exec_bytes(b"assets"),
                &exec_bytes(b""),
                0,
                1,
                0,
                901,
            )
        };
        let denied = spawn(context, b"other", b"cat a.txt");
        assert_eq!(denied.outcome.error, IoError { tag: 1, code: 0 });

        let started = spawn(context, b"helper", b"cat a.txt");
        assert_eq!(started.outcome.error, IoError::OK);
        let out = drain_pipe(context, started.pipes[1], 902);
        let waited = hirsel_core_exec_wait(context, started.outcome.value, 0, 0, 0, 903);
        assert_eq!((waited.error, waited.value), (IoError::OK, 0));
        assert_eq!(out, b"installed asset\n");
        hirsel_rt_host::net::hirsel_core_socket_drop(context, started.outcome.value);

        let started = spawn(context, b"helper", SLEEPER.as_bytes());
        assert_eq!(started.outcome.error, IoError::OK);
        let line = String::from_utf8(read_some(context, started.pipes[1], 904)).unwrap();
        let sleeper: libc::pid_t = line.trim().parse().unwrap();
        assert!(!ended(sleeper));
        hirsel_rt_host::net::hirsel_core_socket_drop(context, started.outcome.value);
        hirsel_rt_host::net::hirsel_core_socket_drop(context, started.pipes[1]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ended(sleeper) {
            assert!(
                std::time::Instant::now() < deadline,
                "releasing the helper's Proc left its descendant {sleeper} running"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(files.sockets.is_empty());
    });
}

/// EXEC-2: the launch verifies the installation before it pins any image, and
/// refuses a changed image, a writable asset, a symbolic link out of the
/// installation, a missing file and a record for another target.
#[test]
fn exec_installation_refuses_drift_escape_and_wrong_target() {
    crate::openat2_required::require();
    let fixture = tempfile::tempdir().unwrap();
    let host = hirsel_core_net::exec::HOST_TARGET;
    let mut case = 0;
    let mut refusal = |target: &str, damage: &dyn Fn(&Path)| {
        case += 1;
        let root = fixture.path().join(format!("case-{case}"));
        let policy = stage(&root, target);
        damage(&root);
        match request(&policy)
            .load()
            .and_then(|policy| policy.pin_images())
        {
            Ok(_) => panic!("case {case} was admitted"),
            Err(refusal) => refusal,
        }
    };
    let set_mode = |path: &Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
    };
    let changed = refusal(host, &|root| {
        let helper = root.join("bin/helper");
        set_mode(&helper, 0o755);
        let mut bytes = std::fs::read(&helper).unwrap();
        bytes.push(0);
        std::fs::write(&helper, bytes).unwrap();
        set_mode(&helper, 0o555);
    });
    assert!(
        changed.contains("`bin/helper`: SHA-256 differs from the install record"),
        "{changed}"
    );
    let writable = refusal(host, &|root| set_mode(&root.join("assets/a.txt"), 0o644));
    assert!(
        writable.contains("`assets/a.txt`: is writable"),
        "{writable}"
    );
    let outside = fixture.path().join("outside");
    let escaped = refusal(host, &|root| {
        std::fs::rename(root.join("assets"), &outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("assets")).unwrap();
    });
    assert!(
        escaped.contains("`assets/a.txt`: leaves the installation through a symbolic link"),
        "{escaped}"
    );
    let missing = refusal(host, &|root| {
        std::fs::remove_file(root.join("assets/a.txt")).unwrap()
    });
    assert!(missing.contains("`assets/a.txt`: is missing"), "{missing}");
    let foreign = refusal("other-unknown-target", &|_| {});
    assert!(
        foreign.contains("built for target other-unknown-target, not this host's"),
        "{foreign}"
    );
}
