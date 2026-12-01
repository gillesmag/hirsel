use crate::Context;
use hirsel_data::image::Image;
use std::mem::ManuallyDrop;
/// The decoder installs the reclamation callback before its first allocation.
/// Context teardown can then discard a suspended decode through this journal.
pub struct Pending {
    pub reclaim: fn(Pending, &Context),
    pub scratch: u64,
    pub image: Image,
}

pub fn discard(cx: &mut Context) {
    let Some(pending) = cx.scratch_ref_mut().and_then(|s| s.decode.take()) else {
        return;
    };
    let pending = ManuallyDrop::into_inner(pending);
    (pending.reclaim)(pending, cx);
}
