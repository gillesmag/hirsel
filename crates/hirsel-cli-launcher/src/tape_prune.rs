use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;

use hirsel_tape_format as format;
pub use hirsel_tape_format::prune::PruneOptions;

#[derive(Debug)]
pub enum PruneCliError {
    Io(io::Error),
    Prune(format::prune::PruneError<io::Error, io::Error>),
}

impl std::fmt::Display for PruneCliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Prune(e) => write!(f, "{e}"),
        }
    }
}

pub fn prune_file(
    source: &Path,
    destination: &Path,
    options: &format::prune::PruneOptions,
) -> Result<format::prune::PruneReport, PruneCliError> {
    let mut magic = [0u8; 8];
    let is_sealed = {
        let mut f = File::open(source).map_err(PruneCliError::Io)?;
        f.read_exact(&mut magic).is_ok() && &magic == b"HTSEAL1\0"
    };
    let _scratch;
    let plain_path = if is_sealed {
        let dir = tempfile::tempdir().map_err(PruneCliError::Io)?;
        let (opened, _) = super::portable::open(source, dir.path()).map_err(PruneCliError::Io)?;
        _scratch = Some(dir);
        opened
    } else {
        _scratch = None;
        source.to_path_buf()
    };
    let in_file = File::open(&plain_path).map_err(PruneCliError::Io)?;
    let read_at = |offset, buf: &mut [u8]| loop {
        match in_file.read_at(buf, offset) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            result => break result,
        }
    };

    let mut report: Option<format::prune::PruneReport> = None;
    let mut prune_err: Option<format::prune::PruneError<io::Error, io::Error>> = None;
    let staged = super::write_staged_noclobber(destination, |out_file| {
        let mut writer = io::BufWriter::new(out_file);
        match format::prune::prune_tape(read_at, |bytes| writer.write_all(bytes), options) {
            Ok(rep) => {
                writer.flush()?;
                report = Some(rep);
                Ok(())
            }
            Err(err) => {
                prune_err = Some(err);
                Err(io::Error::other("tape prune refused"))
            }
        }
    });
    if let Some(err) = prune_err {
        return Err(PruneCliError::Prune(err));
    }
    staged.map_err(PruneCliError::Io)?;
    Ok(report.expect("prune_tape succeeded when write_staged_noclobber returned Ok"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use format::{
        BLOB_STREAM, BlobKind, CanonicalValue, Chooser, END, Encoder, Ending, Entry, Frame, Grants,
        Header, HelperEnding, HelperOutcome, Out, Status, TapeKind, Value, block,
        encode_blob_payloads, encode_shared_payload, op, put_varint, stream_block,
    };

    fn multi_epoch_tape_bytes() -> (Vec<u8>, [u8; 32], [u8; 32]) {
        let tape_id = [0x61u8; 16];
        let revision = [0x62u8; 32];
        let header = Header {
            kind: TapeKind::Run(Grants::default()),
            tape_id,
            identity: b"app@1/main/main".to_vec(),
            revision,
            charge_policy: 0,
            limit: 65_536,
            bound: 0,
            chooser: Chooser::Fifo,
            arg: Vec::new(),
        };
        let mut tape = block(&tape_id, 0, 0, &header.encode(revision).unwrap());

        let make_blob = |raw: &[u8]| {
            let mut canon = Vec::new();
            put_varint(&mut canon, 8);
            canon.extend_from_slice(&[0u8; 8]);
            put_varint(&mut canon, 1);
            canon.push(0);
            put_varint(&mut canon, raw.len() as u64);
            canon.extend_from_slice(raw);
            let body = encode_shared_payload(8, &[[0, 0, 1, 1]], &canon);
            let digest = format::blob_digest(BlobKind::SharedPayload, &body);
            (digest, body)
        };
        let (dead_d, dead_body) = make_blob(b"dead-epoch-0");
        let (live_d, live_body) = make_blob(b"live-epoch-1");
        let mut bseq = 0u64;
        for (d, body) in [(dead_d, &dead_body), (live_d, &live_body)] {
            for payload in encode_blob_payloads(d, BlobKind::SharedPayload, body) {
                tape.extend(stream_block(&tape_id, 0, BLOB_STREAM, bseq, &payload));
                bseq += 1;
            }
        }

        let desc = [hirsel_core_ids::CODE_IDENTITY_VERSION, b'w'];
        let shared_val = |d: [u8; 32]| {
            let mut v = Vec::new();
            put_varint(&mut v, 8);
            v.extend_from_slice(&[0u8; 8]);
            put_varint(&mut v, 1);
            v.push(1);
            v.push(1);
            put_varint(&mut v, 1);
            v.extend_from_slice(&0u32.to_le_bytes());
            put_varint(&mut v, 1);
            v.extend_from_slice(&d);
            put_varint(&mut v, 0);
            v
        };
        let plain = [0u8, 0u8];
        let mut spawn_args = Vec::new();
        for (sid, spawn_idx, d) in [(1u32, 0u64, dead_d), (2u32, 1u64, live_d)] {
            let v = shared_val(d);
            let mut sa = Vec::new();
            put_varint(&mut sa, desc.len() as u64);
            sa.extend_from_slice(&desc);
            sa.extend_from_slice(&4096u64.to_le_bytes());
            sa.extend(Value::decode(&v).unwrap().canonical());
            spawn_args.push((sid, format::Args::of(&sa)));

            let mut ebody = Vec::new();
            put_varint(&mut ebody, desc.len() as u64);
            ebody.extend_from_slice(&desc);
            ebody.extend_from_slice(&4096u64.to_le_bytes());
            ebody.push(0);
            ebody.extend_from_slice(&v);
            let entry = Entry::decode(0, spawn_idx, ebody).unwrap();
            let mut hdr = Vec::new();
            assert!(entry.encode(&mut hdr).is_empty());
            tape.extend(stream_block(&tape_id, 0, sid, 0, &hdr));

            let mut enc = Encoder::default();
            let (end_f, _) = enc
                .frame(&Frame::HelperEnd {
                    gap: 0,
                    ending: HelperEnding::encode(
                        &HelperOutcome::Returned(CanonicalValue::decode(&plain).unwrap()),
                        0,
                        0,
                    ),
                })
                .unwrap();
            tape.extend(stream_block(&tape_id, END, sid, 1, &end_f));
        }

        let mut enc0 = Encoder::default();
        let mut rbuf = Vec::new();
        for (sid, args) in spawn_args {
            let (f, _) = enc0
                .frame(&Frame::Op {
                    task: 0,
                    op: op::UNIT_SPAWN,
                    object: 0,
                    args,
                    out: Out {
                        status: Status::Ok,
                        value: u64::from(sid),
                        ..Out::default()
                    },
                })
                .unwrap();
            rbuf.extend(f);
        }
        let (end0, _) = enc0
            .frame(&Frame::End {
                gap: 0,
                ending: Ending::returned(&0u32.to_le_bytes()),
            })
            .unwrap();
        rbuf.extend(end0);
        tape.extend(block(&tape_id, END, 1, &rbuf));
        (tape, dead_d, live_d)
    }

    #[test]
    fn prune_file_stages_noclobber_and_cleans_up_on_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let (raw, dead_d, live_d) = multi_epoch_tape_bytes();
        let src = dir.path().join("in.tape");
        std::fs::write(&src, &raw).unwrap();

        let out_dir = dir.path().join("out");
        std::fs::create_dir(&out_dir).unwrap();
        let dest = out_dir.join("pruned.tape");
        let rep = prune_file(
            &src,
            &dest,
            &format::prune::PruneOptions {
                drop_units: vec![],
                keep_last_epochs: Some(1),
            },
        )
        .unwrap();
        assert_eq!(rep.kept_recorded, 2);
        assert_eq!(rep.pruned_total, 1);
        assert_eq!(rep.blobs_before, 2);
        assert_eq!(rep.blobs_kept, 1);
        assert_eq!(rep.blobs_dropped, 1);

        let verified = super::super::verify_file(&dest).unwrap();
        assert!(verified.is_consistent(), "{:?}", verified.violations);
        assert_eq!(verified.sealed, 2);
        assert_eq!(verified.pruned, 1);
        assert_eq!(verified.blobs, 1);

        let pf = File::open(&dest).unwrap();
        let (idx, _) = format::Index::open(|off, buf| pf.read_at(buf, off)).unwrap();
        assert!(!idx.blobs().contains_key(&dead_d));
        assert!(idx.blobs().contains_key(&live_d));

        let err = prune_file(
            &src,
            &dest,
            &format::prune::PruneOptions {
                drop_units: vec![],
                keep_last_epochs: Some(1),
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            PruneCliError::Io(ref e) if e.kind() == io::ErrorKind::AlreadyExists
        ));

        let fail_dir = dir.path().join("fail");
        std::fs::create_dir(&fail_dir).unwrap();
        let fail_dest = fail_dir.join("nope.tape");
        let err = prune_file(
            &src,
            &fail_dest,
            &format::prune::PruneOptions {
                drop_units: vec!["root".into()],
                keep_last_epochs: None,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            PruneCliError::Prune(format::prune::PruneError::CannotDropRoot)
        ));
        assert!(!fail_dest.exists());
        assert_eq!(std::fs::read_dir(&fail_dir).unwrap().count(), 0);
    }
}
