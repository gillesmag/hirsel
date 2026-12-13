use crate::{Callee, Module, RtOp};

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
                    let name = crate::text::rt(op);
                    let name = name.split(['[', ' ', '(']).next().unwrap_or_default();
                    return Some(format!("the engine operation {name}"));
                }
            }
        }
    }
    None
}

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
