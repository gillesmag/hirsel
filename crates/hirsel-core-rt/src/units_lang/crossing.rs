//! A `cross` value's descriptor, and the recording a helper carries.
use crate::tasks;
use hirsel_rt_kernel::unit::cross::Cross;

/// A helper's own recording, when its spawner's unit records.
#[cfg(feature = "record")]
pub(super) type TapeHelper = Option<Box<dyn hirsel_rt_kernel::recording::units::Helper>>;
#[cfg(not(feature = "record"))]
pub(super) type TapeHelper = ();

#[cfg(feature = "record")]
pub(super) fn tape_group(tape: &TapeHelper) -> tasks::UnitGroup {
    tape.as_ref().and_then(|h| h.group())
}
#[cfg(not(feature = "record"))]
pub(super) fn tape_group(_: &TapeHelper) -> tasks::UnitGroup {}
