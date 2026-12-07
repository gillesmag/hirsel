use crate::operator_cli::store_process::{BackupRight, attach_backup_right};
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
    let child = cmd.spawn().unwrap();
    drop(cmd);
    if let Some(pipe) = pipe {
        pipe.deliver().unwrap();
    }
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
        assert!(!bytes.windows(material.len()).any(|w| w == material));
        assert!(
            !bytes
                .windows(hex_mat.len())
                .any(|w| w == hex_mat.as_bytes())
        );
    }
    for (k, v) in std::env::vars_os() {
        for raw in [k.as_encoded_bytes(), v.as_encoded_bytes()] {
            assert!(!raw.windows(material.len()).any(|w| w == material));
            assert!(!raw.windows(hex_mat.len()).any(|w| w == hex_mat.as_bytes()));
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
