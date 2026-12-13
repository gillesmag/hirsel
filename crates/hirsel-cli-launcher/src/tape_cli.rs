use hirsel_tape_format::{self as format, Blocks, Frame, Header, Index, ReadError, Stop};
use std::os::unix::fs::FileExt;
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};
fn damaged(error: impl std::fmt::Debug) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("tape: {error:?}"))
}
pub fn block_error(error: ReadError<io::Error>) -> io::Error {
    match error {
        ReadError::Source(e) => e,
        ReadError::Format(stop) => damaged(stop),
    }
}

#[derive(Debug)]
pub struct ReplayDamage(u64);

impl std::fmt::Display for ReplayDamage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "replay: Damaged at block {}", self.0)
    }
}

impl std::error::Error for ReplayDamage {}

fn replay_header_error(error: ReadError<io::Error>) -> io::Error {
    match error {
        ReadError::Format(Stop::Damaged(block)) => {
            io::Error::new(io::ErrorKind::InvalidData, ReplayDamage(block))
        }
        error => block_error(error),
    }
}

pub fn read(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match file.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

pub fn header(path: &Path) -> io::Result<Header> {
    checked_header(path).map_err(replay_header_error)
}

pub(crate) fn checked_header(path: &Path) -> Result<Header, ReadError<io::Error>> {
    let mut file = File::open(path).map_err(ReadError::Source)?;
    Blocks::open(|buf| read(&mut file, buf)).map(|(_, header)| header)
}

pub(crate) fn run_route(
    path: &Path,
) -> io::Result<([u8; 16], Option<hirsel_core_ids::ContentHash>)> {
    let mut file = File::open(path)?;
    format::run_route(|buf| read(&mut file, buf)).map_err(replay_header_error)
}

pub fn skipped_units(path: &Path) -> io::Result<(Vec<String>, Vec<String>)> {
    let mut magic = [0u8; 8];
    let is_sealed = {
        let mut f = File::open(path)?;
        f.read_exact(&mut magic).is_ok() && &magic == b"HTSEAL1\0"
    };
    let _scratch;
    let plain_path = if is_sealed {
        let dir = tempfile::tempdir()?;
        let (opened, _) = portable::open(path, dir.path())?;
        _scratch = Some(dir);
        opened
    } else {
        _scratch = None;
        path.to_path_buf()
    };
    let file = File::open(&plain_path)?;
    let read_at = |offset, buf: &mut [u8]| loop {
        match file.read_at(buf, offset) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            result => break result,
        }
    };
    let (index, _) = Index::open(read_at).map_err(block_error)?;
    let mut opaque = Vec::new();
    let mut pruned = Vec::new();
    for (id, name) in index.paths() {
        match index.stream_state(id) {
            Some(format::StreamState::Opaque { .. }) => opaque.push(name),
            Some(format::StreamState::Pruned { .. }) => pruned.push(name),
            Some(format::StreamState::Recorded { .. }) | None => {}
        }
    }
    Ok((opaque, pruned))
}
enum Record<'a> {
    Header(&'a Header),
    Blob([u8; 32], format::BlobKind, u64),
    Stream(u32, &'a str),
    Opaque(Vec<u8>),
    Pruned,
    Entry(format::Entry),
    Frame(u64, Frame),
    Truncated,
}

#[path = "tape_guest_verdict.rs"]
pub mod verdict;

#[path = "replay_outputs.rs"]
pub mod outputs;

#[path = "tape_portable.rs"]
pub mod portable;

#[path = "tape_telemetry.rs"]
pub mod telemetry;

#[path = "tape_prune.rs"]
mod prune_cli;

#[path = "tape_verify.rs"]
mod verify_cli;

pub use prune_cli::{PruneCliError, PruneOptions, prune_file};
#[cfg(feature = "host-test-fixtures")]
pub use verify_cli::minimal_valid_tape_for_test;
pub use verify_cli::{VerifyCliError, verify_file, violation_json};

pub(super) fn write_staged_noclobber(
    destination: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    write(staged.as_file_mut())?;
    let (_, staged) = staged.into_parts();
    hirsel_durable_publish::durable_publish_new(&staged, destination)?;
    staged.keep()?;
    Ok(())
}

pub fn inspect_to(path: &Path, destination: &Path) -> io::Result<()> {
    write_staged_noclobber(destination, |file| {
        let mut writer = io::BufWriter::new(file);
        inspect(path, |record| write_text(&mut writer, record))?;
        writer.flush()
    })
}

fn inspect(path: &Path, mut emit: impl FnMut(Record<'_>) -> io::Result<()>) -> io::Result<()> {
    let file = File::open(path)?;
    let read_at = |offset, buf: &mut [u8]| loop {
        match file.read_at(buf, offset) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            result => break result,
        }
    };
    let (mut index, h) = Index::open(read_at).map_err(block_error)?;
    emit(Record::Header(&h))?;
    for (digest, entry) in index.blobs() {
        emit(Record::Blob(*digest, entry.kind, entry.total_len))?;
    }
    let paths: Vec<_> = index.paths().collect();
    for (id, path) in paths {
        emit(Record::Stream(id, &path))?;
        match index.stream_state(id) {
            Some(format::StreamState::Opaque { descriptor, .. }) => {
                emit(Record::Opaque(descriptor))?;
                continue;
            }
            Some(format::StreamState::Pruned { .. }) => {
                emit(Record::Pruned)?;
                continue;
            }
            Some(format::StreamState::Recorded { .. }) | None => {}
        }
        let mut blocks = index.take(id).expect("indexed stream");
        let mut decoder = blocks.decoder(read_at).map_err(block_error)?;
        if let Some(entry) = decoder.take_entry() {
            emit(Record::Entry(entry))?;
        }
        decoder.physical = true;
        let mut at = 0u64;
        loop {
            let (flags, payload) = match blocks.next(read_at) {
                Ok(Some(block)) => block,
                Ok(None) => break,
                Err(ReadError::Format(Stop::Missing | Stop::Truncated)) => {
                    emit(Record::Truncated)?;
                    break;
                }
                Err(error) => return Err(block_error(error)),
            };
            let frames = decoder
                .block(payload, flags & format::END != 0)
                .map_err(damaged)?;
            if let Some(entry) = decoder.take_entry() {
                emit(Record::Entry(entry))?;
            }
            for frame in frames {
                at = at
                    .checked_add(1)
                    .ok_or_else(|| damaged("frame position overflow"))?;
                let count = match &frame {
                    Frame::Repeat { count } => *count,
                    _ => 1,
                };
                emit(Record::Frame(at, frame))?;
                at = at
                    .checked_add(count - 1)
                    .ok_or_else(|| damaged("frame position overflow"))?;
            }
        }
    }
    Ok(())
}

fn write_text(writer: &mut impl Write, record: Record) -> io::Result<()> {
    match record {
        Record::Header(h) => {
            writeln!(writer, "format {}  kind {}", format::FORMAT, h.kind.tag())?;
            writeln!(writer, "identity {}", String::from_utf8_lossy(&h.identity))?;
            writeln!(
                writer,
                "revision {}",
                hirsel_core_ids::hex::encode(&h.revision)
            )?;
            writeln!(
                writer,
                "tape_id {}",
                hirsel_core_ids::hex::encode(&h.tape_id)
            )?;
            writeln!(
                writer,
                "limit {}  charge_policy {}  bound {}  chooser {}  arg_bytes {}",
                h.limit,
                h.charge_policy,
                h.bound,
                h.chooser.tag(),
                h.arg.len()
            )?;
            let grants = h.kind.grants().cloned().unwrap_or_default();
            writeln!(writer, "arg {:?}  grants {:?}", h.arg, grants.net_rules)?;
            for grant in &grants.secret_grants {
                writeln!(
                    writer,
                    "grant `{}` [secret] for {}",
                    grant.parameter(),
                    grant.policy()
                )?;
            }
        }
        Record::Blob(digest, kind, bytes) => writeln!(
            writer,
            "BLOB sha256:{} kind={kind:?} bytes={bytes}",
            hirsel_core_ids::hex::encode(&digest)
        )?,
        Record::Stream(_, path) => writeln!(writer, "{path}")?,
        Record::Opaque(descriptor) => {
            let text = descriptor
                .strip_prefix(&[hirsel_core_ids::CODE_IDENTITY_VERSION])
                .unwrap_or(&descriptor);
            writeln!(
                writer,
                "OPAQUE descriptor={}",
                String::from_utf8_lossy(text)
            )?;
        }
        Record::Pruned => writeln!(writer, "PRUNED")?,
        Record::Entry(entry) => writeln!(writer, "ENTRY {:?}", entry.body())?,
        Record::Truncated => writeln!(writer, "TRUNCATED")?,
        Record::Frame(at, frame) => {
            write!(writer, "{at} ")?;
            match frame {
                Frame::Wait { gap, task } => writeln!(writer, "WAIT gap={gap} task={task}")?,
                Frame::Retired {
                    gap,
                    task,
                    stream,
                    pool,
                    point,
                    count,
                } => {
                    writeln!(
                        writer,
                        "RETIRED gap={gap} task={task} stream={stream} ordinal={} intake={} point={point:?} count={count}",
                        pool >> 1,
                        pool & 1 != 0
                    )?;
                }
                Frame::Wake { gap, task, reason } => {
                    writeln!(writer, "WAKE gap={gap} task={task} reason={reason:?}")?
                }
                Frame::Observe {
                    gap,
                    task,
                    phase,
                    point,
                    ..
                } => writeln!(
                    writer,
                    "OBSERVE gap={gap} task={task} point={point:?} phase={phase:?}"
                )?,
                Frame::Turn { gap, task, slice } => {
                    let slice = if slice { " slice" } else { "" };
                    writeln!(writer, "TURN gap={gap} task={task}{slice}")?
                }
                Frame::Cancel { gap, task } => writeln!(writer, "CANCEL gap={gap} task={task}")?,
                Frame::Choose { gap, index } => writeln!(writer, "CHOOSE gap={gap} index={index}")?,
                Frame::Grant { gap, body } => writeln!(writer, "GRANT gap={gap} body={body:?}")?,
                Frame::Issue {
                    task,
                    op,
                    object,
                    args,
                    send_target,
                } => {
                    if let Some(target) = send_target {
                        writeln!(
                            writer,
                            "ISSUE task={task} op={op} object={object} args={args:?} target=({}, {})",
                            target.inbox_stream, target.conn_ordinal
                        )?;
                    } else {
                        writeln!(
                            writer,
                            "ISSUE task={task} op={op} object={object} args={args:?}"
                        )?;
                    }
                }
                Frame::Done { gap, task, out } => writeln!(
                    writer,
                    "DONE gap={gap} task={task} status={:?} value={} written={:?} payload={:?}",
                    out.status, out.value, out.written, out.payload
                )?,
                Frame::Op {
                    task,
                    op,
                    object,
                    args,
                    out,
                } => {
                    if let Some(send) = out.send {
                        writeln!(
                            writer,
                            "OP task={task} op={op} object={object} args={args:?} status={:?} value={} send=({}, {}, {}) written={:?} payload={:?}",
                            out.status,
                            out.value,
                            send.inbox_stream,
                            send.conn_ordinal,
                            send.send_seq,
                            out.written,
                            out.payload
                        )?;
                    } else if let Some(post) = out.post_publish {
                        writeln!(
                            writer,
                            "OP task={task} op={op} object={object} status={:?} version={} reg=({}, {}) blob=sha256:{}",
                            out.status,
                            out.value,
                            post.home_stream,
                            post.home_reg_ord,
                            hirsel_core_ids::hex::encode(&post.blob_digest)
                        )?;
                    } else {
                        writeln!(
                            writer,
                            "OP task={task} op={op} object={object} args={args:?} status={:?} value={} written={:?} payload={:?}",
                            out.status, out.value, out.written, out.payload
                        )?;
                    }
                }
                Frame::Repeat { count } => {
                    writeln!(writer, "REPEAT count={count}")?;
                }
                Frame::Take {
                    gap,
                    point,
                    count,
                    body,
                } => writeln!(
                    writer,
                    "TAKE gap={gap} point={point:?} count={count} arrival={:?}",
                    body.arrival()
                )?,
                Frame::HelperEnd { gap, ending } => writeln!(
                    writer,
                    "END gap={gap} kind={} outcome={:?} residual={}",
                    ending.kind().tag(),
                    ending.outcome(),
                    ending.residual()
                )?,
                Frame::End { gap, ending } => writeln!(
                    writer,
                    "END gap={gap} kind={} outcome={:?} charge={}",
                    ending.kind().tag(),
                    ending.outcome(),
                    ending.charge()
                )?,
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_ids::ContentHash;
    use std::sync::Mutex;

    static TAPE_KEY_ENV: Mutex<()> = Mutex::new(());

    struct KeyEnvGuard {
        prev: Option<std::ffi::OsString>,
    }

    impl KeyEnvGuard {
        fn set(path: &Path) -> Self {
            let prev = std::env::var_os("HIRSEL_TAPE_KEY_FILE");
            // SAFETY: serialized across tests in this module via TAPE_KEY_ENV.
            unsafe {
                std::env::set_var("HIRSEL_TAPE_KEY_FILE", path);
            }
            Self { prev }
        }
    }

    impl Drop for KeyEnvGuard {
        fn drop(&mut self) {
            // SAFETY: serialized across tests in this module via TAPE_KEY_ENV.
            unsafe {
                match self.prev.as_ref() {
                    Some(val) => std::env::set_var("HIRSEL_TAPE_KEY_FILE", val),
                    None => std::env::remove_var("HIRSEL_TAPE_KEY_FILE"),
                }
            }
        }
    }

    fn dir_entries(dir: &Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    }

    fn minimal_tape_bytes() -> Vec<u8> {
        let tape_id = [0x11u8; 16];
        let revision = [0x22u8; 32];
        let header = Header {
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
        let encoded = header.encode(revision).unwrap();
        let mut bytes = format::block(&tape_id, 0, 0, &encoded);
        let mut enc = format::Encoder::default();
        let (frame, _) = enc
            .frame(&Frame::End {
                gap: 0,
                ending: format::Ending::returned(&[]),
            })
            .unwrap();
        bytes.extend(format::block(&tape_id, format::END, 1, &frame));
        bytes
    }

    #[test]
    fn tape_inspect_to_stages_refuses_clobber_and_cleans_up_on_error() {
        let root = tempfile::tempdir().unwrap();
        let tape = root.path().join("valid.tape");
        std::fs::write(&tape, minimal_tape_bytes()).unwrap();

        let out_dir = root.path().join("ok");
        std::fs::create_dir(&out_dir).unwrap();
        let dest = out_dir.join("inspect.txt");
        inspect_to(&tape, &dest).unwrap();
        let text = std::fs::read_to_string(&dest).unwrap();
        assert!(text.contains(&format!("format {}", format::FORMAT)));
        assert!(text.contains("identity app@1/main/entry"));
        assert_eq!(dir_entries(&out_dir), vec!["inspect.txt"]);

        let clobber_dir = root.path().join("clobber");
        std::fs::create_dir(&clobber_dir).unwrap();
        let existing = clobber_dir.join("inspect.txt");
        std::fs::write(&existing, b"original-inspect").unwrap();
        let err = inspect_to(&tape, &existing).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&existing).unwrap(), b"original-inspect");
        assert_eq!(dir_entries(&clobber_dir), vec!["inspect.txt"]);

        let corrupt = root.path().join("corrupt.tape");
        std::fs::write(&corrupt, b"not-a-valid-tape").unwrap();
        let fail_dir = root.path().join("fail");
        std::fs::create_dir(&fail_dir).unwrap();
        let missing = fail_dir.join("inspect.txt");
        let err = inspect_to(&corrupt, &missing).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(!missing.exists());
        assert!(dir_entries(&fail_dir).is_empty());
    }

    #[test]
    fn tape_inspect_renders_blobs_opaque_and_pruned() {
        let tape_id = [0x44u8; 16];
        let revision = [0x55u8; 32];
        let header = Header {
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
        let body = format::encode_shared_payload(8, &[], &[8, 42, 0, 0, 0, 0, 0, 0, 0, 0]);
        let digest = format::blob_digest(format::BlobKind::SharedPayload, &body);
        for (seq, payload) in
            format::encode_blob_payloads(digest, format::BlobKind::SharedPayload, &body)
                .into_iter()
                .enumerate()
        {
            bytes.extend(format::stream_block(
                &tape_id,
                0,
                format::BLOB_STREAM,
                seq as u64,
                &payload,
            ));
        }
        let mut opaque_payload = Vec::new();
        opaque_payload.extend_from_slice(&0u32.to_le_bytes());
        opaque_payload.extend_from_slice(&0u64.to_le_bytes());
        let mut desc = vec![hirsel_core_ids::CODE_IDENTITY_VERSION];
        desc.extend_from_slice(b"app@1/main/native");
        format::put_varint(&mut opaque_payload, desc.len() as u64);
        opaque_payload.extend_from_slice(&desc);
        bytes.extend(format::stream_block(
            &tape_id,
            format::OPAQUE,
            1,
            0,
            &opaque_payload,
        ));
        let mut pruned_payload = Vec::new();
        pruned_payload.extend_from_slice(&0u32.to_le_bytes());
        pruned_payload.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend(format::stream_block(
            &tape_id,
            format::PRUNED,
            2,
            0,
            &pruned_payload,
        ));
        let mut enc = format::Encoder::default();
        let (frame, _) = enc
            .frame(&Frame::End {
                gap: 0,
                ending: format::Ending::returned(&[]),
            })
            .unwrap();
        bytes.extend(format::block(&tape_id, format::END, 1, &frame));

        let root = tempfile::tempdir().unwrap();
        let tape = root.path().join("blobs.tape");
        std::fs::write(&tape, bytes).unwrap();
        let dest = root.path().join("inspect.txt");
        inspect_to(&tape, &dest).unwrap();
        let text = std::fs::read_to_string(&dest).unwrap();
        let expected_blob = format!(
            "BLOB sha256:{} kind=SharedPayload bytes={}",
            hirsel_core_ids::hex::encode(&digest),
            body.len()
        );
        assert!(text.contains(&expected_blob), "missing blob line:\n{text}");
        assert!(
            text.contains("root.0\nOPAQUE descriptor=app@1/main/native\n"),
            "missing opaque:\n{text}"
        );
        assert!(text.contains("root.1\nPRUNED\n"), "missing pruned:\n{text}");
    }

    struct FailingReader {
        prefix: &'static [u8],
        sent: bool,
    }

    impl Read for FailingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !self.sent {
                self.sent = true;
                let n = self.prefix.len().min(buf.len());
                buf[..n].copy_from_slice(&self.prefix[..n]);
                return Ok(n);
            }
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "injected read failure",
            ))
        }
    }

    #[test]
    fn tape_portable_seal_stages_refuses_clobber_and_cleans_up_on_error() {
        let _lock = TAPE_KEY_ENV.lock().unwrap();
        let root = tempfile::tempdir().unwrap();
        let key_path = root.path().join("tape.key");
        std::fs::write(&key_path, [0x5au8; 32]).unwrap();
        let _env = KeyEnvGuard::set(&key_path);

        let payload = b"sealed tape payload across staging boundary";
        let pin = ContentHash([0x3cu8; 32]);

        let ok_dir = root.path().join("ok");
        std::fs::create_dir(&ok_dir).unwrap();
        let dest = ok_dir.join("export.htseal");
        portable::seal(payload.as_slice(), &dest, Some(pin)).unwrap();
        assert_eq!(dir_entries(&ok_dir), vec!["export.htseal"]);

        let open_dir = root.path().join("open");
        std::fs::create_dir(&open_dir).unwrap();
        let (opened_path, opened_pin) = portable::open(&dest, &open_dir).unwrap();
        assert_eq!(opened_pin, Some(pin));
        assert_eq!(std::fs::read(opened_path).unwrap(), payload);

        let clobber_dir = root.path().join("clobber");
        std::fs::create_dir(&clobber_dir).unwrap();
        let existing = clobber_dir.join("export.htseal");
        std::fs::write(&existing, b"original-sealed").unwrap();
        let err = portable::seal(payload.as_slice(), &existing, None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&existing).unwrap(), b"original-sealed");
        assert_eq!(dir_entries(&clobber_dir), vec!["export.htseal"]);

        let fail_dir = root.path().join("fail");
        std::fs::create_dir(&fail_dir).unwrap();
        let missing = fail_dir.join("export.htseal");
        let reader = FailingReader {
            prefix: b"partial-before-failure",
            sent: false,
        };
        let err = portable::seal(reader, &missing, None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        assert!(!missing.exists());
        assert!(dir_entries(&fail_dir).is_empty());
    }

    #[test]
    fn tape_verify_file_checks_consistent_and_tampered_tapes() {
        let root = tempfile::tempdir().unwrap();
        let tape = root.path().join("valid.tape");
        let valid_bytes = minimal_tape_bytes();
        std::fs::write(&tape, &valid_bytes).unwrap();
        let report = verify_file(&tape).unwrap();
        assert!(report.is_consistent(), "{:?}", report.violations);
        assert_eq!(report.sealed, 1);
        assert_eq!(report.blobs, 0);

        let mut bad_bytes = valid_bytes;
        *bad_bytes.last_mut().unwrap() ^= 0xff;
        let corrupt = root.path().join("corrupt.tape");
        std::fs::write(&corrupt, &bad_bytes).unwrap();
        let bad_report = verify_file(&corrupt).unwrap();
        assert!(!bad_report.is_consistent());
        assert!(matches!(
            bad_report.violations.as_slice(),
            [format::verify::Violation::DamagedBlock { block: 1 }]
        ));

        let _lock = TAPE_KEY_ENV.lock().unwrap();
        let key_path = root.path().join("tape.key");
        std::fs::write(&key_path, [0x6bu8; 32]).unwrap();
        let _env = KeyEnvGuard::set(&key_path);

        let sealed_ok = root.path().join("valid.htseal");
        portable::seal(minimal_tape_bytes().as_slice(), &sealed_ok, None).unwrap();
        let sealed_report = verify_file(&sealed_ok).unwrap();
        assert!(
            sealed_report.is_consistent(),
            "{:?}",
            sealed_report.violations
        );
        assert_eq!(sealed_report.sealed, 1);

        let mut old_fmt = minimal_tape_bytes();
        let old_ver = format::FORMAT - 1;
        old_fmt[format::BLOCK_HEAD..format::BLOCK_HEAD + 2].copy_from_slice(&old_ver.to_le_bytes());
        let len0 = u32::from_le_bytes(old_fmt[16..20].try_into().unwrap()) as usize;
        let check0 = format::BLOCK_HEAD + len0;
        let digest0 = format::xxh3(&[&[0x11u8; 16], &old_fmt[..check0]]);
        old_fmt[check0..check0 + format::BLOCK_CHECK].copy_from_slice(&digest0.to_le_bytes());
        let old_path = root.path().join("old.tape");
        std::fs::write(&old_path, &old_fmt).unwrap();
        assert!(matches!(
            verify_file(&old_path),
            Err(VerifyCliError::UnsupportedFormat(v)) if v == old_ver
        ));
    }
}
