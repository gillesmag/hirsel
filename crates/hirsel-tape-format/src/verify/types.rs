use std::fmt;

use super::CausalEdge;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RegisterWitness {
    UnmatchedRead {
        reader_unit: String,
        reader_stream: u32,
        frame: u64,
        home_stream: u32,
        home_reg_ord: u64,
        version: u64,
        digest: Option<[u8; 32]>,
    },
    NonMonotonicRead {
        reader_unit: String,
        reader_stream: u32,
        frame: u64,
        reader_ordinal: u64,
        home_stream: u32,
        home_reg_ord: u64,
        prev_version: u64,
        observed_version: u64,
    },
    InvalidRepeatCount {
        reader_unit: String,
        reader_stream: u32,
        frame: u64,
        repeat_count: u64,
    },
    DuplicatePublishVersion {
        home_stream: u32,
        home_reg_ord: u64,
        version: u64,
        first_unit: String,
        first_frame: u64,
        second_unit: String,
        second_frame: u64,
    },
    StaleReadAfterPublish {
        publish_unit: String,
        publish_frame: u64,
        publish_version: u64,
        reader_unit: String,
        read_frame: u64,
        read_version: u64,
        home_stream: u32,
        home_reg_ord: u64,
    },
}

impl fmt::Display for RegisterWitness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnmatchedRead {
                reader_unit,
                frame,
                home_stream,
                home_reg_ord,
                version,
                ..
            } => write!(
                f,
                "UnmatchedRead in {reader_unit} at frame {frame}: register ({home_stream}, {home_reg_ord}) version {version}"
            ),
            Self::NonMonotonicRead {
                reader_unit,
                frame,
                reader_ordinal,
                home_stream,
                home_reg_ord,
                prev_version,
                observed_version,
                ..
            } => write!(
                f,
                "NonMonotonicRead in {reader_unit} at frame {frame}: reader {reader_ordinal} on register ({home_stream}, {home_reg_ord}) went from v{prev_version} to v{observed_version}"
            ),
            Self::InvalidRepeatCount {
                reader_unit,
                frame,
                repeat_count,
                ..
            } => write!(
                f,
                "InvalidRepeatCount in {reader_unit} at frame {frame}: repeat_count={repeat_count}"
            ),
            Self::DuplicatePublishVersion {
                home_stream,
                home_reg_ord,
                version,
                first_unit,
                first_frame,
                second_unit,
                second_frame,
            } => write!(
                f,
                "DuplicatePublishVersion for register ({home_stream}, {home_reg_ord}) v{version}: {first_unit}@{first_frame} and {second_unit}@{second_frame}"
            ),
            Self::StaleReadAfterPublish {
                publish_unit,
                publish_frame,
                publish_version,
                reader_unit,
                read_frame,
                read_version,
                home_stream,
                home_reg_ord,
            } => write!(
                f,
                "StaleReadAfterPublish for register ({home_stream}, {home_reg_ord}): {publish_unit}@{publish_frame} published v{publish_version} before {reader_unit}@{read_frame} read v{read_version}"
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Violation {
    DamagedBlock {
        block: u64,
    },
    CorruptStream {
        unit: String,
        stream: u32,
        frame: u64,
    },
    TruncatedStream {
        unit: String,
        stream: u32,
        frame: u64,
    },
    MissingBlob {
        unit: String,
        stream: u32,
        frame: u64,
        digest: [u8; 32],
    },
    BlobDigestMismatch {
        digest: [u8; 32],
        actual: [u8; 32],
        block: u64,
    },
    BlobCycle {
        cycle: Vec<[u8; 32]>,
    },
    MissingChildStream {
        parent: String,
        spawn_index: u64,
        child_stream: u32,
        spawn_frame: u64,
    },
    SpawnEntryMismatch {
        parent: String,
        spawn_frame: u64,
        child: String,
        child_stream: u32,
    },
    HelperEndMismatch {
        parent: String,
        take_frame: u64,
        child: String,
        child_end_frame: u64,
        field: &'static str,
    },
    UnmatchedTake {
        receiver: String,
        take_frame: u64,
        conn: u64,
        sender: String,
        send_seq: u64,
    },
    FifoOrderViolation {
        receiver: String,
        take_frame: u64,
        conn: u64,
        sender: String,
        expected_seq: u64,
        observed_seq: u64,
    },
    SendTakePayloadMismatch {
        sender: String,
        send_frame: u64,
        receiver: String,
        take_frame: u64,
        conn: u64,
        send_seq: u64,
    },
    DuplicateRelease {
        kind: &'static str,
        home_stream: u32,
        home_ordinal: u64,
        first_unit: String,
        first_frame: u64,
        second_unit: String,
        second_frame: u64,
    },
    UnadoptedSurvivorRelease {
        kind: &'static str,
        home_stream: u32,
        home_ordinal: u64,
        unit: String,
        frame: u64,
    },
    CausalCycle {
        edges: Vec<CausalEdge>,
    },
    RegisterViolation(RegisterWitness),
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DamagedBlock { block } => write!(f, "DamagedBlock at block {block}"),
            Self::CorruptStream { unit, frame, .. } => {
                write!(f, "CorruptStream in {unit} at frame {frame}")
            }
            Self::TruncatedStream { unit, frame, .. } => {
                write!(f, "TruncatedStream in {unit} at frame {frame}")
            }
            Self::MissingBlob {
                unit,
                frame,
                digest,
                ..
            } => write!(
                f,
                "MissingBlob in {unit} at frame {frame}: sha256:{}",
                hirsel_core_ids::hex::encode(digest)
            ),
            Self::BlobDigestMismatch {
                digest,
                actual,
                block,
            } => write!(
                f,
                "BlobDigestMismatch at block {block}: expected sha256:{}, actual sha256:{}",
                hirsel_core_ids::hex::encode(digest),
                hirsel_core_ids::hex::encode(actual)
            ),
            Self::BlobCycle { cycle } => {
                write!(f, "BlobCycle of length {}", cycle.len())
            }
            Self::MissingChildStream {
                parent,
                spawn_index,
                child_stream,
                spawn_frame,
            } => write!(
                f,
                "MissingChildStream in {parent} at frame {spawn_frame}: spawn {spawn_index} stream {child_stream}"
            ),
            Self::SpawnEntryMismatch {
                parent,
                spawn_frame,
                child,
                ..
            } => write!(
                f,
                "SpawnEntryMismatch between {parent}@{spawn_frame} and {child}"
            ),
            Self::HelperEndMismatch {
                parent,
                take_frame,
                child,
                child_end_frame,
                field,
            } => write!(
                f,
                "HelperEndMismatch between {parent}@{take_frame} and {child}@{child_end_frame}: {field}"
            ),
            Self::UnmatchedTake {
                receiver,
                take_frame,
                conn,
                sender,
                send_seq,
            } => write!(
                f,
                "UnmatchedTake in {receiver} at frame {take_frame}: conn {conn} from {sender} seq {send_seq}"
            ),
            Self::FifoOrderViolation {
                receiver,
                take_frame,
                conn,
                sender,
                expected_seq,
                observed_seq,
            } => write!(
                f,
                "FifoOrderViolation in {receiver} at frame {take_frame}: conn {conn} from {sender} expected seq {expected_seq}, observed seq {observed_seq}"
            ),
            Self::SendTakePayloadMismatch {
                sender,
                send_frame,
                receiver,
                take_frame,
                conn,
                send_seq,
            } => write!(
                f,
                "SendTakePayloadMismatch: {sender}@{send_frame} -> {receiver}@{take_frame} conn {conn} seq {send_seq}"
            ),
            Self::DuplicateRelease {
                kind,
                home_stream,
                home_ordinal,
                first_unit,
                first_frame,
                second_unit,
                second_frame,
            } => write!(
                f,
                "DuplicateRelease ({kind} {home_stream}, {home_ordinal}): {first_unit}@{first_frame} and {second_unit}@{second_frame}"
            ),
            Self::UnadoptedSurvivorRelease {
                kind,
                home_stream,
                home_ordinal,
                unit,
                frame,
            } => write!(
                f,
                "UnadoptedSurvivorRelease ({kind} {home_stream}, {home_ordinal}) in {unit} at frame {frame}"
            ),
            Self::CausalCycle { edges } => {
                write!(f, "CausalCycle ({} edges)", edges.len())?;
                if !edges.is_empty() {
                    write!(f, ": ")?;
                    for (i, e) in edges.iter().enumerate() {
                        if i > 0 {
                            write!(f, ", ")?;
                        }
                        write!(
                            f,
                            "{}@{} --[{}]--> {}@{}",
                            e.from.stream, e.from.frame, e.kind, e.to.stream, e.to.frame
                        )?;
                    }
                }
                Ok(())
            }
            Self::RegisterViolation(w) => write!(f, "RegisterViolation: {w}"),
        }
    }
}
