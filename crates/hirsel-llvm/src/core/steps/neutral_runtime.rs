use super::RtOp;

pub(super) fn neutral_runtime(op: RtOp) -> bool {
    matches!(
        op,
        RtOp::DestId
            | RtOp::CompareBytes
            | RtOp::MapHashBytes
            | RtOp::MapHashWord
            | RtOp::MapHashStart
            | RtOp::MapHashAddWord
            | RtOp::MapHashAddBytes
            | RtOp::MapHashFinish
            | RtOp::MapPlaceWord
            | RtOp::MapPlaceBytes
            | RtOp::MapStrongWord
            | RtOp::MapStrongBytes
            | RtOp::MapStrongStart
            | RtOp::Xxh3Short
            | RtOp::Xxh3Stripes
            | RtOp::Xxh3Blocks
            | RtOp::Sha1Blocks
            | RtOp::Sha1Compress
            | RtOp::ZeroBytes
            | RtOp::Sha256Blocks
            | RtOp::Sha512Blocks
            | RtOp::Crc32
            | RtOp::Crc32c
            | RtOp::Crc64Nvme
            | RtOp::TelemetryEmit
            | RtOp::TelemetryOpen
            | RtOp::TelemetryClose
            | RtOp::TelemetryAdd
            | RtOp::TelemetryDrain
            | RtOp::TelemetryCell
            | RtOp::ProfMark
            | RtOp::ProfLink
            | RtOp::ProfUnitState
            | RtOp::ProfCount
            | RtOp::Mldsa65Verify
            | RtOp::CauseNext
            | RtOp::CauseValue
            | RtOp::ArgsLen
            | RtOp::ArgsGet
    )
}
