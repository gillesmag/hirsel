use crate::operator_cli::store_process::{BackupRight, attach_backup_right, spawn_with_rights};
use crate::sealed_store::Vault;
use hirsel_core_ids::launch::FIRST_INHERITED_FD;
use hirsel_core_net::{
    SecretGrant, SecretPolicy, hse1, key_wrap,
    secret_rights::{ENTRY_SECRET, SECRET_RIGHTS_ENV, designation, label},
};
use hirsel_rt_host::{
    entry::take_inherited,
    secret::{Granted, rights::receive},
};
use std::path::Path;
use std::process::{Command, Stdio};

const DELIVERY_SLOT: i32 = FIRST_INHERITED_FD + 2;
const MODE_ENV: &str = "HIRSEL_TEST_BACKUP_DELIVERY_MODE";
const EXPECTED_PUB_ENV: &str = "HIRSEL_TEST_BACKUP_EXPECTED_PUB";

fn spawn_delivery_child(
    vault: &Vault,
    right: BackupRight,
    recorded_or_replayed: bool,
    extra_env: Option<(&str, &str)>,
    mode: &str,
    expected_pub: &[u8],
) {
    let exe = std::env::current_exe().unwrap();
    let mut cmd = Command::new(exe);
    cmd.arg("--exact")
        .arg("sealed_laws::backup_delivery::store_backup_right_delivery_pipe_and_recording_refusal")
        .arg("--nocapture")
        .env(MODE_ENV, mode)
        .env(EXPECTED_PUB_ENV, hirsel_core_ids::hex::encode(expected_pub))
        .env_remove("HIRSEL_RECORD")
        .env_remove("HIRSEL_RECORD_ID")
        .env_remove("HIRSEL_REPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some((k, v)) = extra_env {
        cmd.env(k, v);
    }
    if recorded_or_replayed {
        // Prove attach_backup_right strips any stale designation rather than leaking it.
        cmd.env(SECRET_RIGHTS_ENV, "999999:10");
    }
    let pipe =
        attach_backup_right(&mut cmd, DELIVERY_SLOT, vault, right, recorded_or_replayed).unwrap();
    if recorded_or_replayed {
        assert!(
            pipe.is_none(),
            "recorded/replayed run must receive no right"
        );
    } else {
        assert!(pipe.is_some(), "live backup run must prepare secret pipe");
    }
    let child = spawn_with_rights(cmd, pipe).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "child mode={mode} failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_material_not_in_env_or_argv(material: &[u8]) {
    let hex_mat = hirsel_core_ids::hex::encode(material);
    for arg in std::env::args_os() {
        let bytes = arg.as_encoded_bytes();
        assert!(
            !bytes.windows(material.len()).any(|w| w == material),
            "secret material in argv"
        );
        assert!(
            !bytes
                .windows(hex_mat.len())
                .any(|w| w.eq_ignore_ascii_case(hex_mat.as_bytes())),
            "hex secret material in argv"
        );
    }
    for (k, v) in std::env::vars_os() {
        for raw in [k.as_encoded_bytes(), v.as_encoded_bytes()] {
            assert!(
                !raw.windows(material.len()).any(|w| w == material),
                "secret material in environment"
            );
            assert!(
                !raw.windows(hex_mat.len())
                    .any(|w| w.eq_ignore_ascii_case(hex_mat.as_bytes())),
                "hex secret material in environment"
            );
        }
    }
}

fn verify_child(mode: &str, expected_pub: &[u8]) {
    match mode {
        "seal" => {
            let env_val = std::env::var(SECRET_RIGHTS_ENV).unwrap();
            // SAFETY: getppid has no precondition.
            assert_eq!(
                env_val,
                designation(unsafe { libc::getppid() }, DELIVERY_SLOT)
            );
            let fd = take_inherited(DELIVERY_SLOT).unwrap();
            let received = receive(fd).unwrap();
            let [(at, secret)] = received.as_slice() else {
                panic!("store_seal must receive exactly one right");
            };
            assert_eq!(*at, label(ENTRY_SECRET, 0));
            assert!(secret.origin.opaque());
            assert_eq!(secret.policy, SecretPolicy::parse("sign(ed25519)").unwrap());
            assert_ne!(secret.policy, SecretPolicy::parse("store_restore").unwrap());
            let bytes = secret.bytes.as_ref().unwrap().as_slice();
            assert_eq!(bytes.len(), 48);
            assert_eq!(
                key_wrap::ed25519_public(bytes).unwrap().as_slice(),
                expected_pub
            );
            assert_material_not_in_env_or_argv(bytes);
        }
        "open" => {
            let env_val = std::env::var(SECRET_RIGHTS_ENV).unwrap();
            // SAFETY: getppid has no precondition.
            assert_eq!(
                env_val,
                designation(unsafe { libc::getppid() }, DELIVERY_SLOT)
            );
            let fd = take_inherited(DELIVERY_SLOT).unwrap();
            let received = receive(fd).unwrap();
            let [(at, secret)] = received.as_slice() else {
                panic!("store_open must receive exactly one right");
            };
            assert_eq!(*at, label(ENTRY_SECRET, 0));
            assert!(secret.origin.opaque());
            assert_eq!(secret.policy, SecretPolicy::parse("store_restore").unwrap());
            assert_ne!(secret.policy, SecretPolicy::parse("sign(ed25519)").unwrap());
            let bytes = secret.bytes.as_ref().unwrap().as_slice();
            assert_eq!(bytes.len(), 64);
            let seed = zeroize::Zeroizing::new(<[u8; 64]>::try_from(bytes).unwrap());
            assert_eq!(
                hse1::Opener::from_seed(&seed)
                    .unwrap()
                    .recipient()
                    .public_bytes()
                    .as_slice(),
                expected_pub
            );
            assert_material_not_in_env_or_argv(bytes);
        }
        "recorded-none" => {
            assert!(std::env::var_os(SECRET_RIGHTS_ENV).is_none());
            assert!(
                take_inherited(DELIVERY_SLOT).is_err(),
                "recorded/replayed run must not inherit a secret-rights pipe"
            );
            for (source, policy) in [
                ("sealed:store_backup_checkpoint", "sign(ed25519)"),
                ("sealed:store_backup_opener", "store_restore"),
            ] {
                let err = Granted::read(SecretGrant::new("key", source, policy).unwrap(), 0)
                    .err()
                    .expect("recorded/replayed run must fail to start without backup right");
                assert!(err.contains("SealedRightMissing"), "{source}: {err}");
            }
        }
        other => panic!("unexpected child mode: {other}"),
    }
}

fn init_custody(host: &Path, custody: &Path) -> Vault {
    let recovery = [0x61; 32];
    let rec_out = super::invoke(host, custody, &["recovery-public"], &recovery);
    assert!(rec_out.status.success());
    let rec_pub = String::from_utf8(rec_out.stdout).unwrap();
    let init_out = super::invoke(
        host,
        custody,
        &["init", "--recovery-recipient", rec_pub.trim()],
        b"",
    );
    assert!(
        init_out.status.success(),
        "{}",
        String::from_utf8_lossy(&init_out.stderr)
    );
    Vault::staging(custody, host)
}

#[test]
fn store_backup_right_delivery_pipe_and_recording_refusal() {
    if let Ok(mode) = std::env::var(MODE_ENV) {
        let hex_pub = std::env::var(EXPECTED_PUB_ENV).unwrap();
        let expected_pub = hirsel_core_ids::hex::decode(&hex_pub).unwrap();
        verify_child(&mode, &expected_pub);
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let host = dir.path().join("host");
    let custody = dir.path().join("custody");
    std::fs::create_dir_all(&host).unwrap();
    let vault = init_custody(&host, &custody);

    let cp_pub = vault.make_store_backup_checkpoint().unwrap();
    let op1_pub = vault.make_store_backup_opener(1).unwrap();
    let op2_pub = vault.make_store_backup_opener(2).unwrap();
    assert_ne!(op1_pub, op2_pub);

    // 1. `store_seal` receives one right (set 4 number 0, `sign(ed25519)`), never in env/argv.
    spawn_delivery_child(&vault, BackupRight::Seal, false, None, "seal", &cp_pub);

    // 2. `store_open` resolves the requested epoch and receives one right (set 4 number 0, `store_restore`).
    spawn_delivery_child(
        &vault,
        BackupRight::Open { epoch: 1 },
        false,
        None,
        "open",
        &op1_pub,
    );
    spawn_delivery_child(
        &vault,
        BackupRight::Open { epoch: 2 },
        false,
        None,
        "open",
        &op2_pub,
    );

    // 3. A recorded or replayed run receives NO right (neither pipe nor env) and fails to start.
    spawn_delivery_child(
        &vault,
        BackupRight::Seal,
        true,
        Some(("HIRSEL_RECORD", "/tmp/unused.tape")),
        "recorded-none",
        &[],
    );
    spawn_delivery_child(
        &vault,
        BackupRight::Open { epoch: 1 },
        true,
        Some(("HIRSEL_REPLAY", "1")),
        "recorded-none",
        &[],
    );
}

const BUCKET_MODE_ENV: &str = "HIRSEL_TEST_BUCKET_RIGHTS_CHILD";

const BUCKET_TEST: &str = "sealed_laws::backup_delivery::bucket_helper_key_pairs_ride_the_rights_pipe_never_the_environment";

/// Exercise the ordinary Place reader and Bucket writer as the operator starts them.
#[test]
fn bucket_helper_key_pairs_ride_the_rights_pipe_never_the_environment() {
    use crate::operator_cli::bucket::laws::{Canary, launch_bucket_probe};
    use crate::operator_cli::store_process::BUCKET_TOOL_RIGHTS;
    use hirsel_core_net::secret_rights::{
        BUCKET_READER, BUCKET_TOOL_CRED, BUCKET_WRITER, credential_document, decode,
    };
    use std::io::Read;

    let mut token = String::from("synthetic-session-canary");
    token.extend(std::iter::repeat_n('T', 48 * 1024 - token.len()));
    let modes = [
        (
            BUCKET_READER,
            "AKIAREADER",
            "synthetic-reader-key",
            "",
            "never",
        ),
        (
            BUCKET_WRITER,
            "AKIAWRITER",
            "synthetic-writer-key",
            token.as_str(),
            "2099-01-01T00:00:00Z",
        ),
    ];
    let [reader, writer] = modes;

    match std::env::var(BUCKET_MODE_ENV).as_deref() {
        Ok("read" | "write") => {
            let (number, id, key, token, expiry) =
                if std::env::var(BUCKET_MODE_ENV).unwrap() == "read" {
                    assert!(std::env::var_os("BUCKET_TOOL_PLACE_ENDPOINT").is_some());
                    reader
                } else {
                    assert!(std::env::var_os("BUCKET_TOOL_CHILD_ENDPOINT").is_some());
                    writer
                };
            // SAFETY: getppid has no precondition.
            let ppid = unsafe { libc::getppid() };
            assert_eq!(
                std::env::var(SECRET_RIGHTS_ENV).unwrap(),
                designation(ppid, BUCKET_TOOL_RIGHTS)
            );
            let mut record = zeroize::Zeroizing::new(Vec::new());
            std::fs::File::from(take_inherited(BUCKET_TOOL_RIGHTS).unwrap())
                .read_to_end(&mut record)
                .unwrap();
            let rights = decode(&record).unwrap();
            assert_eq!(rights.len(), 1);
            assert_eq!(rights[0].label, label(BUCKET_TOOL_CRED, number));
            assert_eq!(rights[0].policy, "kdf");
            assert!(
                rights[0].material
                    == credential_document(
                        id.as_bytes(),
                        key.as_bytes(),
                        token.as_bytes(),
                        expiry.as_bytes()
                    )
                    .unwrap()
            );
            for marker in [
                reader.1,
                reader.2,
                writer.1,
                writer.2,
                "synthetic-session-canary",
            ] {
                assert_material_not_in_env_or_argv(marker.as_bytes());
            }
        }
        Ok("driver") => {
            for reader in [true, false] {
                let stdout =
                    launch_bucket_probe(reader, BUCKET_MODE_ENV, BUCKET_TEST, None).unwrap();
                assert!(String::from_utf8_lossy(&stdout).contains("test result: ok. 1 passed;"));
                for (canary, reason) in [
                    (Canary::PlainArgument, "secret material in argv"),
                    (Canary::HexEnvironment, "hex secret material in environment"),
                ] {
                    let error =
                        launch_bucket_probe(reader, BUCKET_MODE_ENV, BUCKET_TEST, Some(canary))
                            .expect_err("the probe must detect a misplaced synthetic canary");
                    assert!(error.to_string().contains(reason), "{error}");
                }
            }
        }
        _ => {
            for member in [
                &b"quo\"te"[..],
                b"back\\slash",
                b"line\nfeed",
                "caf\u{e9}".as_bytes(),
            ] {
                assert!(
                    credential_document(b"AKIA", member, b"", b"never").is_none()
                        && credential_document(member, b"key", b"", b"never").is_none()
                );
            }
            let mut driver = hirsel_test_platform::process::command();
            driver
                .env(BUCKET_MODE_ENV, "driver")
                .env_remove("HIRSEL_RECORD")
                .env_remove("HIRSEL_RECORD_ID")
                .env_remove("HIRSEL_REPLAY");
            for (role, (_, id, key, token, expiry)) in [
                ("HIRSEL_RESTORE_PLACE", reader),
                ("HIRSEL_RESTORE_BUCKET", writer),
            ] {
                for (field, value) in [
                    ("ACCESS_KEY_ID", id),
                    ("SECRET_ACCESS_KEY", key),
                    ("SESSION_TOKEN", token),
                    ("SESSION_EXPIRATION", expiry),
                ] {
                    driver.env(format!("{role}_{field}"), value);
                }
            }
            hirsel_test_platform::process::run_exactly(driver, BUCKET_TEST);
        }
    }
}
