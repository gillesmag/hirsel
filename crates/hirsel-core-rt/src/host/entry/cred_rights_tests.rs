use hirsel_core_net::secret_rights::*;
use hirsel_rt_host::secret::rights::{SeatRights, inspect_cred_rights_bootstrap_for_test};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;

fn document(key_id: &str, secret: &str) -> Vec<u8> {
    format!(
        r#"{{"AccessKeyId":"{key_id}","SecretAccessKey":"{secret}","Token":"","Expiration":"never"}}"#
    )
    .into_bytes()
}

fn cred(number: u32, policy: &str, material: Vec<u8>) -> SecretRight {
    SecretRight {
        label: label(EDGE_DNS_CRED, number),
        policy: policy.into(),
        material: material.into(),
    }
}

/// A bucket helper's key pair `number` (set 7), with a session token that lapses in 2099.
fn bucket(number: u32, key_id: &str, secret: &str) -> SecretRight {
    SecretRight {
        label: label(BUCKET_TOOL_CRED, number),
        policy: "kdf".into(),
        material: credential_document(
            key_id.as_bytes(),
            secret.as_bytes(),
            b"session-token",
            b"2099-01-01T00:00:00Z",
        )
        .unwrap(),
    }
}

fn send_pipe(records: &[SecretRight]) -> OwnedFd {
    let (reader, writer) = pipe().unwrap();
    std::fs::File::from(writer)
        .write_all(&encode(records).unwrap())
        .unwrap();
    reader
}

/// A launch's DNS credentials (set 6) and a bucket helper's key pairs (set 7) reach only
/// the Runner's `cred_right`: a dedicated process holds 0..N of them as sealed `Cred`s
/// beside a Fleet seat, `runner.secret_rights()` never lists one, and a packed seat,
/// another policy or a repeated label refuses the start.
#[test]
fn edge_dns_cred_rights_are_private_sealed_creds_of_a_dedicated_process() {
    const TEST: &str = "host::entry::cred_rights_tests::edge_dns_cred_rights_are_private_sealed_creds_of_a_dedicated_process";
    const CHILD: &str = "HIRSEL_TEST_EDGE_DNS_CRED";
    const PIPE_FD: i32 = 91;

    if let Some(case) = std::env::var_os(CHILD) {
        let case = case.to_string_lossy();
        // SAFETY: isolated child process startup thread.
        let result = unsafe { inspect_cred_rights_bootstrap_for_test() };
        match &*case {
            "none" => {
                let (held, public) = result.unwrap();
                assert!(held.is_empty());
                assert_eq!(public, [label(EDGE_DNS, 0)]);
            }
            "bucket-static" => {
                let (held, public) = result.unwrap();
                assert_eq!(
                    held,
                    [(
                        label(BUCKET_TOOL_CRED, BUCKET_READER),
                        b"bucket-id".to_vec(),
                        b"bucket-key".to_vec(),
                        u64::MAX
                    )]
                );
                assert!(public.is_empty());
            }
            "bucket-pair" => {
                let (held, public) = result.unwrap();
                let held: Vec<_> = held
                    .into_iter()
                    .map(|(label, key, secret, expires)| {
                        (label, String::from_utf8(key).unwrap(), secret, expires)
                    })
                    .collect();
                let lapses =
                    hirsel_core_net::credential_expiration_ns(b"2099-01-01T00:00:00Z").unwrap();
                assert_eq!(
                    held,
                    [
                        (
                            label(BUCKET_TOOL_CRED, BUCKET_READER),
                            "AKIAREAD".to_owned(),
                            b"secret-read".to_vec(),
                            lapses
                        ),
                        (
                            label(BUCKET_TOOL_CRED, BUCKET_WRITER),
                            "AKIAWRITE".to_owned(),
                            b"secret-write".to_vec(),
                            lapses
                        ),
                    ]
                );
                assert!(public.is_empty());
            }
            "two-with-seat" => {
                let (held, public) = result.unwrap();
                let held: Vec<_> = held
                    .into_iter()
                    .map(|(label, key, secret, expires)| {
                        (label, String::from_utf8(key).unwrap(), secret, expires)
                    })
                    .collect();
                assert_eq!(
                    held,
                    [
                        (
                            label(EDGE_DNS_CRED, 1),
                            "AKIAONE".to_owned(),
                            b"secret-one".to_vec(),
                            u64::MAX
                        ),
                        (
                            label(EDGE_DNS_CRED, 3),
                            "AKIATWO".to_owned(),
                            b"secret-two".to_vec(),
                            u64::MAX
                        ),
                    ]
                );
                // Only the Cloudflare token and the KEK stay public.
                assert_eq!(public, [label(EDGE_KEK, 1), label(EDGE_DNS, 0)]);
            }
            _ => assert!(result.is_err(), "case {case} unexpectedly succeeded"),
        }
        return;
    }

    // A packed seat receives no credential right, whatever else it holds.
    for records in [
        vec![cred(0, "kdf", document("AKIAPACKED", "secret"))],
        vec![bucket(BUCKET_WRITER, "AKIAPACKED", "secret")],
        vec![
            SecretRight {
                label: label(FLEET_SEAT, SEAT_ENDPOINT),
                policy: "text".into(),
                material: b"https://127.0.0.1".to_vec().into(),
            },
            cred(0, "kdf", document("AKIAPACKED", "secret")),
        ],
    ] {
        for streamed in [false, true] {
            assert!(SeatRights::receive(send_pipe(&records), streamed).is_err());
        }
    }

    let seat = || -> Vec<SecretRight> {
        [
            (SEAT_ENDPOINT, "text", "https://127.0.0.1"),
            (SEAT_REGION, "text", "test"),
            (SEAT_BUCKET, "text", "bucket"),
            (SEAT_NET, "net", "Connect 127.0.0.1/32 443-443"),
            (SEAT_CRED, "kdf", "sealed:bucket"),
            (SEAT_CRED_MATERIAL, "kdf", "synthetic seat credential"),
        ]
        .into_iter()
        .map(|(field, policy, value)| SecretRight {
            label: label(FLEET_SEAT, field),
            policy: policy.into(),
            material: value.as_bytes().to_vec().into(),
        })
        .collect()
    };
    let public = || -> Vec<SecretRight> {
        vec![
            SecretRight {
                label: label(EDGE_KEK, 1),
                policy: "wrap".into(),
                material: vec![42; 32].into(),
            },
            SecretRight {
                label: label(EDGE_DNS, 0),
                policy: "tls_send(api.cloudflare.com)".into(),
                material: b"cloudflare-token".to_vec().into(),
            },
        ]
    };
    for case in [
        "none",
        "two-with-seat",
        "bucket-pair",
        "bucket-static",
        "other-policy",
        "duplicate-label",
        "bucket-duplicate",
        "bucket-invalid-slot",
        "dns-temporary",
        "dns-unclosed",
        "dns-duplicate-field",
        "dns-control-byte",
        "bucket-unclosed",
        "bucket-duplicate-field",
        "bucket-control-byte",
        "bucket-trailing",
        "bucket-no-token",
        "bucket-static-token",
        "bucket-invalid-expiration",
    ] {
        let records = match case {
            "none" => vec![public().remove(1)],
            // A Store bucket helper's reader and writer (set 7), with no seat.
            "bucket-pair" => vec![
                bucket(BUCKET_READER, "AKIAREAD", "secret-read"),
                bucket(BUCKET_WRITER, "AKIAWRITE", "secret-write"),
            ],
            "bucket-static" => vec![SecretRight {
                label: label(BUCKET_TOOL_CRED, BUCKET_READER),
                policy: "kdf".into(),
                material: document("bucket-id", "bucket-key").into(),
            }],
            "dns-temporary" => vec![cred(
                0,
                "kdf",
                br#"{"AccessKeyId":"id","SecretAccessKey":"key","Token":"session","Expiration":"2099-01-01T00:00:00Z"}"#.to_vec(),
            )],
            "dns-unclosed" | "bucket-unclosed" => {
                let mut bytes = document("id", "key");
                bytes.pop();
                vec![private_document_case(case, bytes)]
            }
            "dns-duplicate-field" | "bucket-duplicate-field" => vec![private_document_case(
                case,
                br#"{"AccessKeyId":"id","AccessKeyId":"another","SecretAccessKey":"key","Token":"","Expiration":"never"}"#.to_vec(),
            )],
            "dns-control-byte" | "bucket-control-byte" => {
                vec![private_document_case(case, document("id", "key\u{7f}"))]
            }
            "bucket-trailing" => {
                let mut bytes = document("id", "key");
                bytes.extend_from_slice(b"{}");
                vec![private_document_case(case, bytes)]
            }
            "bucket-no-token" => vec![private_document_case(
                case,
                br#"{"AccessKeyId":"id","SecretAccessKey":"key","Token":"","Expiration":"2099-01-01T00:00:00Z"}"#.to_vec(),
            )],
            "bucket-static-token" => vec![private_document_case(
                case,
                br#"{"AccessKeyId":"id","SecretAccessKey":"key","Token":"session","Expiration":"never"}"#.to_vec(),
            )],
            "bucket-invalid-expiration" => vec![private_document_case(
                case,
                br#"{"AccessKeyId":"id","SecretAccessKey":"key","Token":"session","Expiration":"invalid"}"#.to_vec(),
            )],
            "bucket-duplicate" => vec![
                bucket(BUCKET_WRITER, "AKIAONE", "secret-one"),
                bucket(BUCKET_WRITER, "AKIATWO", "secret-two"),
            ],
            "bucket-invalid-slot" => vec![bucket(2, "bucket-id", "bucket-key")],
            "two-with-seat" => {
                let mut records = public();
                records.insert(1, cred(1, "kdf", document("AKIAONE", "secret-one")));
                records.extend(seat());
                records.push(cred(3, "kdf", document("AKIATWO", "secret-two")));
                records
            }
            "other-policy" => vec![cred(
                0,
                "tls_send(route53.amazonaws.com)",
                document("AKIAOTHER", "secret"),
            )],
            "duplicate-label" => vec![
                cred(0, "kdf", document("AKIAONE", "secret-one")),
                cred(0, "kdf", document("AKIATWO", "secret-two")),
            ],
            _ => unreachable!(),
        };
        let reader = send_pipe(&records);
        // SAFETY: duplicates an open test descriptor above the target slot.
        let raw = unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 92) };
        assert!(raw >= 92);
        // SAFETY: the duplicate is this test's own descriptor.
        let reader = unsafe { OwnedFd::from_raw_fd(raw) };
        let mut child = hirsel_test_platform::process::command();
        child.args(["--exact", TEST]).env(CHILD, case).env(
            SECRET_RIGHTS_ENV,
            designation(std::process::id() as i32, PIPE_FD),
        );
        // SAFETY: installs only this child's right before exec.
        unsafe {
            child.pre_exec(move || {
                if libc::dup2(reader.as_raw_fd(), PIPE_FD) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
            "{case}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn private_document_case(case: &str, bytes: Vec<u8>) -> SecretRight {
    let set = if case.starts_with("dns-") {
        EDGE_DNS_CRED
    } else {
        BUCKET_TOOL_CRED
    };
    SecretRight {
        label: label(set, 0),
        policy: "kdf".into(),
        material: bytes.into(),
    }
}
