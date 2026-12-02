use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const FIRST: &[u8] = b"9172 synthetic private fixture, version one";
const SECOND: &[u8] = b"9172 synthetic private fixture, version two";

fn assert_no_plaintext(bytes: &[u8]) {
    for marker in [FIRST, SECOND] {
        assert!(
            !bytes.windows(marker.len()).any(|part| part == marker),
            "cleartext escaped"
        );
    }
}
fn check_files(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            check_files(&path);
        } else {
            assert_no_plaintext(&std::fs::read(path).unwrap());
        }
    }
}

fn invoke(host: &Path, state: &Path, args: &[&str], input: &[u8]) -> Output {
    let binary = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap())
        .canonicalize()
        .unwrap();
    let mut command = Command::new(binary);
    command.arg("secret").args(args);
    if !matches!(args[0], "encrypt" | "recovery-public") {
        command.arg("--state").arg(state);
    }
    let mut child = command
        .env("XDG_CONFIG_HOME", host)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input);
    let output = child.wait_with_output().unwrap();
    assert_no_plaintext(&output.stdout);
    assert_no_plaintext(&output.stderr);
    output
}

#[test]
fn sealed_rotation_and_host_recovery() {
    if let Some(state) = std::env::var_os("HIRSEL_TEST_SEALED_STATE") {
        if std::env::var_os("HIRSEL_TEST_SEALED_RECEIVE").is_some() {
            check_rights(
                Path::new(&state),
                &std::env::var("HIRSEL_TEST_SEALED_PHASE").unwrap(),
            );
        } else {
            send_rights(Path::new(&state));
        }
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("host-a");
    let b = dir.path().join("host-b");
    let state = dir.path().join("state");
    let run = |host: &Path, args: &[&str], input: &[u8]| {
        let out = invoke(host, &state, args, input);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let recovery = [0x67; 32];
    let recipient = run(&a, &["recovery-public"], &recovery);
    let status = run(&a, &["init", "--recovery-recipient", recipient.trim()], b"");
    let public = status
        .split_whitespace()
        .find_map(|s| s.strip_prefix("recipient="))
        .unwrap();
    let other = dir.path().join("other");
    let other_status = invoke(
        &b,
        &other,
        &["init", "--recovery-recipient", recipient.trim()],
        b"",
    );
    assert!(
        other_status.status.success(),
        "{}",
        String::from_utf8_lossy(&other_status.stderr)
    );
    let other_status = String::from_utf8(other_status.stdout).unwrap();
    let other_public = other_status
        .split_whitespace()
        .find_map(|s| s.strip_prefix("recipient="))
        .unwrap();
    assert_ne!(other_public, public);
    let marker = FIRST;
    run(&a, &["set", "api"], marker);
    let active = state.join("sealed/values/api");
    let first = std::fs::read(&active).unwrap();
    assert!(!first.windows(marker.len()).any(|bytes| bytes == marker));
    assert!(
        !invoke(&a, &state, &["set", "api"], b"collision")
            .status
            .success()
    );
    assert_eq!(std::fs::read(&active).unwrap(), first);
    let second = SECOND;
    run(&a, &["rotate", "api"], second);
    let rotated = std::fs::read(&active).unwrap();
    assert_ne!(rotated, first);
    let response = invoke(&b, &other, &["set", "api", "--encrypted"], &first);
    assert!(!response.status.success());
    assert!(String::from_utf8_lossy(&response.stderr).contains("HostSealRefused"));
    assert!(!other.join("sealed/values/api").exists());
    let for_third = run(
        &a,
        &["encrypt", "api", "--recipient", public, "--generation", "3"],
        marker,
    );
    assert!(
        !invoke(
            &a,
            &state,
            &["rotate", "wrong", "--encrypted"],
            for_third.as_bytes()
        )
        .status
        .success()
    );
    let for_other_name = run(
        &a,
        &[
            "encrypt",
            "another",
            "--recipient",
            public,
            "--generation",
            "3",
        ],
        marker,
    );
    let refused = invoke(
        &a,
        &state,
        &["rotate", "api", "--encrypted"],
        for_other_name.as_bytes(),
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("HostSealRefused"));
    assert_eq!(std::fs::read(&active).unwrap(), rotated);
    let mut damaged = for_third.clone().into_bytes();
    let at = damaged
        .iter()
        .rposition(|b| b.is_ascii_alphabetic())
        .unwrap();
    damaged[at] = if damaged[at] == b'a' { b'b' } else { b'a' };
    assert!(
        !invoke(&a, &state, &["rotate", "api", "--encrypted"], &damaged)
            .status
            .success()
    );
    assert_eq!(std::fs::read(&active).unwrap(), rotated);
    run(&a, &["rotate", "api", "--encrypted"], for_third.as_bytes());
    assert_eq!(
        std::fs::read_dir(active.parent().unwrap()).unwrap().count(),
        1
    );
    rights_on_host(&a, &state, "application");
    assert!(invoke(&b, &other, &["set", "api"], marker).status.success());
    for generation in ["4", "7"] {
        let name = format!("edge.{generation}");
        for (host, target, recipient) in [(&a, &state, public), (&b, &other, other_public)] {
            let blob = run(&a, &["edge-key", generation, "--recipient", recipient], b"");
            assert!(
                invoke(
                    host,
                    target,
                    &["set", &name, "--encrypted"],
                    blob.as_bytes()
                )
                .status
                .success()
            );
        }
    }
    rights_on_host(&a, &state, "issue");
    rights_on_host(&b, &other, "read");
    let generation_four = run(
        &a,
        &["encrypt", "api", "--recipient", public, "--generation", "4"],
        marker,
    );
    let race = || {
        invoke(
            &a,
            &state,
            &["rotate", "api", "--encrypted"],
            generation_four.as_bytes(),
        )
    };
    let (left, right) = std::thread::scope(|scope| {
        let left = scope.spawn(race);
        let right = race();
        (left.join().unwrap(), right)
    });
    let (installed, refused) = if left.status.success() {
        (left, right)
    } else {
        (right, left)
    };
    assert!(installed.status.success());
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("HostSealRefused"));
    let foreign = invoke(&b, &state, &["status"], b"");
    assert!(!foreign.status.success());
    assert!(String::from_utf8_lossy(&foreign.stderr).contains("HostSealRefused"));
    assert!(
        !invoke(&b, &state, &["recover"], &[0x68; 32])
            .status
            .success()
    );
    run(&b, &["recover"], &recovery);
    run(&b, &["status"], b"");
    assert!(!invoke(&a, &state, &["status"], b"").status.success());
    rights_on_host(&b, &state, "read");
    run(&b, &["rotate", "api"], marker);
    check_files(dir.path());
}

fn rights_on_host(host: &Path, state: &Path, phase: &str) {
    let mut child = hirsel_test_platform::process::command();
    child
        .env("HIRSEL_TEST_SEALED_STATE", state)
        .env("HIRSEL_TEST_SEALED_PHASE", phase)
        .env("XDG_CONFIG_HOME", host);
    hirsel_test_platform::process::run_exactly(
        child,
        "sealed_laws::sealed_rotation_and_host_recovery",
    );
}

fn send_rights(state: &Path) {
    let mut child = hirsel_test_platform::process::command();
    child.env("HIRSEL_TEST_SEALED_RECEIVE", "1");
    // A non-sealed Secret precedes the sealed one. The index comes from the
    // admitted recipe, with independent ordinal spaces for Secret and Cred.
    use hirsel_core_ir::release_recipe::{GrantBinding, GrantKind};
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    let entries = ["env:UNUSED", "sealed:api"]
        .into_iter()
        .enumerate()
        .map(|(index, source)| GrantBinding {
            ordinal: index as u32,
            kind: GrantKind::Secret,
            values: vec![source.into(), "mac".into()],
            archive: None,
            policy: None,
        })
        .collect::<Vec<_>>();
    let mut slots = Vec::new();
    crate::launcher::write_test_entry_rights(&entries, state, &mut child, &mut slots);
    // SAFETY: only async-signal-safe descriptor operations run before exec.
    unsafe {
        child.pre_exec(move || {
            for (source, target) in &slots {
                if libc::dup2(source.as_raw_fd(), *target) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    hirsel_test_platform::process::run_exactly(
        child,
        "sealed_laws::sealed_rotation_and_host_recovery",
    );
}

fn check_rights(state: &Path, phase: &str) {
    use crate::launch_settings::{Edge, edge_start};
    use hirsel_core_net::{
        SecretPolicy, key_wrap,
        secret_rights::{EDGE_KEK, ENTRY_SECRET, label, pipe},
    };
    use hirsel_rt_host::secret::rights::receive;

    // The launcher installs the pipe at the designated slot. Startup takes the
    // owned descriptor; the application cannot reopen a store from the right.
    let designation = std::env::var(hirsel_core_net::secret_rights::SECRET_RIGHTS_ENV).unwrap();
    // SAFETY: getppid has no precondition.
    assert_eq!(
        designation,
        hirsel_core_net::secret_rights::designation(unsafe { libc::getppid() }, 3)
    );
    let fd = hirsel_rt_host::entry::take_inherited(3).unwrap();
    let received = receive(fd).unwrap();
    let [(at, secret)] = received.as_slice() else {
        panic!("one sealed entry")
    };
    assert_eq!(*at, label(ENTRY_SECRET, 1));
    assert!(secret.origin.opaque());
    assert_eq!(secret.policy, SecretPolicy::parse("mac").unwrap());
    assert_eq!(
        secret.bytes.as_ref().unwrap().as_slice(),
        b"9172 synthetic private fixture, version one"
    );
    if phase == "application" {
        return;
    }

    let edge = Edge {
        kek: vec![4, 7],
        dns: vec![],
    };
    let (rights, _) = edge_start(&edge, state).unwrap();
    let (fd, writer) = pipe().unwrap();
    std::fs::File::from(writer)
        .write_all(&hirsel_core_net::secret_rights::encode(&rights).unwrap())
        .unwrap();
    let received = receive(fd).unwrap();
    assert_eq!(received.len(), 2);
    let keys: Vec<_> = received
        .iter()
        .zip([4, 7])
        .map(|((at, secret), generation)| {
            assert_eq!(*at, label(EDGE_KEK, generation));
            assert!(secret.origin.opaque());
            assert_eq!(secret.policy, SecretPolicy::parse("wrap").unwrap());
            secret.bytes.as_ref().unwrap().as_slice()
        })
        .collect();
    let fixture = state.parent().unwrap().join("wrapped-certificate");
    let policy = "tls_serve sign(p256)";
    let material = b"synthetic certificate private key";
    if phase == "issue" {
        std::fs::write(
            &fixture,
            key_wrap::wrap_with_salt(keys[0], policy, material, key_wrap::salt()).unwrap(),
        )
        .unwrap();
    }
    let previous = std::fs::read(&fixture).unwrap();
    let mut plain = Vec::new();
    assert!(key_wrap::unwrap_into(keys[1], &previous, &mut plain).is_err());
    assert_eq!(
        key_wrap::unwrap_into(keys[0], &previous, &mut plain).unwrap(),
        policy
    );
    assert_eq!(plain, material);
    let next = key_wrap::wrap_with_salt(keys[1], policy, &plain, key_wrap::salt()).unwrap();
    assert!(key_wrap::unwrap_into(keys[0], &next, &mut plain).is_err());
    assert_eq!(
        key_wrap::unwrap_into(keys[1], &next, &mut plain).unwrap(),
        policy
    );
    assert_eq!(plain, material);
}
