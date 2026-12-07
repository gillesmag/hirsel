use super::{BUCKET_READER, answer, store_process};
use hirsel_core_net::secret_rights::{self, BUCKET_TOOL_CRED, SECRET_RIGHTS_ENV};
use std::io::Read;

pub(crate) enum Canary {
    PlainArgument,
    HexEnvironment,
}

pub(crate) fn launch_bucket_probe(
    reader: bool,
    mode: &str,
    test: &str,
    canary: Option<Canary>,
) -> Result<Vec<u8>, super::Failure> {
    let probe = hirsel_test_platform::process::command();
    let scratch = tempfile::tempdir().unwrap();
    let work = std::fs::File::open(scratch.path()).unwrap();
    let helper = std::path::Path::new(probe.get_program());
    let mut command = store_process::command_for(helper, &work, &work).unwrap();
    command.args(probe.get_args());
    command.env(mode, if reader { "read" } else { "write" });
    match canary {
        Some(Canary::PlainArgument) => {
            command.args(["--skip", "synthetic-reader-key"]);
        }
        Some(Canary::HexEnvironment) => {
            command.env(
                "HIRSEL_TEST_CREDENTIAL_CANARY",
                hirsel_core_ids::hex::encode(b"synthetic-writer-key"),
            );
        }
        None => {}
    }
    let location = |prefix: &str| super::Coordinates {
        endpoint: "https://objects.example".to_owned(),
        region: "test".to_owned(),
        bucket: "bucket-test".to_owned(),
        prefix: prefix.to_owned(),
    };
    let args = [test.to_owned(), "--nocapture".to_owned()];
    if reader {
        super::PlaceSourceProfile {
            place: location("place/"),
            code: location("code/"),
            checkpoint_signer: "00".repeat(32),
            checkpoint_deployment: "test-deployment".to_owned(),
            checkpoint_tenant: "test-tenant".to_owned(),
            retired: None,
        }
        .answer_directory(command, "--exact", &args)
    } else {
        super::Destination {
            location: location("backup/"),
            level: "bucket".to_owned(),
            source_place: None,
            host_stream: None,
        }
        .answer_with(command, None, "--exact", &args)
    }
}

const MODE: &str = "HIRSEL_TEST_BUCKET_RIGHTS_MODE";

#[test]
fn ordinary_bucket_launch_refuses_credentials_in_recording_and_replay() {
    const TEST: &str = "operator_cli::bucket::laws::ordinary_bucket_launch_refuses_credentials_in_recording_and_replay";
    const FLAGS: [&str; 3] = ["HIRSEL_RECORD", "HIRSEL_RECORD_ID", "HIRSEL_REPLAY"];
    let document =
        || secret_rights::credential_document(b"reader-id", b"reader-key", b"", b"never").unwrap();

    match std::env::var(MODE).as_deref() {
        Ok("helper") => {
            assert!(std::env::var_os(SECRET_RIGHTS_ENV).is_some());
            let fd =
                hirsel_rt_host::entry::take_inherited(store_process::BUCKET_TOOL_RIGHTS).unwrap();
            let mut record = Vec::new();
            std::fs::File::from(fd).read_to_end(&mut record).unwrap();
            let rights = secret_rights::decode(&record).unwrap();
            assert_eq!(rights.len(), 1);
            assert_eq!(
                rights[0].label,
                secret_rights::label(BUCKET_TOOL_CRED, BUCKET_READER)
            );
            assert!(rights[0].material == document());
        }
        Ok("driver") => {
            let mut helper = hirsel_test_platform::process::command();
            helper
                .env_clear()
                .env(MODE, "helper")
                .args(["--exact", TEST]);
            let result = answer(
                helper,
                vec![store_process::bucket_right(BUCKET_READER, document())],
            );
            if FLAGS.iter().any(|name| std::env::var_os(name).is_some()) {
                let error = result.expect_err("the bucket tool must refuse recording or replay");
                assert!(
                    error
                        .to_string()
                        .contains("bucket credentials require a live run")
                );
            } else {
                let stdout = result.unwrap();
                assert!(String::from_utf8_lossy(&stdout).contains("test result: ok. 1 passed;"));
            }
        }
        _ => {
            for flag in [None, Some(FLAGS[0]), Some(FLAGS[1]), Some(FLAGS[2])] {
                let mut driver = hirsel_test_platform::process::command();
                driver.env(MODE, "driver");
                for name in FLAGS {
                    driver.env_remove(name);
                }
                if let Some(flag) = flag {
                    driver.env(flag, "synthetic");
                }
                hirsel_test_platform::process::run_exactly(driver, TEST);
            }
        }
    }
}

#[test]
fn malformed_fleet_credential_diagnostic_is_fixed() {
    for document in [
        br#"{"AccessKeyId":"test-id","SecretAccessKey":"key-marker\u0021","Token":"token-marker","Expiration":"never"}"#.as_slice(),
        br#"{"AccessKeyId":"test-id","SecretAccessKey":"key-marker","Token":"token-marker\u0021","Expiration":"never"}"#,
    ] {
        let error = super::Credential::parse(document)
            .err()
            .expect("an escaped credential must be refused");
        let diagnostic = error.to_string();
        assert!(!diagnostic.contains("key-marker"), "diagnostic contains key material");
        assert!(!diagnostic.contains("token-marker"), "diagnostic contains token material");
        assert_eq!(diagnostic, "invalid sealed Fleet credential document");
    }
}
