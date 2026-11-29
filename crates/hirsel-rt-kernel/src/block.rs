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

#[inline(always)]
pub const fn own_prefix(kind: u8) -> usize {
    match kind {
        abi_layout::NATIVE_PLAIN => 0,
        abi_layout::NATIVE_GRAPH => abi_layout::GRAPH_PREFIX_BYTES,
        abi_layout::NATIVE_RESOURCE => abi_layout::RESOURCE_PREFIX_BYTES,
        abi_layout::NATIVE_SPLIT_BYTES => abi_layout::SPLIT_BYTES_PREFIX,
        _ => panic!("native block kind"),
    }
}
