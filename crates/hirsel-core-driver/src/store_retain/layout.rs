//! The host-only argument and result plan emitted with the Store retain adapter.

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Layout {
    pub argument_size: u64,
    pub argument_align: u64,
    pub argument_charge: u64,
    pub root_kind: u64,
    pub root_digest: u64,
    pub members: u64,
    pub member_stride: u64,
    pub member_align: u64,
    pub member_logical: u64,
    pub member_native_kind: u64,
    pub member_kind: u64,
    pub member_digest: u64,
    pub member_bytes: u64,
    pub result_size: u64,
    pub result_align: u64,
    pub result_charge: u64,
    pub result_tag: u64,
    pub result_error: u64,
    pub result_hi: u64,
    pub result_lo: u64,
    pub result_version: u64,
}

impl Layout {
    pub(crate) fn words(self) -> [u64; 21] {
        let Self {
            argument_size,
            argument_align,
            argument_charge,
            root_kind,
            root_digest,
            members,
            member_stride,
            member_align,
            member_logical,
            member_native_kind,
            member_kind,
            member_digest,
            member_bytes,
            result_size,
            result_align,
            result_charge,
            result_tag,
            result_error,
            result_hi,
            result_lo,
            result_version,
        } = self;
        [
            argument_size,
            argument_align,
            argument_charge,
            root_kind,
            root_digest,
            members,
            member_stride,
            member_align,
            member_logical,
            member_native_kind,
            member_kind,
            member_digest,
            member_bytes,
            result_size,
            result_align,
            result_charge,
            result_tag,
            result_error,
            result_hi,
            result_lo,
            result_version,
        ]
    }
}
