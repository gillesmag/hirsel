use hirsel_core_layout::abi_layout;

/// Where a suspended fixed block keeps its frame, payload-relative.
#[repr(C)]
pub struct Point {
    /// Distance back to the descriptor.
    pub back: u64,
    pub cursor: u64,
    pub a: u64,
    pub b: u64,
    pub index: u64,
}

const _: () = assert!(size_of::<Point>() == abi_layout::FIXED_POINT_BYTES);
const _: () = assert!(std::mem::offset_of!(Point, a) == abi_layout::FIXED_POINT_A);
const _: () = assert!(std::mem::offset_of!(Point, index) == abi_layout::FIXED_POINT_INDEX);
