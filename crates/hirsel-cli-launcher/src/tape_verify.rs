use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::FileExt;
use std::path::Path;

use hirsel_core_ids::hex;
use hirsel_tape_format as format;
use serde_json::{Value, json};

#[derive(Debug)]
pub enum VerifyCliError {
    Io(io::Error),
    UnsupportedFormat(u16),
}

impl std::fmt::Display for VerifyCliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::UnsupportedFormat(v) => {
                write!(
                    f,
                    "unsupported tape format {v} (expected {})",
                    format::FORMAT
                )
            }
        }
    }
}

pub fn verify_file(path: &Path) -> Result<format::verify::VerifyReport, VerifyCliError> {
    let mut magic = [0u8; 8];
    let is_sealed = {
        let mut f = File::open(path).map_err(VerifyCliError::Io)?;
        f.read_exact(&mut magic).is_ok() && &magic == b"HTSEAL1\0"
    };
    let _scratch;
    let plain_path = if is_sealed {
        let dir = tempfile::tempdir().map_err(VerifyCliError::Io)?;
        let (opened, _) = super::portable::open(path, dir.path()).map_err(VerifyCliError::Io)?;
        _scratch = Some(dir);
        opened
    } else {
        _scratch = None;
        path.to_path_buf()
    };
    let file = File::open(&plain_path).map_err(VerifyCliError::Io)?;
    let read_at = |offset, buf: &mut [u8]| loop {
        match file.read_at(buf, offset) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            result => break result,
        }
    };
    format::verify::verify(read_at).map_err(|err| match err {
        format::verify::VerifyError::Source(e) => VerifyCliError::Io(e),
        format::verify::VerifyError::UnsupportedFormat(v) => VerifyCliError::UnsupportedFormat(v),
    })
}

pub fn violation_json(v: &format::verify::Violation) -> Value {
    use format::verify::{RegisterWitness, Violation};
    let message = v.to_string();
    match v {
        Violation::DamagedBlock { block } => json!({
            "kind": "DamagedBlock",
            "message": message,
            "block": block,
        }),
        Violation::CorruptStream {
            unit,
            stream,
            frame,
        } => json!({
            "kind": "CorruptStream",
            "message": message,
            "unit": unit,
            "stream": stream,
            "frame": frame,
        }),
        Violation::TruncatedStream {
            unit,
            stream,
            frame,
        } => json!({
            "kind": "TruncatedStream",
            "message": message,
            "unit": unit,
            "stream": stream,
            "frame": frame,
        }),
        Violation::MissingBlob {
            unit,
            stream,
            frame,
            digest,
        } => json!({
            "kind": "MissingBlob",
            "message": message,
            "unit": unit,
            "stream": stream,
            "frame": frame,
            "digest": format!("sha256:{}", hex::encode(digest)),
        }),
        Violation::BlobDigestMismatch {
            digest,
            actual,
            block,
        } => json!({
            "kind": "BlobDigestMismatch",
            "message": message,
            "block": block,
            "digest": format!("sha256:{}", hex::encode(digest)),
            "actual": format!("sha256:{}", hex::encode(actual)),
        }),
        Violation::BlobCycle { cycle } => json!({
            "kind": "BlobCycle",
            "message": message,
            "cycle": cycle.iter().map(|d| format!("sha256:{}", hex::encode(d))).collect::<Vec<_>>(),
        }),
        Violation::MissingChildStream {
            parent,
            spawn_index,
            child_stream,
            spawn_frame,
        } => json!({
            "kind": "MissingChildStream",
            "message": message,
            "parent": parent,
            "spawn_index": spawn_index,
            "child_stream": child_stream,
            "spawn_frame": spawn_frame,
        }),
        Violation::SpawnEntryMismatch {
            parent,
            spawn_frame,
            child,
            child_stream,
        } => json!({
            "kind": "SpawnEntryMismatch",
            "message": message,
            "parent": parent,
            "spawn_frame": spawn_frame,
            "child": child,
            "child_stream": child_stream,
        }),
        Violation::HelperEndMismatch {
            parent,
            take_frame,
            child,
            child_end_frame,
            field,
        } => json!({
            "kind": "HelperEndMismatch",
            "message": message,
            "parent": parent,
            "take_frame": take_frame,
            "child": child,
            "child_end_frame": child_end_frame,
            "field": field,
        }),
        Violation::UnmatchedTake {
            receiver,
            take_frame,
            conn,
            sender,
            send_seq,
        } => json!({
            "kind": "UnmatchedTake",
            "message": message,
            "receiver": receiver,
            "take_frame": take_frame,
            "conn": conn,
            "sender": sender,
            "send_seq": send_seq,
        }),
        Violation::FifoOrderViolation {
            receiver,
            take_frame,
            conn,
            sender,
            expected_seq,
            observed_seq,
        } => json!({
            "kind": "FifoOrderViolation",
            "message": message,
            "receiver": receiver,
            "take_frame": take_frame,
            "conn": conn,
            "sender": sender,
            "expected_seq": expected_seq,
            "observed_seq": observed_seq,
        }),
        Violation::SendTakePayloadMismatch {
            sender,
            send_frame,
            receiver,
            take_frame,
            conn,
            send_seq,
        } => json!({
            "kind": "SendTakePayloadMismatch",
            "message": message,
            "sender": sender,
            "send_frame": send_frame,
            "receiver": receiver,
            "take_frame": take_frame,
            "conn": conn,
            "send_seq": send_seq,
        }),
        Violation::DuplicateRelease {
            kind,
            home_stream,
            home_ordinal,
            first_unit,
            first_frame,
            second_unit,
            second_frame,
        } => json!({
            "kind": "DuplicateRelease",
            "message": message,
            "resource_kind": kind,
            "home_stream": home_stream,
            "home_ordinal": home_ordinal,
            "first_unit": first_unit,
            "first_frame": first_frame,
            "second_unit": second_unit,
            "second_frame": second_frame,
        }),
        Violation::UnadoptedSurvivorRelease {
            kind,
            home_stream,
            home_ordinal,
            unit,
            frame,
        } => json!({
            "kind": "UnadoptedSurvivorRelease",
            "message": message,
            "resource_kind": kind,
            "home_stream": home_stream,
            "home_ordinal": home_ordinal,
            "unit": unit,
            "frame": frame,
        }),
        Violation::CausalCycle { edges } => json!({
            "kind": "CausalCycle",
            "message": message,
            "edges": edges.iter().map(|e| json!({
                "from": {"stream": e.from.stream, "frame": e.from.frame},
                "to": {"stream": e.to.stream, "frame": e.to.frame},
                "kind": e.kind,
            })).collect::<Vec<_>>(),
        }),
        Violation::RegisterViolation(w) => {
            let detail = match w {
                RegisterWitness::UnmatchedRead {
                    reader_unit,
                    reader_stream,
                    frame,
                    home_stream,
                    home_reg_ord,
                    version,
                    digest,
                } => json!({
                    "register_kind": "UnmatchedRead",
                    "reader_unit": reader_unit,
                    "reader_stream": reader_stream,
                    "frame": frame,
                    "home_stream": home_stream,
                    "home_reg_ord": home_reg_ord,
                    "version": version,
                    "digest": digest.map(|d| format!("sha256:{}", hex::encode(&d))),
                }),
                RegisterWitness::NonMonotonicRead {
                    reader_unit,
                    reader_stream,
                    frame,
                    reader_ordinal,
                    home_stream,
                    home_reg_ord,
                    prev_version,
                    observed_version,
                } => json!({
                    "register_kind": "NonMonotonicRead",
                    "reader_unit": reader_unit,
                    "reader_stream": reader_stream,
                    "frame": frame,
                    "reader_ordinal": reader_ordinal,
                    "home_stream": home_stream,
                    "home_reg_ord": home_reg_ord,
                    "prev_version": prev_version,
                    "observed_version": observed_version,
                }),
                RegisterWitness::InvalidRepeatCount {
                    reader_unit,
                    reader_stream,
                    frame,
                    repeat_count,
                } => json!({
                    "register_kind": "InvalidRepeatCount",
                    "reader_unit": reader_unit,
                    "reader_stream": reader_stream,
                    "frame": frame,
                    "repeat_count": repeat_count,
                }),
                RegisterWitness::DuplicatePublishVersion {
                    home_stream,
                    home_reg_ord,
                    version,
                    first_unit,
                    first_frame,
                    second_unit,
                    second_frame,
                } => json!({
                    "register_kind": "DuplicatePublishVersion",
                    "home_stream": home_stream,
                    "home_reg_ord": home_reg_ord,
                    "version": version,
                    "first_unit": first_unit,
                    "first_frame": first_frame,
                    "second_unit": second_unit,
                    "second_frame": second_frame,
                }),
                RegisterWitness::StaleReadAfterPublish {
                    publish_unit,
                    publish_frame,
                    publish_version,
                    reader_unit,
                    read_frame,
                    read_version,
                    home_stream,
                    home_reg_ord,
                } => json!({
                    "register_kind": "StaleReadAfterPublish",
                    "publish_unit": publish_unit,
                    "publish_frame": publish_frame,
                    "publish_version": publish_version,
                    "reader_unit": reader_unit,
                    "read_frame": read_frame,
                    "read_version": read_version,
                    "home_stream": home_stream,
                    "home_reg_ord": home_reg_ord,
                }),
            };
            json!({
                "kind": "RegisterViolation",
                "message": message,
                "witness": detail,
            })
        }
    }
}

#[cfg(feature = "host-test-fixtures")]
pub fn minimal_valid_tape_for_test() -> Vec<u8> {
    let tape_id = [0x12u8; 16];
    let revision = [0x34u8; 32];
    let header = format::Header {
        kind: format::TapeKind::Call,
        tape_id,
        identity: b"app@1/main/entry".to_vec(),
        revision,
        charge_policy: 1,
        limit: 4096,
        bound: 1024,
        chooser: format::Chooser::Fifo,
        arg: Vec::new(),
    };
    let mut bytes = format::block(&tape_id, 0, 0, &header.encode(revision).unwrap());
    let mut enc = format::Encoder::default();
    let (frame, _) = enc
        .frame(&format::Frame::End {
            gap: 0,
            ending: format::Ending::returned(&[]),
        })
        .unwrap();
    bytes.extend(format::block(&tape_id, format::END, 1, &frame));
    bytes
}
