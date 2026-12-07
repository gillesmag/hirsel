//! The Store desk's served source (RUNNER-SPEC §14.13): `hirsel store rows|inspect|stats
//! group:NAME[@INCARNATION]`. The `store_desk` helper runs the verb and opens no store. It
//! writes each `store.desk_frame` request as a record on its stdout; this driver sends it as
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
/// A record holding one request frame's body for a two-boundary diff's base (`from`) snapshot.
const RECORD_ASK_FROM: u8 = 2;

/// Where the host is: a state directory on this machine, or a pinned context.
enum Host {
    State(PathBuf),
    Context(Target, u128),
}

/// Why a frame got no reply: the line to print and the exit status.
struct Stop(String, i32);

impl Stop {
    fn report(self, errors: Option<&File>) -> Result<i32, Error> {
        if errors.is_some() {
            return Err(Box::new(super::helper_output::refusal(self.1, &self.0)));
        }
        eprintln!("hirsel store: {}", self.0);
        Ok(self.1)
    }
}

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

pub(super) fn write_text(tag: u8, body: &[u8], output: &mut impl Write) -> Result<(), Error> {
    if tag != RECORD_TEXT {
        return Err("the desk helper wrote an unknown record".into());
    }
    output.write_all(body)?;
    Ok(())
}

pub(super) fn run_with_output(
    written: &str,
    state: Option<&Path>,
    context: Option<&str>,
    argv: &[String],
    errors: Option<&File>,
    output: impl FnMut(u8, &[u8]) -> Result<(), Error>,
) -> Result<i32, Error> {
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
                let (name, incarnation) = selection(Some(written))?
                    .map(|(name, incarnation)| (name.to_owned(), incarnation))
                    .unwrap_or_default();
                Ok((Host::Context(target, authority), name, incarnation))
            });
            match resolved {
                Ok(found) => found,
                Err(failure) => return Stop(format!("refused: {failure}"), 1).report(errors),
            }
        }
    };
    if name.is_empty() {
        return Err("expected group:NAME[@INCARNATION]".into());
    }
    run_helper(
        argv,
        |pin, _from, body| match host.ask(&Ask::Desk(name.clone(), incarnation, pin, body)) {
            Ok(Answer::Desk(group, answered, reply)) => {
                if group.name != name
                    || incarnation.is_some_and(|expected| group.incarnation != expected)
                {
                    return Err(Stop("refused: the answer names another group".into(), 1));
                }
                Ok((answered, reply))
            }
            Ok(Answer::Error(_, detail)) => Err(Stop(format!("refused: {detail}"), 1)),
            Ok(other) => Err(Stop(format!("unexpected reply {other:?}"), 1)),
            Err(stop) => Err(stop),
        },
        errors,
        output,
    )
}

/// Runs `argv` (a `served-` verb and its arguments) against a live `hirsel dev` session's
/// serving Place over its local UID-checked dev desk ingress.
pub(crate) fn run_dev(
    directory: &str,
    target: crate::launcher::session::DeskTarget,
    argv: &[String],
    errors: Option<&File>,
    output: impl FnMut(u8, &[u8]) -> Result<(), Error>,
) -> Result<i32, Error> {
    run_helper(
        argv,
        |pin, from, body| {
            let effective = if from {
                crate::launcher::session::DeskTarget::DiffBase
            } else {
                target
            };
            crate::request::launch::dev::control::desk_exchange(directory, pin, effective, &body)
                .map_err(|(why, code)| Stop(why, code))
        },
        errors,
        output,
    )
}

fn run_helper(
    argv: &[String],
    mut exchange: impl FnMut(u64, bool, Vec<u8>) -> Result<(u64, Vec<u8>), Stop>,
    errors: Option<&File>,
    mut output: impl FnMut(u8, &[u8]) -> Result<(), Error>,
) -> Result<i32, Error> {
    let slot = empty_slot()?;
    let mut command = store_process::desk_command(&slot)?;
    if let Some(errors) = errors {
        command.stderr(errors.try_clone()?);
    }
    let mut child = command
        .args(argv)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    drop(slot);
    let mut to_helper = child.stdin.take();
    let mut from_helper = child.stdout.take().ok_or("the desk helper has no stdout")?;
    let mut pin = 0u64;
    let mut stopped = None;
    let mut output_error = None;
    while let Some((tag, body)) = read_record(&mut from_helper)? {
        match tag {
            RECORD_ASK | RECORD_ASK_FROM => {
                let from = tag == RECORD_ASK_FROM;
                let reply = match exchange(pin, from, body) {
                    Ok((answered, reply)) => {
                        if answered != 0 {
                            pin = answered;
                        }
                        reply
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
            _ => {
                if let Err(error) = output(tag, &body) {
                    output_error = Some(error);
                    break;
                }
            }
        }
    }
    // Ending the helper's stdin ends a verb that still waits for a reply.
    drop(to_helper.take());
    drop(from_helper);
    let status = child.wait()?;
    if let Some(error) = output_error {
        return Err(error);
    }
    match stopped {
        Some(stop) => stop.report(errors),
        None => Ok(status.code().unwrap_or(1)),
    }
}

pub(super) fn read_record(input: &mut impl Read) -> Result<Option<(u8, Vec<u8>)>, Error> {
    let mut tag = [0];
    if input.read(&mut tag)? == 0 {
        return Ok(None);
    }
    let mut width = [0; 4];
    input.read_exact(&mut width)?;
    let size = u32::from_be_bytes(width) as usize;
    if size > operator::MAX_FRAME {
        return Err("the desk helper wrote an oversized record".into());
    }
    let mut body = vec![0; size];
    input.read_exact(&mut body)?;
    Ok(Some((tag[0], body)))
}
