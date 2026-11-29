use super::*;
use hirsel_rt_kernel::provider::{Buffer, STEP_PENDING};

#[test]
fn compiler_issue_parks_and_abort_releases_the_call() {
    let operations = &hirsel_core_os_compiler_ops;
    let binding = (operations.bind)("/absent-hirsel-worker".into());
    let mut os = crate::os::OsProvider::from_streams(None, None);
    let provider = os.provider_with(None, Some(operations), None);
    let mut call = Call::default();
    let mut row = Request {
        operation: crate::provider::CHECK_LIBRARY,
        mode: 0,
        handle: binding.handle,
        site: 0,
        path: (&raw mut call).cast(),
        path_len: 0,
        buffer: Buffer {
            data: std::ptr::null_mut(),
            len: 0,
            capacity: 0,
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
