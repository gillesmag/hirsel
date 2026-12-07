//! The Telemetry Unit's half of the launcher's region transfer (docs/spec/launch.md "The
//! Telemetry Unit"). One host thread reads the launcher's orders, maps each transferred
//! region with the geometry its `Attach` names, and answers; the Unit's drains read the
//! regions it holds.
use super::bootstrap::Receiver;
use hirsel_rt_kernel::telemetry::{self, Config};
use std::{
    io::{self, Read, Write},
    os::fd::{AsFd, AsRawFd, OwnedFd},
    os::unix::net::UnixStream,
};

const ATTACH: u8 = 1;
const DETACH: u8 = 2;
const UNFUNDED: u8 = 3;
const ATTACHED: u8 = 1;
const REFUSED: u8 = 2;
const DETACHED: u8 = 3;
/// An `Attach` up to its name: the order, the transfer, six geometry words and the kind.
const ATTACH_HEAD: usize = 1 + 8 + 6 * 8 + 1;
/// The longest order the launcher sends: an `Attach` with a group name.
const ORDER_MAX: usize = 64 * 1024;
/// How long the thread waits for an order while a detaching region still holds records.
const RECHECK_MS: i32 = 250;

/// Start the thread that serves the launcher's orders on `control`.
pub(super) fn start(receiver: Receiver, control: OwnedFd) -> io::Result<()> {
    let stream = UnixStream::from(control);
    stream.set_nonblocking(false)?;
    std::thread::Builder::new()
        .name("hirsel-telemetry-orders".into())
        .spawn(move || serve(&receiver, stream))?;
    Ok(())
}

#[expect(
    clippy::expect_used,
    reason = "callers read words inside a length-checked order"
)]
fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"))
}

/// Serve until the launcher closes the session or leaves the protocol; the launcher
/// starts a Unit that stops answering again.
fn serve(receiver: &Receiver, mut stream: UnixStream) {
    let mut input = Vec::new();
    let mut chunk = [0; 4096];
    let mut detaching = false;
    loop {
        if !detaching || readable(&stream, RECHECK_MS) {
            match stream.read(&mut chunk) {
                Ok(0) => return,
                Ok(n) => input.extend_from_slice(&chunk[..n]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return,
            }
        }
        let mut answers = Vec::new();
        while let Some(len) = input.first_chunk::<4>() {
            let len = u32::from_le_bytes(*len) as usize;
            if len == 0 || len > ORDER_MAX {
                return;
            }
            let Some(order) = input.get(4..4 + len) else {
                break;
            };
            match order[0] {
                ATTACH if len >= ATTACH_HEAD => {
                    let transfer = word(order, 1);
                    let geometry = std::array::from_fn(|i| word(order, 9 + i * 8));
                    let attached = Config::from_words(geometry).is_some_and(|config| {
                        receiver.region(transfer).is_ok_and(|fd| {
                            telemetry::attach(transfer, u64::from(order[57]), config, fd.as_fd())
                                .is_ok()
                        })
                    });
                    answers.push((if attached { ATTACHED } else { REFUSED }, transfer));
                }
                DETACH if len == 9 => telemetry::detach(word(order, 1)),
                UNFUNDED if len == 9 => telemetry::unfunded(word(order, 1)),
                _ => return,
            }
            input.drain(..4 + len);
        }
        detaching = telemetry::release(|transfer| answers.push((DETACHED, transfer)));
        for (answer, transfer) in answers {
            let mut frame = [0; 13];
            frame[..4].copy_from_slice(&9u32.to_le_bytes());
            frame[4] = answer;
            frame[5..].copy_from_slice(&transfer.to_le_bytes());
            if stream.write_all(&frame).is_err() {
                return;
            }
        }
    }
}

/// Whether `stream` has bytes, or has closed, within `ms`.
fn readable(stream: &UnixStream, ms: i32) -> bool {
    let mut poll = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll reads and writes the one record it is given.
    unsafe { libc::poll(&mut poll, 1, ms) > 0 }
}
