use super::*;
use hirsel_rt_host::host_file;
use hirsel_rt_host::port::grant_live;
use hirsel_rt_kernel::context;

#[test]
fn bounded_ports_reuse_twenty_slots_and_retire_their_words() {
    use hirsel_rt_host::entry::{hirsel_core_capability_handle, hirsel_core_capability_provider};

    let mut files = host_file::Files::default();
    let mut context = context::new(16 << 20);
    context.host_files = files.handle().into();
    context.limit_enter(1 << 20).unwrap();
    let registry = &files.registry;
    let mut previous = Vec::new();
    for _ in 0..128 {
        context.limit_enter(65536).unwrap();
        let payer = unsafe { context.current.payer() }.address();
        let mut current = Vec::new();
        for _ in 0..4 {
            // SAFETY: the test owns the context, registry and current limit.
            let ports = unsafe {
                [
                    hirsel_core_provide_stdout(&mut context, 64, 0, 0),
                    hirsel_core_provide_stderr(&mut context, 64, 0, 0),
                    hirsel_core_provide_dir(&mut context, 64, 0),
                    hirsel_core_provide_net(&mut context, 64, 0),
                    hirsel_core_provide_exec(&mut context, 64, 0),
                ]
            };
            for port in ports {
                assert_ne!(port.value, 0);
                // SAFETY: these are the live grants just published in this run.
                let (provider, handle) = unsafe {
                    (
                        *hirsel_core_capability_provider(&context, port.value),
                        hirsel_core_capability_handle(&context, port.value),
                    )
                };
                assert!(grant_live(&provider, handle));
                let (provider, handle) = registry.resolve(port.written);
                current.push((port.value, port.written, provider, handle));
            }
        }
        let cells = Cells::for_run(registry.run_grants());
        assert_eq!(lock(&cells.0).slots.len(), 20);
        for (word, served, provider, generation) in previous.drain(..) {
            // SAFETY: a retired grant word resolves to the withdrawn provider.
            assert!(retired(unsafe {
                &*hirsel_core_capability_provider(&context, word)
            }));
            assert!(retired(&registry.resolve(served).0));
            assert!(!grant_live(&provider, generation));
            let mut next = empty_request(PORT_NEXT, generation, 0);
            // SAFETY: the run pins the reused slot. This is the previous
            // generation's resolved request, as a parked server would hold.
            assert_eq!(
                unsafe { (provider.resume)(provider.state, &mut next, 1) }
                    .outcome
                    .error,
                WITHDRAWN.error
            );
        }
        context.limit_exit();
        let table = lock(&cells.0);
        assert!(table.charged.is_empty() && table.words.is_empty());
        assert!(!lock(&BY_LIMIT).contains_key(&payer));
        previous = current;
    }
    context.limit_exit();
}

#[test]
fn a_run_freed_before_its_limit_ends_leaves_no_entry_to_withdraw() {
    let mut files = host_file::Files::default();
    let mut context = context::new(16 << 20);
    context.host_files = files.handle().into();
    context.limit_enter(1 << 20).unwrap();
    context.limit_enter(65536).unwrap();
    let payer = unsafe { context.current.payer() }.address();
    // SAFETY: the test owns the context, registry and current limit.
    let port = unsafe { hirsel_core_provide_stdout(&mut context, 64, 0, 0) };
    assert_ne!(port.value, 0);
    let own = std::ptr::from_ref(Cells::for_run(files.registry.run_grants())) as usize;
    assert!(lock(&BY_LIMIT)[&payer].iter().any(|&(_, t)| t == own));
    drop(files);
    assert!(
        lock(&BY_LIMIT)
            .values()
            .all(|entries| entries.iter().all(|&(_, t)| t != own))
    );
    context.host_files = std::ptr::null_mut::<hirsel_rt_reactor::Sockets>().into();
    context.limit_exit();
    context.limit_exit();
}
