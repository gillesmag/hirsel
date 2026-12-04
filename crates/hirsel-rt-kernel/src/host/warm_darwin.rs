//! Darwin does not implement the warm coverage worker's process counters.

pub const SUPPORTED: bool = false;

#[inline]
pub fn counters() -> [u64; 6] {
    [0; 6]
}
