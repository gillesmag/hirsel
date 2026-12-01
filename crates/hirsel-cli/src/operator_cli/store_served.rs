//! The Store desk's served source (RUNNER-SPEC §14.13): `hirsel store rows|inspect|stats
//! group:NAME[@INCARNATION]`. The `store_desk` helper runs the verb and opens no store. It
//! writes each `std.desk_frame` request as a record on its stdout; this driver sends it as
//! `Ask::Desk` on the host's operator socket, selected by `--state DIR` or a context, and
//! writes the reply frame to the helper's stdin. Every frame of one command names the pin
//! the first one took, so the command reads one Snapshot.
use super::{context::Target, observe::selection, store_process};
use crate::operator::{self, Answer, Ask};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Stdio,
};

type Error = Box<dyn std::error::Error>;

const UNAVAILABLE: i32 = 75;
/// A record of the helper's output for this process's stdout.
const RECORD_TEXT: u8 = 0;
/// A record holding one request frame's body.
const RECORD_ASK: u8 = 1;

/// Where the host is: a state directory on this machine, or a pinned context.
enum Host {
    State(PathBuf),
    Context(Target, u128),
}

/// Why a frame got no reply: the line to print and the exit status.
struct Stop(String, i32);

impl Host {
    fn ask(&self, request: &Ask) -> Result<Answer, Stop> {
        match self {
            Self::State(state) => {
                let mut connection = operator::connect(state).map_err(|error| {
                    Stop(
                        format!(
                            "temporarily unavailable: no host is listening at {}: {error}",
                            state.display()
                        ),
                        UNAVAILABLE,
                    )
                })?;
                connection
                    .send(request)
                    .and_then(|()| connection.recv())
                    .map_err(|error| {
                        Stop(format!("temporarily unavailable: {error}"), UNAVAILABLE)
                    })?
                    .ok_or_else(|| {
                        Stop(
                            "temporarily unavailable: host closed the connection".into(),
                            UNAVAILABLE,
                        )
                    })
            }
            Self::Context(target, authority) => target
                .exchange(*authority, request)
                .map_err(|failure| Stop(format!("refused: {failure}"), 1)),
        }
    }
}

/// An empty directory for the helper's Directory slot, which a served verb never reads.
fn empty_slot() -> io::Result<File> {
    let path = std::env::temp_dir().join(format!("hirsel-desk-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&path)?;
    let opened = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(&path);
    fs::remove_dir(&path)?;
    opened
}

/// Runs `argv` (a `served-` verb and its arguments) against the group `written` names.
pub(crate) fn run(
    written: &str,
    state: Option<&Path>,
    context: Option<&str>,
    argv: &[String],
) -> Result<i32, Error> {
    let refused = |why: &dyn std::fmt::Display, status: i32| {
        eprintln!("hirsel store: {why}");
        Ok(status)
    };
    let (host, name, incarnation) = match (state, context) {
        (Some(_), Some(_)) => {
            return Err("select the host with --state or --context, not both".into());
        }
        (Some(state), None) => {
            let (name, incarnation) = match written.split_once('@') {
                Some((name, id)) => match id.parse::<u64>() {
                    Ok(id) => (name, Some(id)),
                    Err(_) => return Err("expected group:NAME[@INCARNATION]".into()),
                },
                None => (written, None),
            };
            (Host::State(state.to_owned()), name.to_owned(), incarnation)
        }
        (None, context) => {
            let resolved = Target::resolve(context).and_then(|target| {
                let authority = target.authority()?;
                let (name, incarnation) = selection(&target, Some(written))?
                    .map(|(name, incarnation)| (name.to_owned(), incarnation))
                    .unwrap_or_default();
                Ok((Host::Context(target, authority), name, incarnation))
            });
            match resolved {
                Ok(found) => found,
                Err(failure) => return refused(&format_args!("refused: {failure}"), 1),
            }
        }
    };
    if name.is_empty() {
        return Err("expected group:NAME[@INCARNATION]".into());
    }
    let slot = empty_slot()?;
    let mut child = store_process::desk_command(&slot)?
        .args(argv)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    drop(slot);
    let mut to_helper = child.stdin.take();
    let mut from_helper = child.stdout.take().ok_or("the desk helper has no stdout")?;
    let mut pin = 0u64;
    let mut stopped = None;
    loop {
        let mut header = [0u8; 5];
        match from_helper.read_exact(&mut header) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error.into()),
        }
        let size = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        if size > operator::MAX_FRAME {
            return Err("the desk helper wrote an oversized record".into());
        }
        let mut body = vec![0u8; size];
        from_helper.read_exact(&mut body)?;
        match header[0] {
            RECORD_TEXT => io::stdout().write_all(&body)?,
            RECORD_ASK => {
                let reply = match host.ask(&Ask::Desk(name.clone(), incarnation, pin, body)) {
                    Ok(Answer::Desk(group, answered, reply)) => {
                        if let Host::Context(target, _) = &host
                            && let Err(failure) = target.check_group(&group)
                        {
                            stopped = Some(Stop(format!("refused: {failure}"), 1));
                            break;
                        }
                        if answered != 0 {
                            pin = answered;
                        }
                        reply
                    }
                    Ok(Answer::Error(_, detail)) => {
                        stopped = Some(Stop(format!("refused: {detail}"), 1));
                        break;
                    }
                    Ok(other) => {
                        return Err(format!("hirsel store: unexpected reply {other:?}").into());
                    }
                    Err(stop) => {
                        stopped = Some(stop);
                        break;
                    }
                };
                let Some(pipe) = to_helper.as_mut() else {
                    break;
                };
                pipe.write_all(&(reply.len() as u32).to_be_bytes())?;
                pipe.write_all(&reply)?;
                pipe.flush()?;
            }
            _ => return Err("the desk helper wrote an unknown record".into()),
        }
    }
    // Ending the helper's stdin ends a verb that still waits for a reply.
    drop(to_helper.take());
    drop(from_helper);
    let status = child.wait()?;
    match stopped {
        Some(Stop(why, code)) => refused(&why, code),
        None => Ok(status.code().unwrap_or(1)),
    }
}
