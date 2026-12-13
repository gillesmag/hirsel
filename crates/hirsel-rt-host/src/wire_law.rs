//! Law-only TCP setup and first-write fault at the real transport handoff.
use hirsel_client::{
    codec::decode,
    protocol::{Frame, Outcome, QueueResult, Server},
};
use hirsel_rt_reactor::Sockets;
use hirsel_test_platform::fault::{self, Wire};
use std::borrow::Cow;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::{Mutex, OnceLock};

pub(crate) const FLAG: &[u8] = b"--hirsel-fault-wire=";
static CONTROLLER: OnceLock<Mutex<Wire>> = OnceLock::new();

pub(crate) fn arm(fd: i32) -> io::Result<()> {
    // SAFETY: the launcher designates an inherited descriptor before any
    // runtime worker starts. inherit marks it close-on-exec.
    let socket = unsafe { fault::inherit(fd) }?;
    CONTROLLER
        .set(Mutex::new(Wire::receive(socket)?))
        .map_err(|_| io::Error::other("wire controller already armed"))
}

pub(crate) fn accepted(socket: &OwnedFd) -> Option<u64> {
    let mut controller = lock()?;
    checked(controller.accepted(socket.as_fd()))
}

pub(crate) fn before_write(
    sockets: &mut Sockets,
    key: u64,
    prefix: &[u8],
    tail: &[u8],
) -> Result<Option<usize>, i32> {
    let Some((connection, remaining)) = *sockets.wire_write(key) else {
        return Ok(None);
    };
    if remaining != 0 {
        return Ok(Some(remaining));
    }
    let Some(mut controller) = lock().filter(|controller| controller.wants_outcomes()) else {
        return Ok(None);
    };
    let bytes = match (prefix, tail) {
        ([], tail) => Cow::Borrowed(tail),
        (prefix, []) => Cow::Borrowed(prefix),
        _ => Cow::Owned([prefix, tail].concat()),
    };
    let Some((header, payload)) = websocket_length(&bytes) else {
        // The HTTP upgrade head can also be partially written.
        return Ok(Some(bytes.len()));
    };
    let total = header.saturating_add(payload);
    if bytes[0] == 0x82
        && bytes.len() == total
        && outcome_batch(&bytes[header..])
        && checked(controller.outcome(connection))
    {
        return Err(libc::EPIPE);
    }
    Ok(Some(total))
}

pub(crate) fn written(sockets: &mut Sockets, key: u64, remaining: Option<usize>, count: usize) {
    if let Some(remaining) = remaining
        && let Some((_, current)) = sockets.wire_write(key)
    {
        *current = remaining.saturating_sub(count);
    }
}

fn lock() -> Option<std::sync::MutexGuard<'static, Wire>> {
    CONTROLLER.get().map(|controller| {
        controller
            .lock()
            .unwrap_or_else(|_| std::process::exit(122))
    })
}

fn checked<T>(result: io::Result<T>) -> T {
    result.unwrap_or_else(|error| {
        eprintln!("hirsel wire fault controller: {error}");
        std::process::exit(122)
    })
}

fn websocket_length(bytes: &[u8]) -> Option<(usize, usize)> {
    let [first, second, rest @ ..] = bytes else {
        return None;
    };
    if first & 0x70 != 0 || !matches!(first & 0x0f, 0..=2 | 8..=10) || second & 0x80 != 0 {
        return None;
    }
    Some(match second {
        0..=125 => (2, usize::from(*second)),
        126 => (
            4,
            usize::from(u16::from_be_bytes(rest.get(..2)?.try_into().ok()?)),
        ),
        127 => (
            10,
            usize::try_from(u64::from_be_bytes(rest.get(..8)?.try_into().ok()?)).ok()?,
        ),
        _ => return None,
    })
}

fn outcome_batch(payload: &[u8]) -> bool {
    let Ok(Frame::Batch(_, Server::Holder, _, groups, done, local, queued, _, _)) = decode(payload)
    else {
        return false;
    };
    groups.is_empty()
        && done.len() + local.len() + queued.len() == 1
        && (done
            .iter()
            .any(|value| matches!(value.outcome, Outcome::Returned(_)))
            || local
                .iter()
                .any(|value| matches!(value.outcome, Outcome::Returned(_)))
            || queued.iter().any(|value| {
                matches!(
                    value.result,
                    QueueResult::Decided(Outcome::Returned(_))
                        | QueueResult::OnceDecided(Outcome::Returned(_))
                )
            }))
}
