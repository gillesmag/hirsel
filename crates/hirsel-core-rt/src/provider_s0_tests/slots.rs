//! Owned host-file words across slot reuse.
use super::answers::{done0, never, ready};
use super::{Cb, FILE_SITE, READ, Rec, request, run};
use hirsel_rt_host::host_file;
use hirsel_rt_kernel::Context;

/// A word withdrawn while the program still holds it (MEM-24) keeps
/// designating the retired file after a later file reuses its slot. Catches a
/// slot-keyed registry that resolves a stale word to the slot's new file, so
/// the program's operation reaches a resource it never held.
#[test]
fn s0_withdrawn_word_never_reaches_the_file_that_reuses_its_slot() {
    unsafe fn body(context: *mut Context, rec: *mut Rec) {
        unsafe {
            let registry = &(*host_file::files(context)).registry;
            let old = registry.held((*rec).provider(), 5, hirsel_rt_host::provider::CLOSE);
            registry.cell_words(0, old).retire();
            let mut other = Rec::new(ready, done0, never);
            let new = registry.held(other.provider(), 6, hirsel_rt_host::provider::CLOSE);
            assert_ne!(old, new);
            for (word, site) in [(old, FILE_SITE), (new, FILE_SITE + 1)] {
                let mut byte = 0u8;
                let mut op = request(READ, site);
                op.buffer.data = &raw mut byte;
                op.buffer.capacity = 1;
                host_file::hirsel_core_host_file(context, word, &mut op);
            }
            assert_eq!(other.count(FILE_SITE, Cb::Issue), 0);
            assert_eq!(other.count(FILE_SITE + 1, Cb::Issue), 1);
            assert_eq!(registry.resolve(new).1, 6);
            host_file::hirsel_core_hostfile_drop(context, new);
            assert_eq!(other.count(0, Cb::Issue), 1);
        }
    }
    let mut rec = Rec::new(ready, done0, never);
    run(&mut rec, false, body);
    assert_eq!(rec.count(FILE_SITE, Cb::Issue), 0);
}
