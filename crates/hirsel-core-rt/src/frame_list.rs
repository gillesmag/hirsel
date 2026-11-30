//! Tests of the kernel module of the same name that run against the whole runtime.

use hirsel_rt_kernel::context;

use hirsel_rt_kernel::object_abi;

#[cfg(test)]
#[test]
fn contained_frames_settle_promoted_and_abandoned_charges_after_handover() {
    // SAFETY: both aligned slots have space for the payload and its allocation
    // link. The generation outlives the task, its slots and its execution scope.
    unsafe {
        // A contained worker may end without executing its guest frame drops.
        let execution = hirsel_rt_kernel::run_stop::Execution::contained();
        let _scope = hirsel_rt_kernel::run_stop::ExecutionScope::enter(&execution);
        let mut frames = [[0u64; 8]; 2];
        let mut task = context::new(128);
        let root = task.current.clone();
        task.limit_enter(64).unwrap();
        for frame in &mut frames {
            let slot = std::ptr::NonNull::from(&mut frame[0]).cast();
            assert_eq!(
                object_abi::hirsel_core_admit_lent_frame(&task, slot, 8, 8, false).pointer,
                slot.as_ptr()
            );
        }
        task.limit_exit();
        assert_eq!(root.available(), 112);
        let promoted = hirsel_rt_kernel::frame_list::hirsel_core_promote_frame_list(
            &task,
            frames[0].as_mut_ptr().cast(),
            1,
            1,
            8,
        );
        object_abi::hirsel_core_free_value(&task, std::ptr::NonNull::new(promoted).unwrap(), 8);
        assert_eq!(root.available(), 120);
        drop(task);
        assert_eq!(root.available(), 128);
    }
}
