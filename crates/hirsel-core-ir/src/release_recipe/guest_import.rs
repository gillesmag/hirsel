//! FFI-12 Checked bodies: what a function bound to a contained module's
//! import may run. The rule is default-deny: an engine operation runs under a
//! guest import only when it is listed here as a deterministic value
//! operation. Waits, providers, clocks, randomness, I/O, tasks,
//! synchronization, cancellation, budget inspection, local failure
//! interception and code calls through a pointer are refused.
use crate::{Callee, Module, RtOp};

/// The first call site, in function and call order, that a function bound to
/// a guest import may not reach, among every body of `module`, dormant ones
/// included. The module's signature-only rows are edges its caller follows
/// through its own bindings.
pub fn forbidden_call(module: &Module) -> Option<String> {
    for function in &module.functions {
        let Some(body) = &function.body else {
            continue;
        };
        for call in &body.calls {
            match call.callee {
                Callee::Direct(_) | Callee::Closure(_) => {}
                Callee::Indirect(_) | Callee::PackExport(_) => {
                    return Some("a call through a code pointer".into());
                }
                Callee::Runtime(op) if admitted(op) => {}
                Callee::Runtime(RtOp::Closed(index)) => {
                    let name = crate::CLOSED.get(usize::from(index)).copied();
                    return Some(format!("the core function {}", name.unwrap_or("?")));
                }
                Callee::Runtime(op) => {
                    // The operation's name without its module-local type ids.
                    let name = crate::text::rt(op);
                    let name = name.split(['[', ' ', '(']).next().unwrap_or_default();
                    return Some(format!("the engine operation {name}"));
                }
            }
        }
    }
    None
}

/// Whether `op` is a deterministic value operation that a guest import's
/// reach may run.
pub fn admitted(op: RtOp) -> bool {
    use RtOp::*;
    matches!(
        op,
        GuestExit
            | GuestTrap
            | CompareBytes
            | MapHashBytes
            | MapHashWord
            | MapHashStart
            | MapHashAddWord
            | MapHashAddBytes
            | MapHashFinish
            | MapPlaceWord
            | MapPlaceBytes
            | MapStrongWord
            | MapStrongBytes
            | MapStrongStart
            | Sha1Blocks
            | Sha1Compress
            | Sha256Blocks
            | Sha512Blocks
            | Xxh3Short
            | Xxh3Stripes
            | Xxh3Blocks
            | Crc32
            | Crc32c
            | Crc64Nvme
            | CtBarrier
            | TryAesRound
            | TryClmul
            | ZeroBytes
            | WorkSteps
            | StepRoom
            | StepPaid
            | ByteGrant { .. }
            | ByteCapacity { .. }
            | StaticString
            | StaticFrozen
            | ShareStaticFrozen
            | DropStaticStrings
            | ReleaseStaticBytes
            | GlueMark
            | GluePush { .. }
            | GluePop { .. }
            | GlueCut
            | DataDecode { .. }
            | DestId
            | WriterLast { .. }
            | WriterCompleted { .. }
            | WriterPush { .. }
            | WriterPlain { .. }
            | WriterScalar
            | WriterCloseText
            | WriterEmitLeaf(..)
            | WriterAppend { .. }
            | WriterCloseSequence { .. }
            | WriterEmitPlain { .. }
            | WriterCase { .. }
            | WriterField { .. }
            | WriterFieldScalar { .. }
            | WriterFieldValue { .. }
            | WriterFinishRecord { .. }
            | BuildStream { .. }
            | FinishBuilder { .. }
            | LocatorElement { .. }
            | LocatorField { .. }
            | LocatorStep { .. }
            | SequenceOffsets { .. }
            | CloneLocator { .. }
            | TextCopyIn { .. }
            | SealBuilder { .. }
            | FreezeSpan { .. }
            | SeqIndexElement { .. }
    )
}
