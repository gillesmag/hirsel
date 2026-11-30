//! A `cross` value's descriptor, and the recording a helper carries.
use crate::tasks;

/// A helper's own recording, when its spawner's unit records.
#[cfg(feature = "record")]
pub type TapeHelper = Option<Box<dyn crate::recording::units::Helper>>;
#[cfg(not(feature = "record"))]
pub(super) type TapeHelper = ();

#[cfg(feature = "record")]
pub fn tape_group(tape: &TapeHelper) -> tasks::UnitGroup {
    tape.as_ref().and_then(|h| h.group())
}
#[cfg(not(feature = "record"))]
pub(super) fn tape_group(_: &TapeHelper) -> tasks::UnitGroup {}
