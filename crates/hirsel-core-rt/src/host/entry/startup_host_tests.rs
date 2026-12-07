use super::*;
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_host::os::OsProvider;
use hirsel_rt_host::os::{DirectoryOperations, hirsel_core_os_directory_ops};
use hirsel_rt_kernel::Context;
use hirsel_rt_kernel::entry::Requirement;
use hirsel_rt_kernel::process::Config;
use hirsel_rt_kernel::process::View;
use hirsel_rt_kernel::provider::Buffer;
use hirsel_rt_kernel::provider::IoError;
use std::error::Error;
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::{cell::Cell, fs::File, os::fd::AsRawFd};
struct Fixture {
    root: tempfile::TempDir,
    sink: File,
    secret_source: Option<&'static str>,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let sink = File::create(root.path().join("stderr")).unwrap();
        Self {
            root,
            sink,
            secret_source: None,
        }
    }
    fn stderr(&self) -> Vec<u8> {
        std::fs::read(self.root.path().join("stderr")).unwrap()
    }
    fn run(
        &self,
        kinds: &[u8],
        directories: usize,
        root_limit: u64,
        probe: impl FnOnce(&OsProvider, u64) -> io::Result<()>,
        entry: hirsel_rt_kernel::process::Entry,
    ) -> u8 {
        use std::os::unix::ffi::OsStrExt;
        let root = self.root.path().as_os_str().as_bytes();
        let dirs = vec![root; directories];
        self.run_in(kinds, &dirs, std::ptr::null(), root_limit, probe, entry)
    }
    /// A run granted `directories`, opened by `directory_ops` (none: never opened).
    fn run_in(
        &self,
        kinds: &[u8],
        directories: &[&[u8]],
        directory_ops: *const DirectoryOperations,
        root_limit: u64,
        probe: impl FnOnce(&OsProvider, u64) -> io::Result<()>,
        entry: hirsel_rt_kernel::process::Entry,
    ) -> u8 {
        use std::os::unix::ffi::OsStrExt;
        let dirs: Vec<_> = directories
            .iter()
            .map(|path| View {
                data: path.as_ptr(),
                len: path.len(),
            })
            .collect();
        let marker = self.root.path().join("main-ran");
        let marker = marker.as_os_str().as_bytes();
        let args = [View {
            data: marker.as_ptr(),
            len: marker.len(),
        }];
        let names = [b"stream".as_slice(), b"scratch", b"backup"];
        let mut ordinal = [0u32; GrantKind::Cred as u8 as usize + 1];
        let requirements: Vec<_> = kinds
            .iter()
            .map(|&kind| {
                let r = Requirement {
                    kind,
                    index: ordinal[kind as usize] as usize,
                };
                ordinal[kind as usize] += 1;
                r
            })
            .collect();
        let names: Vec<_> = (0..kinds.len())
            .map(|index| {
                let value = if kinds.len() == 1 {
                    b"scratch".as_slice()
                } else {
                    names[index]
                };
                View {
                    data: value.as_ptr(),
                    len: value.len(),
                }
            })
            .collect();
        let secret = self.secret_source.map(|source| {
            ["scratch", source, "mac"].map(|text| View {
                data: text.as_ptr(),
                len: text.len(),
            })
        });
        let (secret, cred) = if kinds == [GrantKind::Cred as u8] {
            (None, secret)
        } else {
            (secret, None)
        };
        let input = OsConfig {
            directory_ops,
            process_ops: std::ptr::null(),
            socket_activation: std::ptr::null(),
            secret_grants: secret.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
            secret_grants_len: usize::from(secret.is_some()),
            env_patterns: hirsel_rt_kernel::process::View {
                data: std::ptr::null(),
                len: 0,
            },
            secret_ops: if secret.is_some() {
                &hirsel_rt_host::secret::hirsel_core_os_secret_ops
            } else {
                std::ptr::null()
            },
            env_ops: std::ptr::null(),
            exec_bindings: std::ptr::null(),
            exec_bindings_len: 0,
            exec_ops: std::ptr::null(),
            revision: std::ptr::null(),
            place: 0,
            compiler_ops: std::ptr::null(),
            stdin_secret_ops: std::ptr::null(),
            cred_ops: if cred.is_some() {
                &hirsel_rt_host::cred::hirsel_core_os_cred_ops
            } else {
                std::ptr::null()
            },
            loaders: std::ptr::null(),
            places_ops: std::ptr::null(),
            place_ops: std::ptr::null(),
            workers: 0,
            foreign_pins: std::ptr::null(),
            foreign_pins_len: 0,
            cred_grants: cred.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
            cred_grants_len: usize::from(cred.is_some()),
            target: hirsel_rt_kernel::process::View {
                data: std::ptr::null(),
                len: 0,
            },
            root_limit,
            args: args.as_ptr(),
            args_len: args.len(),
            directories: dirs.as_ptr(),
            directories_len: dirs.len(),
            grant_mask: GrantKind::Stdout.bit(),
            stdout_fd: self.sink.as_raw_fd(),
            stderr_fd: self.sink.as_raw_fd(),
            parameters: requirements.as_ptr(),
            parameters_len: requirements.len(),
            net_rules: std::ptr::null(),
            net_rules_len: 0,
        };
        // SAFETY: every input/name view and diagnostic fd stays live through this run.
        unsafe { run_with_probe(&input, names.as_ptr(), entry, probe) }
    }
}
unsafe extern "C" fn entered(
    _: *mut hirsel_rt_kernel::Context,
    config: *const Config,
    _: *mut hirsel_rt_kernel::process::MainResult,
) -> u8 {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: the fixture passed one copied argv String naming its private marker.
    let arg = unsafe { &*(*config).args };
    let path = unsafe { std::slice::from_raw_parts(arg.data, arg.len) };
    std::fs::write(Path::new(OsStr::from_bytes(path)), b"main").unwrap();
    0
}

unsafe extern "C" fn write_directory_note(
    context: *mut Context,
    config: *const Config,
    _: *mut hirsel_rt_kernel::process::MainResult,
) -> u8 {
    use hirsel_core_ids::host_op::{CLOSE, OPEN, WRITE};
    use hirsel_rt_host::host_ops::hirsel_core_host_op as host;
    let literal = |value: &'static [u8]| Buffer {
        data: value.as_ptr().cast_mut(),
        len: value.len(),
        capacity: 0,
    };
    // SAFETY: these cases bind only Dirs, with the directory under test last.
    unsafe {
        let dir = *(*config).grants.add((*config).grants_len - 1);
        let file = host(context, OPEN, dir, &mut literal(b"note"), 3, 0);
        assert_eq!((file.status, file.error), (0, IoError::OK));
        let write = host(
            context,
            WRITE,
            file.value,
            &mut literal(b"grant note"),
            0,
            0,
        );
        assert_eq!((write.error, write.written), (IoError::OK, 10));
        assert_eq!(
            host(context, CLOSE, file.value, std::ptr::null_mut(), 0, 0).error,
            IoError::OK
        );
    }
    0
}

unsafe extern "C" fn read_only_directory_note(
    context: *mut Context,
    config: *const Config,
    _: *mut hirsel_rt_kernel::process::MainResult,
) -> u8 {
    use hirsel_core_ids::host_op::{CLOSE, OPEN};
    use hirsel_rt_host::host_ops::hirsel_core_host_op as host;
    let mut note = Buffer {
        data: b"note".as_ptr().cast_mut(),
        len: 4,
        capacity: 0,
    };
    let mut other = Buffer {
        data: b"other".as_ptr().cast_mut(),
        len: 5,
        capacity: 0,
    };
    // SAFETY: this case binds one Dir and each operand is live for the host call.
    unsafe {
        let dir = *(*config).grants;
        let file = host(context, OPEN, dir, &mut note, 0, 0);
        assert_eq!((file.status, file.error), (0, IoError::OK));
        assert_eq!(
            host(context, CLOSE, file.value, std::ptr::null_mut(), 0, 0).error,
            IoError::OK
        );
        let refused = host(context, OPEN, dir, &mut other, 3, 0);
        assert_eq!(refused.error, IoError::from_errno(libc::EACCES));
    }
    0
}

#[test]
fn startup_raises_the_child_descriptor_limit() {
    use std::os::unix::process::CommandExt;

    const TEST: &str = "host::entry::startup_host_tests::startup_raises_the_child_descriptor_limit";
    const CHILD: &str = "HIRSEL_TEST_FD_LIMIT_CHILD";
    const SOFT_LIMIT: libc::rlim_t = 256;
    if std::env::var_os(CHILD).is_some() {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: limit is writable storage for one rlimit.
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) },
            0
        );
        assert_eq!(limit.rlim_cur, SOFT_LIMIT);

        let fixture = Fixture::new();
        assert_eq!(fixture.run(&[], 0, 4096, |_, _| unreachable!(), entered), 0);
        let _descriptors: Vec<_> = (0..=SOFT_LIMIT)
            .map(|_| File::open("/dev/null").expect("startup raised the descriptor limit"))
            .collect();
        return;
    }

    let mut child = hirsel_test_platform::process::command();
    child.args(["--exact", TEST]).env(CHILD, "1");
    // SAFETY: the pre-exec hook only changes this child's descriptor limit
    // through async-signal-safe calls and returns any OS error.
    unsafe {
        child.pre_exec(|| {
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) != 0 {
                return Err(io::Error::last_os_error());
            }
            limit.rlim_cur = SOFT_LIMIT;
            if libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = child.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed;"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn malformed_tls_settings_still_run_main_without_tls() {
    const TEST: &str =
        "host::entry::startup_host_tests::malformed_tls_settings_still_run_main_without_tls";
    const CHILD: &str = "HIRSEL_TLS_SETTINGS_NO_TLS_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let fixture = Fixture::new();
        assert_eq!(
            fixture.run(&[], 0, 4096, |_, _| panic!("no Dir"), entered),
            0
        );
        assert!(fixture.root.path().join("main-ran").exists());
        assert!(fixture.stderr().is_empty());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("network.hcfg");
    std::fs::write(
        &path,
        "host_v1.Network(tls: Some(TlsSettings(ticket_cache: Some(67108865))))",
    )
    .unwrap();
    let out = hirsel_test_platform::process::command()
        .args(["--exact", TEST, "--nocapture"])
        .env(CHILD, "1")
        .env("HIRSEL_NETWORK_SETTINGS", &path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn unsupported_openat2_names_first_dir_and_refuses_before_main_without_effects() {
    let fixture = Fixture::new();
    let probes = Cell::new(0);
    let status = fixture.run(
        &[
            GrantKind::Stdout as u8,
            GrantKind::Dir as u8,
            GrantKind::Dir as u8,
        ],
        2,
        4096,
        |_, _| {
            probes.set(probes.get() + 1);
            Err(io::Error::from_raw_os_error(libc::ENOSYS))
        },
        entered,
    );
    assert_eq!((status, probes.get()), (103, 1));
    assert_eq!(
        fixture.stderr(),
        b"not started: Dir requires openat2 (Linux 5.6 or later, permitted by the sandbox)\n"
    );
    assert!(!fixture.root.path().join("main-ran").exists());
    assert_eq!(std::fs::read_dir(fixture.root.path()).unwrap().count(), 1);
}
#[test]
fn multiple_dirs_probe_once_before_main() {
    let fixture = Fixture::new();
    let probes = Cell::new(0);
    let status = fixture.run(
        &[
            GrantKind::Stdout as u8,
            GrantKind::Dir as u8,
            GrantKind::Dir as u8,
        ],
        2,
        4096,
        |_, _| {
            probes.set(probes.get() + 1);
            Ok(())
        },
        entered,
    );
    assert_eq!((status, probes.get()), (0, 1));
    assert_eq!(
        std::fs::read(fixture.root.path().join("main-ran")).unwrap(),
        b"main"
    );
    assert!(fixture.stderr().is_empty());
}
#[test]
fn no_dir_runs_and_never_probes_even_with_unused_configured_directories() {
    let fixture = Fixture::new();
    let status = fixture.run(
        &[],
        2,
        4096,
        |_, _| panic!("host has no openat2: must never probe"),
        entered,
    );
    assert_eq!(status, 0);
    assert!(fixture.root.path().join("main-ran").exists());
    assert!(fixture.stderr().is_empty());
}
#[test]
fn missing_grant_is_a_named_not_started_refusal() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.run(
            &[GrantKind::Dir as u8],
            0,
            4096,
            |_, _| panic!("missing Dir cannot probe"),
            entered
        ),
        103
    );
    assert_eq!(
        fixture.stderr(),
        b"not started: grant `Dir` for parameter `scratch` is not in the run's configuration; pass --dir PATH\n"
    );
    assert!(!fixture.root.path().join("main-ran").exists());
}
/// Writable Dir grants create usable roots. ReadOnlyDir keeps the missing-path
/// diagnostic and refuses writes. Creation cannot cross a link or be redirected
/// by replacing a parent after the launcher opened it.
#[test]
fn path_grant_startup_refusals_name_the_absolute_path() {
    use hirsel_core_ids::launch::read_only_dir_slot;
    use std::os::unix::fs::symlink;
    const TEST: &str =
        "host::entry::startup_host_tests::path_grant_startup_refusals_name_the_absolute_path";
    const CHILD: &str = "HIRSEL_DIR_GRANT_LAW_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        let output = hirsel_test_platform::process::command()
            .args(["--exact", TEST, "--nocapture"])
            .current_dir(&path)
            .env(CHILD, "1")
            .env("XDG_DATA_HOME", path.join("escape"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let fixture = Fixture::new();
    assert_eq!(
        fixture.run_in(
            &[GrantKind::Dir as u8],
            &[b"state/.data"],
            &hirsel_core_os_directory_ops,
            1 << 20,
            OsProvider::probe_directory,
            write_directory_note,
        ),
        0
    );
    assert_eq!(std::fs::read("state/.data/note").unwrap(), b"grant note");

    let fixture = Fixture::new();
    let read_only = read_only_dir_slot("state/.data").unwrap();
    assert_eq!(
        fixture.run_in(
            &[GrantKind::Dir as u8],
            &[read_only.as_bytes()],
            &hirsel_core_os_directory_ops,
            1 << 20,
            OsProvider::probe_directory,
            read_only_directory_note,
        ),
        0
    );
    assert!(!Path::new("state/.data/other").exists());

    let fixture = Fixture::new();
    let missing = read_only_dir_slot("npb-1621-no-such-directory/.data").unwrap();
    let status = fixture.run_in(
        &[GrantKind::Dir as u8],
        &[missing.as_bytes()],
        &hirsel_core_os_directory_ops,
        4096,
        |_, _| panic!("an unopened Dir cannot probe"),
        entered,
    );
    assert_eq!(status, 103);
    let resolved = std::env::current_dir()
        .unwrap()
        .join("npb-1621-no-such-directory/.data");
    assert_eq!(
        String::from_utf8(fixture.stderr()).unwrap(),
        format!(
            "not started: directory grant `npb-1621-no-such-directory/.data` ({}): directory does not exist. Create it before starting the program.\n",
            resolved.display()
        )
    );
    assert!(!resolved.exists());
    assert!(!fixture.root.path().join("main-ran").exists());

    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), "escape").unwrap();
    for slot in [b"escape/project".as_slice(), b"\0xdg-data:project"] {
        let fixture = Fixture::new();
        assert_eq!(
            fixture.run_in(
                &[GrantKind::Dir as u8],
                &[slot],
                &hirsel_core_os_directory_ops,
                4096,
                |_, _| panic!("a symlinked creation path cannot probe"),
                entered,
            ),
            103
        );
        assert!(!outside.path().join("project").exists());
        assert!(!fixture.root.path().join("main-ran").exists());
    }

    std::fs::create_dir("parent").unwrap();
    let fixture = Fixture::new();
    assert_eq!(
        fixture.run_in(
            &[GrantKind::Dir as u8, GrantKind::Dir as u8],
            &[b".", b"parent/.data"],
            &hirsel_core_os_directory_ops,
            1 << 20,
            |os, handle| {
                os.probe_directory(handle)?;
                #[expect(clippy::disallowed_methods, reason = "test rig: races a rename; publishes nothing a reader trusts after a crash")]
                std::fs::rename("parent", "pinned")?;
                symlink(outside.path(), "parent")
            },
            write_directory_note,
        ),
        0
    );
    assert_eq!(std::fs::read("pinned/.data/note").unwrap(), b"grant note");
    assert!(!outside.path().join(".data").exists());

    // Bug (8035): a Secret refusal named only the grant, so an operator could
    // not tell which environment variable or file would satisfy it, nor
    // whether that source was missing or empty.
    std::fs::write("empty-secret-grant-file-6235", b"").unwrap();
    let here = std::env::current_dir().unwrap();
    for (source, refusal) in [
        (
            "file:no-such-secret-grant-file-6108",
            format!(
                "source file `no-such-secret-grant-file-6108` ({}): is missing",
                here.join("no-such-secret-grant-file-6108").display()
            ),
        ),
        (
            "file:empty-secret-grant-file-6235",
            format!(
                "source file `empty-secret-grant-file-6235` ({}): is empty",
                here.join("empty-secret-grant-file-6235").display()
            ),
        ),
        (
            "env:HIRSEL_UNSET_SECRET_6235",
            "source environment variable `HIRSEL_UNSET_SECRET_6235` is not set".to_owned(),
        ),
    ] {
        let mut fixture = Fixture::new();
        fixture.secret_source = Some(source);
        assert_eq!(
            fixture.run(
                &[GrantKind::Secret as u8],
                0,
                4096,
                |_, _| panic!("no Dir"),
                entered
            ),
            103
        );
        assert_eq!(
            String::from_utf8(fixture.stderr()).unwrap(),
            format!("not started: grant `scratch` [secret] {refusal}\n")
        );
        assert!(!fixture.root.path().join("main-ran").exists());
    }

    let fixture = Fixture::new();
    let request = hirsel_core_net::exec::Request::parse("missing.hcfg tool").unwrap();
    let Err(refusal) = request.load_from(fixture.root.path()) else {
        panic!("opened a missing Exec policy");
    };
    assert_eq!(
        refusal,
        format!(
            "Exec[tool] policy `missing.hcfg` ({}): could not read: No such file or directory (os error 2)",
            fixture.root.path().join("missing.hcfg").display()
        )
    );
}
#[test]
fn insufficient_root_refuses_with_the_shared_startup_charge_before_main() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.run(&[], 0, 0, |_, _| panic!("no Dir"), entered),
        103
    );
    let requested =
        hirsel_core_layout::charge::TASK_RECORD + hirsel_core_layout::charge::CAUSE_CELL;
    assert_eq!(
        fixture.stderr(),
        format!(
            "not started: the root limit is below main's startup charge of {requested} bytes\n"
        )
        .as_bytes()
    );
    assert!(!fixture.root.path().join("main-ran").exists());
}
#[test]
fn exit_cannot_select_the_not_started_status() {
    unsafe extern "C" fn entry(
        _: *mut hirsel_rt_kernel::Context,
        _: *const Config,
        out: *mut hirsel_rt_kernel::process::MainResult,
    ) -> u8 {
        // SAFETY: native entry exclusively initializes its result slot.
        unsafe {
            *out = hirsel_rt_kernel::process::MainResult {
                kind: 2,
                exit: 103,
                ..Default::default()
            }
        };
        0
    }
    let fixture = Fixture::new();
    assert_eq!(fixture.run(&[], 0, 4096, |_, _| panic!("no Dir"), entry), 1);
    assert!(fixture.stderr().is_empty());
}

#[test]
fn exec_startup_uses_all_three_uids_and_both_capability_words() {
    use hirsel_rt_host::exec::unprivileged;
    assert!(unprivileged([1000; 3], [0; 2], [0; 2]));
    for index in 0..3 {
        let mut uids = [1000; 3];
        uids[index] = 0;
        assert!(!unprivileged(uids, [0; 2], [0; 2]));
    }
    for index in 0..2 {
        let mut caps = [0; 2];
        caps[index] = 1;
        assert!(!unprivileged([1000; 3], [0; 2], caps));
        assert!(!unprivileged([1000; 3], caps, [0; 2]));
    }
}

#[test]
fn sealed_grant_enters_only_with_its_pipe_right() {
    use hirsel_core_net::secret_rights::{self, SecretRight};
    use std::os::unix::process::CommandExt;
    const TEST: &str =
        "host::entry::startup_host_tests::sealed_grant_enters_only_with_its_pipe_right";
    const CHILD: &str = "HIRSEL_TEST_SEALED_ENTRY";
    if let Some(case) = std::env::var_os(CHILD) {
        let mut fixture = Fixture::new();
        fixture.secret_source = Some("sealed:api");
        let kind = if case.to_string_lossy().starts_with("cred-") {
            GrantKind::Cred as u8
        } else {
            GrantKind::Secret as u8
        };
        let code = fixture.run(&[kind], 0, 4096, |_, _| unreachable!(), entered);
        if case == "allowed" || case == "cred-allowed" {
            assert_eq!(code, 0, "{}", String::from_utf8_lossy(&fixture.stderr()));
            assert!(fixture.root.path().join("main-ran").is_file());
            assert!(std::env::var_os(secret_rights::SECRET_RIGHTS_ENV).is_none());
        } else {
            assert_eq!(code, 103);
            assert!(!fixture.root.path().join("main-ran").exists());
            let error = String::from_utf8_lossy(&fixture.stderr()).into_owned();
            if kind == GrantKind::Secret as u8 {
                assert!(error.contains("SealedRightMissing"), "{error}");
            }
            assert!(!error.contains("synthetic test material"));
        }
        return;
    }
    for (case, set, index, policy) in [
        ("allowed", secret_rights::ENTRY_SECRET, 0, "mac"),
        ("other-entry", secret_rights::ENTRY_SECRET, 1, "mac"),
        ("other-policy", secret_rights::ENTRY_SECRET, 0, "wrap"),
        ("cred-allowed", secret_rights::ENTRY_CRED, 0, "mac"),
        ("cred-other-kind", secret_rights::ENTRY_SECRET, 0, "mac"),
        ("cred-other-entry", secret_rights::ENTRY_CRED, 1, "mac"),
    ] {
        let (fd, writer) = secret_rights::pipe().unwrap();
        use std::io::Write;
        let mut records = vec![SecretRight {
            label: secret_rights::label(set, index),
            policy: policy.into(),
            material: b"synthetic test material".to_vec().into(),
        }];
        if case == "allowed" {
            // A launch may also hold a Fleet seat. Its private fields share the
            // descriptor with the entry, including field zero in both label sets.
            use secret_rights::*;
            for (field, policy, value) in [
                (SEAT_ENDPOINT, "text", "https://127.0.0.1"),
                (SEAT_REGION, "text", "test"),
                (SEAT_BUCKET, "text", "bucket"),
                (SEAT_PREFIX, "text", "prefix"),
                (SEAT_NET, "net", "Connect 127.0.0.1/32 443-443"),
                (SEAT_CRED, "kdf", "sealed:bucket"),
                (SEAT_CRED_MATERIAL, "kdf", "synthetic seat credential"),
            ] {
                records.push(SecretRight {
                    label: label(FLEET_SEAT, field),
                    policy: policy.into(),
                    material: value.as_bytes().to_vec().into(),
                });
            }
        }
        std::fs::File::from(writer)
            .write_all(&secret_rights::encode(&records).unwrap())
            .unwrap();
        let mut child = hirsel_test_platform::process::command();
        child.args(["--exact", TEST]).env(CHILD, case).env(
            secret_rights::SECRET_RIGHTS_ENV,
            secret_rights::designation(std::process::id() as i32, 91),
        );
        // SAFETY: installs only this child's right before exec.
        unsafe {
            child.pre_exec(move || {
                if libc::dup2(fd.as_raw_fd(), 91) < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let output = child.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn archive_inspection_rights_only_load_at_catalog_bootstrap() {
    use hirsel_core_net::secret_rights::*;
    use hirsel_rt_host::secret::rights::{SeatRights, inspect_archive_bootstrap_for_test};
    use std::io::Write;
    use std::os::unix::process::CommandExt;

    const TEST: &str =
        "host::entry::startup_host_tests::archive_inspection_rights_only_load_at_catalog_bootstrap";
    const CHILD: &str = "HIRSEL_TEST_ARCHIVE_INSPECTION_START";
    const FD: i32 = 91;
    const SCOPE: &[u8] = b"synthetic Founder Bucket attachment and owner";

    if let Some(mode) = std::env::var_os(CHILD) {
        if mode == "packed" {
            let input = hirsel_rt_host::entry::take_inherited(FD).unwrap();
            assert!(SeatRights::receive(input, false).is_err());
            return;
        }
        // SAFETY: this test is alone in the child process. The parent installs
        // the designated pipe and sends a complete private rights record.
        let result = unsafe { inspect_archive_bootstrap_for_test(mode == "wake") };
        if mode == "wake" {
            assert!(result.is_err());
            return;
        }
        assert_eq!(result.unwrap(), SCOPE);
        assert!(std::env::var_os(SECRET_RIGHTS_ENV).is_none());
        return;
    }

    let set = ArchiveRole::Inspect.set();
    let records: Vec<SecretRight> = [
        (ARCHIVE_INSPECTION_SCOPE, "codec", SCOPE),
        (SEAT_NET, "net", b"Connect 127.0.0.1/32 443-443"),
        (SEAT_CRED, "kdf", b"sealed:fleet_archive_inspect"),
        (
            SEAT_CRED_MATERIAL,
            "kdf",
            b"synthetic inspection credential",
        ),
    ]
    .into_iter()
    .map(|(field, policy, value)| SecretRight {
        label: label(set, field),
        policy: policy.into(),
        material: value.to_vec().into(),
    })
    .collect();
    for mode in ["catalog", "wake", "packed"] {
        let (reader, writer) = pipe().unwrap();
        std::fs::File::from(writer)
            .write_all(&encode(&records).unwrap())
            .unwrap();
        let mut child = hirsel_test_platform::process::command();
        child.args(["--exact", TEST]).env(CHILD, mode).env(
            SECRET_RIGHTS_ENV,
            designation(std::process::id() as i32, FD),
        );
        // SAFETY: dup2 installs the child fixture's inherited pipe.
        unsafe {
            child.pre_exec(move || {
                if libc::dup2(reader.as_raw_fd(), FD) == -1 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
            "{mode}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
