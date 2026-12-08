//! Offline telemetry capture over the same sink the launcher gives a Place.
use hirsel_cli_args::ReplayExport;
use hirsel_core_ids::{
    hex,
    launch::{TELEMETRY_SINK_ENV, TELEMETRY_SINK_FD},
};
use hirsel_rt_kernel::telemetry::{self, Config, Mapping, Record};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, hash_map::Entry},
    fs, io,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
        unix::process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
    sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
    },
};

pub const RING_MAGIC: &[u8] = b"HIRSEL-RING\x01";

pub fn sidecar(tape: &Path) -> PathBuf {
    let mut name = tape.as_os_str().to_owned();
    name.push(".ring");
    PathBuf::from(name)
}

fn invalid(detail: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("telemetry: {detail}"))
}

/// The same inherited descriptor and startup check as a serving process.
/// The parent keeps `source` open across `spawn` and its slot is distinct.
fn inherit(command: &mut Command, source: Arc<AtomicI32>) {
    command.env(
        TELEMETRY_SINK_ENV,
        format!("{}:{TELEMETRY_SINK_FD}", std::process::id()),
    );
    // SAFETY: the hook only loads a descriptor and uses async-signal-safe dup2.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(source.load(Ordering::Relaxed), TELEMETRY_SINK_FD) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

pub(crate) fn above_sink(fd: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    crate::launcher::above_launch_slots(fd.as_raw_fd())
}

#[cfg(any(test, feature = "host-test-fixtures"))]
pub fn attach(command: &mut Command, fd: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    let fd = above_sink(fd)?;
    inherit(command, Arc::new(AtomicI32::new(fd.as_raw_fd())));
    Ok(fd)
}

/// Timing from the original run. Reused ids are ambiguous after ring loss.
type Times = HashMap<u64, Option<(Option<u64>, u64)>>;

fn original(tape: &Path) -> io::Result<Times> {
    use std::io::Read;
    let file = match fs::File::open(sidecar(tape)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Times::new()),
        Err(error) => return Err(error),
    };
    let mut file = io::BufReader::new(file);
    let mut header = [0; RING_MAGIC.len()];
    file.read_exact(&mut header)?;
    if header.as_slice() != RING_MAGIC {
        return Err(invalid("unsupported timing sidecar format"));
    }
    let mut times = Times::new();
    let mut raw = [0; telemetry::MAX_BODY + 32];
    while tape_read_byte(&mut file, &mut raw[..1])? {
        file.read_exact(&mut raw[1..16])?;
        let len = usize::from(u16::from_le_bytes([raw[2], raw[3]]));
        let end = 16 + len.next_multiple_of(8);
        let body = raw
            .get_mut(16..end)
            .ok_or_else(|| invalid("malformed ring record"))?;
        file.read_exact(body)?;
        let (record, _) =
            telemetry::decode(&raw[..end]).ok_or_else(|| invalid("malformed ring record"))?;
        if let Record::Span { id, start, end, .. } = record
            && id != 0
        {
            match times.entry(id) {
                Entry::Vacant(slot) => {
                    slot.insert(Some((start, end)));
                }
                Entry::Occupied(mut slot) => {
                    slot.insert(None);
                }
            }
        }
    }
    Ok(times)
}

fn tape_read_byte(reader: &mut impl io::Read, byte: &mut [u8]) -> io::Result<bool> {
    loop {
        match reader.read(byte) {
            Ok(n) => return Ok(n != 0),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
            Err(error) => return Err(error),
        }
    }
}

fn records(mut raw: &[u8]) -> impl Iterator<Item = io::Result<Record<'_>>> {
    std::iter::from_fn(move || {
        if raw.is_empty() {
            return None;
        }
        match telemetry::decode(raw) {
            Some((record, size)) => {
                raw = &raw[size..];
                Some(Ok(record))
            }
            None => {
                raw = &[];
                Some(Err(invalid("malformed ring record")))
            }
        }
    })
}

#[derive(Clone, Copy, Default)]
struct Short {
    sinks: bool,
    spans: bool,
    ring: bool,
}

impl Short {
    fn grow(self, config: &mut Config) -> bool {
        let mut grew = false;
        for (short, slots) in [
            (self.sinks, &mut config.units),
            (self.sinks, &mut config.tied),
            (self.spans, &mut config.open_spans),
            (self.ring, &mut config.ring_bytes),
        ] {
            if short {
                let Some(next) = slots.checked_mul(2) else {
                    return false;
                };
                *slots = next;
                grew = true;
            }
        }
        grew
    }
}

fn collect(mapping: &Mapping, times: &Times) -> io::Result<Result<Vec<Value>, Short>> {
    let region = mapping.region();
    if !region.writer_attached() {
        return Err(invalid("the replay image does not support telemetry"));
    }
    let sinks = (0..region.sinks()).map(|slot| region.sink(slot).unwrap());
    let mut short = Short {
        sinks: region.unit_lost() > 0,
        ..Short::default()
    };
    for sink in sinks.clone() {
        short.spans |= sink.open_lost() > 0;
        short.ring |= sink.unreported().dropped != [0, 0];
    }
    if short.sinks || short.spans || short.ring {
        return Ok(Err(short));
    }
    let mut captured = Vec::new();
    let mut buffer = [0; 8192];
    for sink in sinks {
        while !sink.is_empty() {
            let (n, corrupt) = sink.drain_into(&mut buffer);
            if corrupt || n == 0 {
                return Err(invalid("corrupt replay ring"));
            }
            for record in records(&buffer[..n]) {
                let (stamp, entry) = match record? {
                    Record::Event { name, stamp, body } => (
                        stamp,
                        json!({
                            "kind":"Event", "name":name, "body":hex::encode(body),
                            "stamp":stamp.to_string(), "clock":"replay",
                        }),
                    ),
                    Record::Span {
                        id,
                        name,
                        start,
                        end: replay_end,
                        body,
                    } => {
                        let (start, stamp, clock) = match times.get(&id).copied().flatten() {
                            Some((start, end)) => (start, end, "recorded"),
                            None => (start, replay_end, "replay"),
                        };
                        (
                            replay_end,
                            json!({
                                "kind":"Span", "name":name, "body":hex::encode(body),
                                "id":id.to_string(), "start":start.map(|n| n.to_string()),
                                "stamp":stamp.to_string(), "clock":clock,
                            }),
                        )
                    }
                    Record::Loss(_) => {
                        return Ok(Err(Short {
                            ring: true,
                            ..Short::default()
                        }));
                    }
                };
                captured.push((stamp, entry));
            }
        }
    }
    captured.sort_by_key(|(stamp, _)| *stamp);
    Ok(Ok(captured.into_iter().map(|(_, record)| record).collect()))
}

/// Start with a small ring. Re-execute with more space only when a sink or
/// span table ran out of room. A failed trial publishes neither telemetry nor
/// recorded outputs.
pub fn execute(
    command: &mut Command,
    tape: &Path,
    outputs: Option<&ReplayExport>,
) -> io::Result<(ExitStatus, Option<Vec<Value>>)> {
    let times = original(tape)?;
    let fd = Arc::new(AtomicI32::new(-1));
    inherit(command, fd.clone());
    let mut config = Config {
        units: 8,
        tied: 1,
        ring_bytes: 64 * 1024,
        open_spans: 64,
        counters: 0,
        histograms: 0,
    };
    loop {
        let shared = Mapping::create(config)?;
        let mapping = Mapping::open(shared.as_fd(), Some(config))?;
        let source = above_sink(shared.as_fd())?;
        fd.store(source.as_raw_fd(), Ordering::Relaxed);
        let mut view = None;
        let mut short = None;
        let status = super::outputs::execute_with(command, outputs, |command| {
            let status = command.status()?;
            if status.success() {
                match collect(&mapping, &times)? {
                    Ok(records) => view = Some(records),
                    Err(needed) => {
                        short = Some(needed);
                        return Err(io::Error::other("telemetry buffer filled"));
                    }
                }
            }
            Ok(status)
        });
        match short {
            Some(needed) if needed.grow(&mut config) => continue,
            Some(_) => return Err(io::Error::other("telemetry exceeds replay sink capacity")),
            None => return status.map(|status| (status, view)),
        }
    }
}
