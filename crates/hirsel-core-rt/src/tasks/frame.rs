//! Tests of the kernel module of the same name that run against the whole runtime.
use hirsel_rt_kernel::tasks::frame::FrameRecord;

use hirsel_rt_kernel::tasks::frame::*;

use hirsel_rt_kernel::Context;

#[test]
fn represented_homes_keep_their_address_and_only_live_operations_hold_storage() {
    unsafe extern "C" fn root(context: *mut Context, out: *mut u8, _: *mut u8) -> u8 {
        // SAFETY: this represented root owns its pinned area for the whole test.
        unsafe {
            let area = hirsel_core_frame_record(context, 104);
            area.cast::<u64>().write(42);
            let frame = (*hirsel_rt_kernel::tasks::current_task())
                .frame
                .as_ref()
                .unwrap();
            assert_eq!(
                area,
                frame.homes.block.base.as_ptr(),
                "idle frame has only its represented homes"
            );
            let net = held_network(&*context, true);
            assert_eq!(held_network(&*context, false), net);
            assert_ne!(net.cast::<u8>(), area);
            finish_wait();
            assert!((*FrameRecord::current()).wait.is_none());
            assert_eq!(hirsel_core_frame_record(context, 104), area);
            out.cast::<u64>().write(area.cast::<u64>().read());
        }
        0
    }
    assert_eq!(crate::tasks_tests::run(root, ()).0, 42);
}
