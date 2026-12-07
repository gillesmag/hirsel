//! Standalone tape inspection uses the same format decoder as replay. Sites
//! are diagnostic source bindings, not stored fields, so show has no site column.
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
pub(crate) fn block_error(error: ReadError<io::Error>) -> io::Error {
    match error {
        ReadError::Source(e) => e,
        ReadError::Format(stop) => damaged(stop),
    }
}

#[derive(Debug)]
pub(crate) struct ReplayDamage(u64);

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

pub(crate) fn read(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match file.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

pub(crate) fn header(path: &Path) -> io::Result<Header> {
    checked_header(path).map_err(replay_header_error)
}

pub(crate) fn checked_header(path: &Path) -> Result<Header, ReadError<io::Error>> {
    let mut file = File::open(path).map_err(ReadError::Source)?;
    Blocks::open(|buf| read(&mut file, buf)).map(|(_, header)| header)
}

pub(crate) fn run_route(path: &Path) -> io::Result<([u8; 16], Vec<u8>)> {
    let mut file = File::open(path)?;
    format::run_route(|buf| read(&mut file, buf)).map_err(replay_header_error)
}
enum Record<'a> {
    Header(&'a Header),
    Stream(u32, &'a str),
    Entry(format::Entry),
    Frame(u64, Frame),
    Truncated,
}

#[path = "tape_guest_verdict.rs"]
pub(crate) mod verdict;

#[path = "replay_outputs.rs"]
pub(crate) mod outputs;

#[path = "tape_portable.rs"]
pub(crate) mod portable;

#[path = "tape_telemetry.rs"]
pub(crate) mod telemetry;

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
    hirsel_host_tools::durable_publish_new(&staged, destination)?;
    staged.keep()?;
    Ok(())
}

pub(crate) fn inspect_to(path: &Path, destination: &Path) -> io::Result<()> {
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
    let paths: Vec<_> = index.paths().collect();
    for (id, path) in paths {
        emit(Record::Stream(id, &path))?;
        let mut blocks = index.take(id).expect("indexed stream");
        let mut decoder = blocks.decoder(read_at).map_err(block_error)?;
        if let Some(entry) = decoder.take_entry() {
            emit(Record::Entry(entry))?;
        }
        decoder.physical = true;
        // Count REPEAT positions as replay does, so the line starts at its first CHOOSE.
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
        Record::Stream(_, path) => writeln!(writer, "{path}")?,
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
                } => writeln!(
                    writer,
                    "ISSUE task={task} op={op} object={object} args={args:?}"
                )?,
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
                } => writeln!(
                    writer,
                    "OP task={task} op={op} object={object} args={args:?} status={:?} value={} written={:?} payload={:?}",
                    out.status, out.value, out.written, out.payload
                )?,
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
}
