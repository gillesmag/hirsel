use super::*;
use hirsel_rt_kernel::provider::Request;
use hirsel_rt_kernel::provider::{Buffer, STEP_PENDING};

#[test]
fn compiler_issue_parks_and_abort_releases_the_call() {
    let operations = &hirsel_core_os_compiler_ops;
    let binding = (operations.bind)("/absent-hirsel-worker".into(), None, &[]).unwrap();
    let mut os = hirsel_rt_host::os::OsProvider::from_streams(None, None);
    let provider = os.provider_with(None, Some(operations), None);
    let mut call = Call::default();
    // One structurally valid head with no dependencies or history.
    let mut input = Vec::from(64u64.to_le_bytes());
    input.extend([b'0'; 64]);
    input.extend([0; 24]);
    let mut row = Request {
        operation: hirsel_rt_host::provider::CHECK_LIBRARY,
        mode: 0,
        handle: binding.handle,
        site: 0,
        path: (&raw mut call).cast(),
        path_len: 0,
        buffer: Buffer {
            data: input.as_mut_ptr(),
            len: input.len(),
            capacity: input.capacity(),
        },
    };
    // The provider borrows this call only through delivery or abort.
    unsafe {
        assert_eq!(
            (provider.issue)(provider.state, &mut row, 7).kind,
            STEP_PENDING
        );
        (provider.abort)(
            provider.state,
            &mut row,
            7,
            hirsel_rt_kernel::provider::ABORT_CANCEL,
        );
    }
    assert!(call.pending.is_none());
    assert!(call.reply.is_empty());
}

#[test]
fn compiler_settings_runs_registry_validation_hook() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.hcfg");
    std::fs::write(
        &settings,
        "registry.Settings(\n    host: Host(\n        registry: Some(Registry(\n            upload: Some(Upload(frame_bytes: Some(200), total_bytes: Some(100))),\n        )),\n    ),\n)\n",
    )
    .unwrap();
    let error =
        (hirsel_core_os_compiler_ops.bind)("/absent-hirsel-worker".into(), Some(&settings), &[])
            .err()
            .expect("invalid upload bounds must be rejected by check_upload hook");
    let text = error.to_string();
    assert!(
        text.contains("host.registry.upload.frame_bytes exceeds host.registry.upload.total_bytes"),
        "expected check_upload diagnostic, got: {text}"
    );
}
