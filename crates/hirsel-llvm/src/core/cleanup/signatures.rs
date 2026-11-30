//! Native entry points for typed drop and resumable cleanup.
use super::*;

/// `zeroext i8 core_drop_N(ptr context, ptr payload, i64 caller_site)`.
pub(in super::super) fn drop_signature() -> FnSig {
    // The status byte is an internal result: zero-extended like every CoreIR
    // status (abi::Return::core), so a finalizer's calls agree with its definition.
    FnSig {
        extension: Extension::Zero,
        ..FnSig::plain(Type::I8, [Type::Ptr, Type::Ptr, Type::I64]).with_task_context()
    }
}
/// `zeroext i1 (ptr context, ptr payload, ptr cursor, ptr worklist)`: true when done.
pub(in super::super) fn step_signature() -> FnSig {
    FnSig {
        extension: Extension::Zero,
        ..FnSig::plain(Type::I1, [Type::Ptr, Type::Ptr, Type::Ptr, Type::Ptr]).with_task_context()
    }
}
pub(in super::super) const STEP_PARAMS: [Local; 4] = [
    Local::CONTEXT,
    Local::PAYLOAD,
    Local::CURSOR,
    Local::WORKLIST,
];
