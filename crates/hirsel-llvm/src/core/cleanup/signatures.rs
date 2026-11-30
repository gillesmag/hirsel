//! Native entry points for typed drop and resumable cleanup.
use super::*;

/// Ordinary drop is called only by compiled Hirsel code.
pub(in super::super) fn drop_signature() -> FnSig {
    FnSig {
        extension: Extension::Zero,
        ..FnSig::plain(Type::I8, [Type::Ptr, Type::I64])
    }
}

pub(in super::super) fn finalizer_signature() -> FnSig {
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

/// `void core_direct_T(ptr payload, i64 depth, i64 caller_site)`.
pub(super) fn direct_signature() -> FnSig {
    FnSig::plain(Type::Void, [Type::Ptr, Type::I64, Type::I64])
}

/// Boxes this deep below an ordinary release are handed to the drain, which
/// bounds its own native depth: the direct cleanup's stack stays constant.
pub(super) const DIRECT_DEPTH: u64 = 32;

pub(super) const DEPTH: Local = Local::Named("depth");
