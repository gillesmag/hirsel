use super::*;
use hirsel_rt_kernel::provider::{Outcome, Request};
use std::io;

#[test]
fn host_random_failure_ends_run() {
    use hirsel_rt_host::os::{OsProvider, probe};
    use hirsel_rt_host::provider::RANDOM;
    use hirsel_rt_kernel::provider::Buffer;

    const CASE: &str = "HIRSEL_TEST_HOST_RANDOM_FAILURE";
    const DELIVERY: &str = "host.random reached delivery";

    if let Ok(case) = std::env::var(CASE) {
        READ.set(Some(|data, len, _| {
            if std::env::var(CASE).as_deref() == Ok("partial") && len == 32 {
                // SAFETY: the syscall seam was given 32 writable bytes.
                unsafe { data.write_bytes(0x5a, 8) };
                Ok(8)
            } else {
                Err(io::Error::from_raw_os_error(libc::EIO))
            }
        }));
        assert!(case == "immediate" || case == "partial");
        let mut bytes = [0_u8; 32];
        let mut request = Request {
            operation: RANDOM,
            mode: 0,
            handle: 0,
            path: std::ptr::null(),
            path_len: 0,
            buffer: Buffer {
                data: bytes.as_mut_ptr(),
                len: 0,
                capacity: bytes.len(),
            },
            site: 0,
        };
        let mut os = OsProvider::from_streams(None, None);
        let provider = os.provider();
        probe::CALLS.set(Some(Vec::new()));
        // SAFETY: os and the exclusive request buffer stay pinned through delivery.
        unsafe {
            let step = (provider.issue)(provider.state, &mut request, 0);
            (provider.deliver)(provider.state, &mut request, step.outcome);
        }
        if probe::CALLS
            .take()
            .unwrap()
            .iter()
            .any(|c| c.0 == probe::DELIVER)
        {
            eprintln!("{DELIVERY}");
        }
        return;
    }

    for case in ["immediate", "partial"] {
        let output = hirsel_test_platform::process::command()
            .args([
                "--exact",
                "host::os::random::tests::host_random_failure_ends_run",
                "--nocapture",
            ])
            .env(CASE, case)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains(DELIVERY), "{case}: {stderr}");
        assert_eq!(output.status.code(), Some(102), "{case}: {stderr}");
        let error = io::Error::from_raw_os_error(libc::EIO);
        assert!(
            stderr.contains(&format!("host.random: {error}")),
            "{case}: {stderr}"
        );
    }
}
