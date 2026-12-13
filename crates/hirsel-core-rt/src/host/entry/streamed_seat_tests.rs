use hirsel_core_net::secret_rights::*;
use hirsel_rt_host::secret::rights::{
    SeatRights, inspect_fork_bootstrap_for_test, inspect_streamed_bootstrap_for_test,
};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;

#[test]
fn streamed_seat_refuses_legacy_bucket_rights_and_requires_object_link() {
    const TEST: &str = "host::entry::streamed_seat_tests::streamed_seat_refuses_legacy_bucket_rights_and_requires_object_link";
    const CHILD: &str = "HIRSEL_TEST_STREAMED_SEAT";
    const PIPE_FD: i32 = 91;
    const DATA_FD: i32 = 10;
    const CONTROL_FD: i32 = 11;
    const OBJECT_FD: i32 = 14;

    if let Some(case) = std::env::var_os(CHILD) {
        let case = case.to_string_lossy();
        let wake = case != "non-wake";
        // SAFETY: isolated child process startup thread.
        let result = unsafe { inspect_streamed_bootstrap_for_test(wake) };
        if case == "valid" {
            result.unwrap();
        } else {
            assert!(result.is_err(), "case {case} unexpectedly succeeded");
        }
        return;
    }

    let base_coords = || -> Vec<SecretRight> {
        [
            (SEAT_ENDPOINT, "text", "https://127.0.0.1"),
            (SEAT_REGION, "text", "us-east-1"),
            (SEAT_BUCKET, "text", "drill"),
            (SEAT_PREFIX, "text", "fleet/place/1/"),
        ]
        .into_iter()
        .map(|(field, policy, value)| SecretRight {
            label: label(FLEET_SEAT, field),
            policy: policy.into(),
            material: value.as_bytes().to_vec().into(),
        })
        .collect()
    };
    let legacy_bucket = || -> Vec<SecretRight> {
        [
            (SEAT_NET, "net", "Connect 127.0.0.1/32 443-443"),
            (SEAT_CRED, "kdf", "sealed:fleet_bucket"),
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

    // Packed SeatRights::receive + attach_journal: valid without cred/Net, refused with old cred/Net.
    let send_pipe = |records: &[SecretRight]| {
        let (reader, writer) = pipe().unwrap();
        std::fs::File::from(writer)
            .write_all(&encode(records).unwrap())
            .unwrap();
        reader
    };
    let make_key = |seed| {
        hirsel_core_net::sign_key::from_seed(
            hirsel_core_net::key_wrap::SignAlg::Ed25519,
            &[seed; 32],
        )
        .unwrap()
    };
    let key = make_key(1);
    let other = make_key(2);
    let signed = |public: &[u8]| {
        let mut records = base_coords();
        records.push(SecretRight {
            label: label(FLEET_SEAT, SEAT_CHECKPOINT_KEY),
            policy: "sign(ed25519)".into(),
            material: key.document.clone(),
        });
        for (field, text) in [
            (SEAT_CHECKPOINT_DEPLOYMENT, "deploy".into()),
            (SEAT_CHECKPOINT_TENANT, "acme".into()),
            (SEAT_CHECKPOINT_SIGNER, hirsel_core_ids::hex::encode(public)),
        ] {
            records.push(SecretRight {
                label: label(FLEET_SEAT, field),
                policy: "text".into(),
                material: text.into_bytes().into(),
            });
        }
        records
    };
    // A streamed seat never holds the custody key, even a well-formed one: its journal
    // helper signs its base MANIFESTs for its own Store (STORE-SPEC §15.3).
    assert!(SeatRights::receive(send_pipe(&signed(&key.public)), true).is_err());
    assert!(SeatRights::receive(send_pipe(&signed(&other.public)), true).is_err());
    let mut valid_packed = SeatRights::receive(send_pipe(&base_coords()), true).unwrap();
    let (d1, _d2) = UnixStream::pair().unwrap();
    let (c1, _c2) = UnixStream::pair().unwrap();
    let (o1, _o2) = UnixStream::pair().unwrap();
    valid_packed
        .attach_journal(d1.into(), c1.into(), o1.into())
        .unwrap();

    let mut legacy_packed = base_coords();
    legacy_packed.extend(legacy_bucket());
    assert!(SeatRights::receive(send_pipe(&legacy_packed), true).is_err());

    let mut net_only_packed = base_coords();
    net_only_packed.push(SecretRight {
        label: label(FLEET_SEAT, SEAT_NET),
        policy: "net".into(),
        material: b"Connect 127.0.0.1/32 443-443".to_vec().into(),
    });
    assert!(SeatRights::receive(send_pipe(&net_only_packed), true).is_err());

    // A packed seat takes its phases from its pack host's pool, never from a ceiling of its own.
    let mut ceiling_packed = base_coords();
    ceiling_packed.push(SecretRight {
        label: label(FLEET_SEAT, SEAT_WORKSPACE_CEILING),
        policy: "text".into(),
        material: b"67108864".to_vec().into(),
    });
    assert!(SeatRights::receive(send_pipe(&ceiling_packed), true).is_err());

    let lift = |fd: i32| -> OwnedFd {
        // SAFETY: duplicates an open test descriptor above target slots.
        let raw = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 92) };
        assert!(raw >= 92);
        unsafe { OwnedFd::from_raw_fd(raw) }
    };

    // Dedicated bootstrap cases.
    for case in [
        "valid",
        "signed",
        "wrong-signer",
        "legacy-net-and-cred",
        "legacy-net-only",
        "legacy-two-descriptors",
        "duplicate-fd",
        "non-wake",
        "no-ceiling",
        "ceiling-not-a-number",
    ] {
        let mut records = match case {
            "signed" => signed(&key.public),
            "wrong-signer" => signed(&other.public),
            _ => base_coords(),
        };
        let fd_right = |field, fd: i32| SecretRight {
            label: label(FLEET_SEAT, field),
            policy: "fd".into(),
            material: fd.to_string().into_bytes().into(),
        };
        let ceiling = |text: &str| SecretRight {
            label: label(FLEET_SEAT, SEAT_WORKSPACE_CEILING),
            policy: "text".into(),
            material: text.as_bytes().to_vec().into(),
        };
        // Every case but the two that test it states a valid ceiling, so each refusal
        // is the one it names.
        match case {
            "no-ceiling" => {}
            "ceiling-not-a-number" => records.push(ceiling("64 MiB")),
            _ => records.push(ceiling("67108864")),
        }
        match case {
            "valid"
            | "signed"
            | "wrong-signer"
            | "non-wake"
            | "no-ceiling"
            | "ceiling-not-a-number" => {
                records.push(fd_right(SEAT_JOURNAL_DATA, DATA_FD));
                records.push(fd_right(SEAT_JOURNAL_CONTROL, CONTROL_FD));
                records.push(fd_right(SEAT_JOURNAL_OBJECT, OBJECT_FD));
            }
            "legacy-net-and-cred" => {
                records.extend(legacy_bucket());
                records.push(fd_right(SEAT_JOURNAL_DATA, DATA_FD));
                records.push(fd_right(SEAT_JOURNAL_CONTROL, CONTROL_FD));
                records.push(fd_right(SEAT_JOURNAL_OBJECT, OBJECT_FD));
            }
            "legacy-net-only" => {
                records.push(SecretRight {
                    label: label(FLEET_SEAT, SEAT_NET),
                    policy: "net".into(),
                    material: b"Connect 127.0.0.1/32 443-443".to_vec().into(),
                });
                records.push(fd_right(SEAT_JOURNAL_DATA, DATA_FD));
                records.push(fd_right(SEAT_JOURNAL_CONTROL, CONTROL_FD));
                records.push(fd_right(SEAT_JOURNAL_OBJECT, OBJECT_FD));
            }
            "legacy-two-descriptors" => {
                records.push(fd_right(SEAT_JOURNAL_DATA, DATA_FD));
                records.push(fd_right(SEAT_JOURNAL_CONTROL, CONTROL_FD));
            }
            "duplicate-fd" => {
                records.push(fd_right(SEAT_JOURNAL_DATA, DATA_FD));
                records.push(fd_right(SEAT_JOURNAL_CONTROL, CONTROL_FD));
                records.push(fd_right(SEAT_JOURNAL_OBJECT, CONTROL_FD));
            }
            _ => unreachable!(),
        }
        let reader = send_pipe(&records);
        let (d_child, _d_peer) = UnixStream::pair().unwrap();
        let (c_child, _c_peer) = UnixStream::pair().unwrap();
        let (o_child, _o_peer) = UnixStream::pair().unwrap();
        let reader = lift(reader.as_raw_fd());
        let d_child = lift(d_child.as_raw_fd());
        let c_child = lift(c_child.as_raw_fd());
        let o_child = lift(o_child.as_raw_fd());
        let mut child = hirsel_test_platform::process::command();
        child.args(["--exact", TEST]).env(CHILD, case).env(
            SECRET_RIGHTS_ENV,
            designation(std::process::id() as i32, PIPE_FD),
        );
        // SAFETY: installs only this child's test descriptors before exec.
        unsafe {
            child.pre_exec(move || {
                for (src, dst) in [
                    (reader.as_raw_fd(), PIPE_FD),
                    (d_child.as_raw_fd(), DATA_FD),
                    (c_child.as_raw_fd(), CONTROL_FD),
                    (o_child.as_raw_fd(), OBJECT_FD),
                ] {
                    if libc::dup2(src, dst) < 0 {
                        return Err(io::Error::last_os_error());
                    }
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

/// A fork worker's set-3 right holds its coordinates and fork links only: a code
/// link needs a place link, and a credential, Net, journal slot or checkpoint key beside a
/// fork link refuses the start, as does a serving (wake) start: fork links belong to the
/// launcher's fork helpers alone.
#[test]
fn fork_worker_takes_only_its_fork_links() {
    const TEST: &str = "host::entry::streamed_seat_tests::fork_worker_takes_only_its_fork_links";
    const CHILD: &str = "HIRSEL_TEST_FORK_SEAT";
    const PIPE_FD: i32 = 91;
    const DATA_FD: i32 = 10;
    const CONTROL_FD: i32 = 11;
    const OBJECT_FD: i32 = 14;
    const PLACE_FD: i32 = 20;
    const CODE_FD: i32 = 21;
    const CASES: [&str; 10] = [
        "place-and-code",
        "place-only",
        "code-only",
        "same-fd",
        "wake",
        "net-and-cred",
        "bucket-reader",
        "journal",
        "checkpoint-key",
        "ceiling",
    ];

    if let Some(case) = std::env::var_os(CHILD) {
        let case = case.to_string_lossy();
        // SAFETY: isolated child process startup thread.
        let result =
            unsafe { inspect_fork_bootstrap_for_test(case == "wake", case == "place-and-code") };
        if matches!(&*case, "place-and-code" | "place-only") {
            result.unwrap();
        } else {
            assert!(result.is_err(), "case {case} unexpectedly succeeded");
        }
        return;
    }

    let right = |set, field, policy: &str, material: &[u8]| SecretRight {
        label: label(set, field),
        policy: policy.into(),
        material: material.to_vec().into(),
    };
    let fd_right = |field, fd: i32| right(FLEET_SEAT, field, "fd", fd.to_string().as_bytes());
    let lift = |fd: i32| -> OwnedFd {
        // SAFETY: duplicates an open test descriptor above target slots.
        let raw = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 92) };
        assert!(raw >= 92);
        unsafe { OwnedFd::from_raw_fd(raw) }
    };
    for case in CASES {
        let mut records: Vec<SecretRight> = [
            (SEAT_ENDPOINT, "https://127.0.0.1"),
            (SEAT_REGION, "us-east-1"),
            (SEAT_BUCKET, "drill"),
            (SEAT_PREFIX, "fleet/place/1/"),
        ]
        .into_iter()
        .map(|(field, value)| right(FLEET_SEAT, field, "text", value.as_bytes()))
        .collect();
        match case {
            "code-only" => {}
            _ => records.push(fd_right(FORK_PLACE_LINK, PLACE_FD)),
        }
        match case {
            "place-only" => {}
            "same-fd" => records.push(fd_right(FORK_CODE_LINK, PLACE_FD)),
            _ => records.push(fd_right(FORK_CODE_LINK, CODE_FD)),
        }
        match case {
            "net-and-cred" => {
                records.push(right(
                    FLEET_SEAT,
                    SEAT_NET,
                    "net",
                    b"Connect 127.0.0.1/32 443-443",
                ));
                records.push(right(FLEET_SEAT, SEAT_CRED, "kdf", b"sealed:fleet_bucket"));
                records.push(right(FLEET_SEAT, SEAT_CRED_MATERIAL, "kdf", b"synthetic"));
            }
            "bucket-reader" => records.push(SecretRight {
                label: label(BUCKET_TOOL_CRED, BUCKET_READER),
                policy: "kdf".into(),
                material: credential_document(
                    b"AKIAFORK",
                    b"fork-secret",
                    b"session-token",
                    b"2099-01-01T00:00:00Z",
                )
                .unwrap()
                .into(),
            }),
            "journal" => {
                records.push(right(
                    FLEET_SEAT,
                    SEAT_WORKSPACE_CEILING,
                    "text",
                    b"67108864",
                ));
                records.push(fd_right(SEAT_JOURNAL_DATA, DATA_FD));
                records.push(fd_right(SEAT_JOURNAL_CONTROL, CONTROL_FD));
                records.push(fd_right(SEAT_JOURNAL_OBJECT, OBJECT_FD));
            }
            "checkpoint-key" => {
                let key = hirsel_core_net::sign_key::from_seed(
                    hirsel_core_net::key_wrap::SignAlg::Ed25519,
                    &[1; 32],
                )
                .unwrap();
                records.push(right(
                    FLEET_SEAT,
                    SEAT_CHECKPOINT_KEY,
                    "sign(ed25519)",
                    &key.document,
                ));
                let signer = hirsel_core_ids::hex::encode(&key.public);
                for (field, text) in [
                    (SEAT_CHECKPOINT_DEPLOYMENT, "deploy"),
                    (SEAT_CHECKPOINT_TENANT, "acme"),
                    (SEAT_CHECKPOINT_SIGNER, &*signer),
                ] {
                    records.push(right(FLEET_SEAT, field, "text", text.as_bytes()));
                }
            }
            "ceiling" => records.push(right(
                FLEET_SEAT,
                SEAT_WORKSPACE_CEILING,
                "text",
                b"67108864",
            )),
            _ => {}
        }
        let (reader, writer) = pipe().unwrap();
        std::fs::File::from(writer)
            .write_all(&encode(&records).unwrap())
            .unwrap();
        let mut held = vec![(lift(reader.as_raw_fd()), PIPE_FD)];
        let mut peers = Vec::new();
        for target in [DATA_FD, CONTROL_FD, OBJECT_FD, PLACE_FD, CODE_FD] {
            let (child_end, peer) = UnixStream::pair().unwrap();
            held.push((lift(child_end.as_raw_fd()), target));
            peers.push(peer);
        }
        let mut child = hirsel_test_platform::process::command();
        child.args(["--exact", TEST]).env(CHILD, case).env(
            SECRET_RIGHTS_ENV,
            designation(std::process::id() as i32, PIPE_FD),
        );
        // SAFETY: installs only this child's test descriptors before exec.
        unsafe {
            child.pre_exec(move || {
                for (src, dst) in &held {
                    if libc::dup2(src.as_raw_fd(), *dst) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let output = child.output().unwrap();
        drop(peers);
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
            "{case}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
