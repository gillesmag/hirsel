//! Tests of the kernel module of the same name that run against the whole runtime.
use hirsel_rt_kernel::peak::Figures;
use hirsel_rt_kernel::peak::LAST;
use hirsel_rt_kernel::peak::LAST_REPORT;
use hirsel_rt_kernel::peak::checkpoint;
use hirsel_rt_kernel::peak::sample;
use hirsel_rt_kernel::peak::with_active;

use hirsel_rt_kernel::peak::*;

use hirsel_rt_kernel::context;

use hirsel_core_layout::abi_layout;

use hirsel_rt_kernel::{Context, object_abi, region};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn peak_counts_reservations_and_keeps_survivor_root_after_rank_merge() {
        let mut context = context::new(1000);
        let run = Run::start(&context);
        context.limit_enter(600).unwrap();
        context.current.admit(Some(40)).unwrap();
        let survivor = unsafe { context.current.payer() };
        context.limit_enter(100).unwrap();
        context.current.admit(Some(10)).unwrap();
        let nested = unsafe { context.current.payer() };
        context.limit_exit();
        context.limit_exit();
        assert_eq!(context.available(), 950);
        nested.refund(10);
        survivor.refund(40);
        context.current.admit(Some(80)).unwrap();
        context.current.refund(80);
        assert_eq!(context.available(), 1000);
        drop(run);
        assert_eq!(LAST.get(), 600);
    }
    #[test]
    fn refusal_does_not_raise_peak_and_consecutive_runs_reset_it() {
        for (bound, expected) in [(1024, 0), (200, 200), (0, 0)] {
            let mut context = context::new(1000);
            let run = Run::start(&context);
            if context.limit_enter(bound).is_ok() {
                context.limit_exit();
            }
            drop(run);
            assert_eq!(LAST.get(), expected);
        }
    }
    #[test]
    fn inline_sample_and_nested_host_run_preserve_outer_peak() {
        let mut outer = context::new(1000);
        let outer_run = Run::start(&outer);
        // SAFETY: models the emitter's task-exclusive frozen-prefix stores.
        unsafe {
            (*outer.limit_record()).available -= 80;
            (*outer.limit_record()).outstanding += 80;
        }
        sample();
        {
            let inner = context::new(200);
            let inner_run = Run::start(&inner);
            inner.current.admit(Some(100)).unwrap();
            inner.current.refund(100);
            drop(inner_run);
            assert_eq!(LAST.get(), 100);
        }
        outer.current.refund(80);
        outer.limit_enter(50).unwrap();
        outer.limit_exit();
        drop(outer_run);
        assert_eq!(LAST.get(), 80);
    }
    fn figures() -> Figures {
        with_active(|active| {
            let mut active = active.borrow_mut();
            let o = active.last_mut().unwrap();
            o.refresh_regions(None);
            o.sample();
            o.current
        })
    }
    #[test]
    fn shared_path_release_keeps_exact_peak_retained_and_child_refund_order() {
        use crate::counted_tests::{Fixed, LEAF, at};
        use hirsel_rt_kernel::block;
        use hirsel_rt_kernel::counted;
        use std::ptr::NonNull;
        unsafe extern "C" fn path(
            context: *mut Context,
            payload: *mut u8,
            cursor: *mut u64,
            work: *mut hirsel_rt_kernel::counted::Worklist,
        ) -> bool {
            // SAFETY: four initialized Arc holders occupy the parent's payload.
            // Shared children continue locally; the unique child finishes before
            // the parent's next field, exactly as generated mechanical glue does.
            unsafe {
                while *cursor < 4 {
                    if *cursor == 2 {
                        assert_eq!((*context).available(), 72);
                    }
                    let child = NonNull::new_unchecked(
                        payload.cast::<*mut u8>().add(*cursor as usize).read(),
                    );
                    *cursor += 1;
                    if counted::decrement(child, true) {
                        (*work).stage_fixed(child, LEAF.as_ptr(), *cursor);
                        return false;
                    }
                }
                true
            }
        }
        // Each yield vacates its slot; the first needs one spare word.
        static PARENT: Fixed<4> = Fixed {
            descriptor: block::Descriptor {
                recipe: path,
                charge: 40,
                payload_offset: abi_layout::NODE_PAYLOAD as u64,
            },
            points: [
                at(1, 1, 0, 32),
                at(2, 2, 0, 8),
                at(3, 3, 0, 8),
                at(4, 4, 0, 8),
            ],
        };
        let mut context = context::new(128);
        let run = Run::start(&context);
        let shared = block::allocate(
            &context,
            unsafe { context.current.payer() },
            Some(16),
            16,
            8,
            block::PLAIN,
        )
        .unwrap();
        let unique = block::allocate(
            &context,
            unsafe { context.current.payer() },
            Some(16),
            16,
            8,
            block::PLAIN,
        )
        .unwrap();
        let parent = block::allocate(
            &context,
            unsafe { context.current.payer() },
            Some(40),
            48,
            8,
            block::PLAIN,
        )
        .unwrap();
        // SAFETY: initialize fresh counted storage and transfer three shared
        // holders and the only unique holder into the four-field parent.
        unsafe {
            counted::initialize(shared, true);
            counted::initialize(unique, true);
            counted::initialize(parent, false);
            for _ in 0..3 {
                counted::share(shared, true);
            }
            let fields = parent.as_ptr().add(8).cast::<*mut u8>();
            for (i, child) in [shared, unique, shared, shared].into_iter().enumerate() {
                fields.add(i).write(child.as_ptr());
            }
        }
        // The 16-byte leaves use 24-byte slots. The 48-byte parent uses a
        // 56-byte slot, which includes its payer tag and the spare payload word.
        assert_eq!(
            figures(),
            Figures {
                charged: 72,
                retained: 24 + 24 + 56,
                slack: 0
            }
        );
        // SAFETY: the root's last holder transfers its exact descriptor.
        unsafe {
            assert!(counted::decrement(parent, false));
            object_abi::hirsel_core_release(&mut context, parent, PARENT.as_ptr(), 0);
        }
        assert_eq!(context.available(), 112);
        assert_eq!(
            figures(),
            Figures {
                charged: 16,
                retained: 24,
                slack: 0
            }
        );
        // SAFETY: the external shared holder is now the only one left.
        unsafe {
            assert!(counted::decrement(shared, true));
            object_abi::hirsel_core_release(&mut context, shared, LEAF.as_ptr(), 0);
        }
        assert_eq!(context.available(), 128);
        assert_eq!(figures(), Figures::default());
        drop(run);
        assert_eq!(LAST.get(), 72);
    }
    #[test]
    fn charged_is_root_reservation_and_retained_is_live_native_requests() {
        let mut context = context::new(1000);
        let run = Run::start(&context);
        let plain = hirsel_rt_kernel::block::Block::new(&context, Some(24), 17, 8).unwrap();
        let graph = hirsel_rt_kernel::block::Block::graph(&context, Some(24), 17, 8).unwrap();
        assert_eq!(
            figures(),
            Figures {
                charged: 48,
                retained: 32 + 80,
                slack: 0
            }
        );
        context.limit_enter(200).unwrap();
        let survivor = hirsel_rt_kernel::block::Block::new(&context, Some(24), 17, 8).unwrap();
        assert_eq!(figures().charged, 248);
        assert_eq!(figures().retained, 32 + 80 + 32);
        context.limit_exit();
        assert_eq!(figures().charged, 72);
        drop((plain, graph, survivor));
        assert_eq!(figures(), Figures::default());
        drop(run);
        assert_eq!(LAST.get(), 248);
    }
    #[test]
    fn region_slack_is_chunk_tails_and_only_live_backing_is_reported() {
        let context = context::new(1000);
        let run = Run::start(&context);
        // SAFETY: this context remains live and task-local through open.
        let region = unsafe { hirsel_rt_kernel::abi::hirsel_core_region_open(&context) };
        let metadata = size_of::<region::Region>() as u64;
        let granule = region::GRANULE as u64;
        // SAFETY: the opaque pinned ABI region is live until close. All queried
        // checkpoints occur after its exclusive allocation call has returned.
        unsafe {
            assert!(
                !object_abi::hirsel_core_region_alloc(&context, region, 8, 8, 8, false)
                    .pointer
                    .is_null()
            );
            assert_eq!(
                figures(),
                Figures {
                    charged: 8,
                    retained: metadata + granule,
                    slack: granule - 8
                }
            );
            let entry = (*region).entry();
            object_abi::hirsel_core_region_lower_charge(region, entry, 8, 0);
            assert_eq!(
                figures(),
                Figures {
                    charged: 0,
                    retained: metadata + granule,
                    slack: granule - 8
                }
            );
            assert!(
                !object_abi::hirsel_core_region_alloc(&context, region, 24, 8, 24, false)
                    .pointer
                    .is_null()
            );
            assert_eq!(figures().slack, granule - 8);
            assert!(
                !object_abi::hirsel_core_region_alloc(&context, region, 200, 8, 200, false)
                    .pointer
                    .is_null()
            );
            assert_eq!(
                figures(),
                Figures {
                    charged: 224,
                    retained: metadata + granule + 24 + 200,
                    slack: granule - 8
                }
            );
            hirsel_rt_kernel::abi::hirsel_core_region_close(region);
        }
        assert_eq!(figures(), Figures::default());
        drop(run);
    }
    #[test]
    fn consuming_growth_observes_full_new_charge_and_only_live_backing() {
        #[repr(C)]
        struct Carrier {
            data: *mut u8,
            len: u64,
            cap: u64,
        }
        for kind in [
            hirsel_rt_kernel::block::PLAIN,
            hirsel_rt_kernel::block::GRAPH,
        ] {
            let context = context::new(4096);
            let run = Run::start(&context);
            let old = hirsel_rt_kernel::block::allocate(
                &context,
                unsafe { context.current.payer() },
                Some(1024),
                1024,
                8,
                kind,
            )
            .unwrap();
            let mut carrier = Carrier {
                data: old.as_ptr(),
                len: 1,
                cap: 1024,
            };
            // SAFETY: exclusive live sequence backing and carrier, exact charges
            // and initialized prefix; the byte to transfer is initialized here.
            let replacement = unsafe {
                old.as_ptr().write(42);
                hirsel_rt_kernel::growth::replace(
                    &context,
                    (&raw mut carrier).cast(),
                    2048,
                    8,
                    2048,
                    2048,
                    1,
                    1024,
                    false,
                    kind,
                    true,
                )
                .unwrap()
            };
            assert_eq!(
                (carrier.data, carrier.len, carrier.cap),
                (replacement.as_ptr(), 1, 2048)
            );
            // In both layouts the 1 KiB payload and its prefix and payer word
            // share the 1088-byte kilobyte slot; 2 KiB plus its payer word
            // crosses into the 2560-byte class.
            let (old_slot, new_slot) = (1088, 2560);
            assert_eq!(
                figures(),
                Figures {
                    charged: 2048,
                    retained: new_slot,
                    slack: 0
                }
            );
            // SAFETY: the consuming row moved the one initialized byte and
            // released the old storage; only the replacement remains live.
            unsafe {
                assert_eq!(replacement.as_ptr().read(), 42);
                hirsel_rt_kernel::block::free(replacement, 2048);
            }
            assert_eq!(figures(), Figures::default());
            drop(run);
            assert_eq!(LAST.get(), 3072);
            LAST_REPORT.with(|json| {
                let json = json.borrow();
                let expected = format!("\"peak_retained_bytes\":{}", old_slot + new_slot);
                assert!(json.contains(&expected), "{json}");
            });
        }
    }
    #[test]
    fn phase_peaks_reset_and_report_keeps_exact_labels_and_end_figures() {
        let context = context::new(1000);
        let run = Run::start(&context);
        let block = hirsel_rt_kernel::block::Block::new(&context, Some(80), 80, 8).unwrap();
        // A label byte that is not UTF-8 is written `\xNN`, and a backslash doubles.
        checkpoint(b"build\n\"\xce\xbb\"\xff");
        drop(block);
        checkpoint(b"released");
        // The four text bytes `\xff` stay distinct from the byte 0xff.
        checkpoint(b"\\xff");
        assert_eq!(figures(), Figures::default());
        drop(run);
        LAST_REPORT.with(|json| {
            let json = json.borrow();
            assert!(json.contains("\"peak_root_reserved_bytes\":80"));
            assert!(json.contains("\"name\":\"build\\n\\\"λ\\\"\\\\xff\""));
            assert!(json.contains("\"name\":\"\\\\\\\\xff\""));
            assert!(json.contains("\"name\":\"run_end\",\"charged_bytes\":0,\"retained_bytes\":0,\"slack_bytes\":0,\"peak_charged_bytes\":0,\"peak_retained_bytes\":0,\"peak_slack_bytes\":0"));
        });
        let next = Run::start(&context);
        drop(next);
        assert_eq!(LAST.get(), 0);
    }
    #[test]
    fn prepaid_cells_resource_state_and_task_storage_are_retained_backing() {
        let context = context::new(1000);
        let run = Run::start(&context);
        context.current.admit(Some(40)).unwrap();
        let storage = hirsel_rt_kernel::tasks::Storage::new(33, 8);
        assert_eq!(
            figures(),
            Figures {
                charged: 40,
                retained: 33,
                slack: 0
            }
        );
        drop(storage);
        context.current.refund(40);
        // SAFETY: wholly destructure the fresh resource; no finalizer or fields
        // have been installed, and its complete grant/cell are unused.
        unsafe {
            let resource = hirsel_rt_kernel::causes::resource_new(&context, 16, 64, 16, 8).unwrap();
            assert_eq!(figures().charged, 16 + 32 + 64);
            assert_eq!(
                figures().retained,
                32 + size_of::<hirsel_rt_kernel::causes::Cell>() as u64
                    + hirsel_core_layout::show::DETAIL_BYTES as u64
                    + size_of::<hirsel_rt_kernel::causes::Resource>() as u64
            );
            hirsel_rt_kernel::causes::resource_free(resource, 16);
        }
        assert_eq!(figures(), Figures::default());
        drop(run);
    }
    #[test]
    fn nested_run_refunds_backing_to_its_original_observation() {
        let outer = context::new(1000);
        let outer_run = Run::start(&outer);
        let block = hirsel_rt_kernel::block::Block::new(&outer, Some(40), 40, 8).unwrap();
        assert_eq!(figures().retained, 48);
        let inner = context::new(200);
        let inner_run = Run::start(&inner);
        drop(block);
        assert_eq!(figures(), Figures::default());
        drop(inner_run);
        assert_eq!(figures(), Figures::default());
        drop(outer_run);
        assert_eq!(LAST.get(), 40);
    }
    #[test]
    fn nested_checkpoint_can_close_a_preexisting_pinned_region() {
        let context = context::new(1000);
        let outer = Run::start(&context);
        // SAFETY: this context remains live and task-local through open.
        let region = unsafe { hirsel_rt_kernel::abi::hirsel_core_region_open(&context) };
        // SAFETY: this native handle remains pinned through its unique close.
        unsafe {
            object_abi::hirsel_core_region_alloc(&context, region, 8, 8, 8, false);
        }
        let inner = Run::start(&context);
        assert_eq!(figures().charged, 8);
        // SAFETY: no region mutation is in progress; the same task still owns it.
        unsafe {
            hirsel_rt_kernel::abi::hirsel_core_region_close(region);
        }
        drop(inner);
        assert_eq!(figures(), Figures::default());
        drop(outer);
    }
}
