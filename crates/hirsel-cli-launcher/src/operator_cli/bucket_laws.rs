use super::{BUCKET_READER, answer, store_process};
use hirsel_core_net::secret_rights::{self, BUCKET_TOOL_CRED, SECRET_RIGHTS_ENV};
use std::io::Read;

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
