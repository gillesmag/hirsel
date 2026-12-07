use hirsel_core_net::secret_rights::*;
use hirsel_rt_host::secret::rights::{SeatRights, inspect_streamed_bootstrap_for_test};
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
        "legacy-net-and-cred",
        "legacy-net-only",
        "legacy-two-descriptors",
        "duplicate-fd",
        "non-wake",
        "no-ceiling",
        "ceiling-not-a-number",
    ] {
        let mut records = base_coords();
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
            "valid" | "non-wake" | "no-ceiling" | "ceiling-not-a-number" => {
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
