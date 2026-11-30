use super::*;
use crate::{context, host_file};

#[test]
fn bounded_ports_reuse_twenty_slots_and_retire_their_words() {
    use crate::entry::{hirsel_core_capability_handle, hirsel_core_capability_provider};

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
                current.push((
                    port.value,
                    port.written,
                    registry.file_provider(port.written),
                    registry.file_handle(port.written),
                ));
            }
        }
        let cells = Cells::for_run(registry.run_grants());
        assert_eq!(lock(&cells.0).slots.len(), 20);
        for (word, served, provider, generation) in previous.drain(..) {
            // SAFETY: a retired grant word resolves to the withdrawn provider.
            assert!(retired(unsafe {
                &*hirsel_core_capability_provider(&context, word)
            }));
            assert!(retired(&registry.file_provider(served)));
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
