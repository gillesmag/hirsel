//! Read a single Places request without collecting the following frame or allocating the
//! advertised payload before the opcode and its length limit are known.
use super::{Conn, REQUEST_BYTES};
use std::io::{self, Read};

pub(super) const CALL: u8 = 9;
pub(super) const MAX_ARG: usize = 65_536;
const CALL_HEADER: usize = 1 + 8 + 4 + 8;
const MAX_MS: u32 = 10_000;

#[derive(Default)]
pub(super) struct Input {
    first_ns: Option<u64>,
}

impl Input {
    pub(super) fn deadline(&self, bytes: &[u8]) -> Option<u64> {
        let start = self.first_ns?;
        if bytes.get(8).is_some_and(|op| *op != CALL) {
            return None;
        }
        let ms = bytes.get(17..21).map_or(MAX_MS, |raw| {
            u32::from_le_bytes(raw.try_into().expect("four bytes")).min(MAX_MS)
        });
        Some(start.saturating_add(u64::from(ms) * 1_000_000))
    }

    pub(super) fn next(&mut self, conn: &mut Conn) -> io::Result<Option<(Vec<u8>, Option<u64>)>> {
        let mut buffer = [0; 8192];
        loop {
            let bytes = &conn.input;
            let target = if bytes.len() < 8 {
                8
            } else {
                let size = u64::from_le_bytes(bytes[..8].try_into().expect("outer length"));
                if size == 0 || size > REQUEST_BYTES as u64 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if bytes.len() == 8 {
                    9
                } else {
                    if bytes[8] == CALL && size > (CALL_HEADER + MAX_ARG) as u64 {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    // Read the timeout before taking any argument payload.
                    let end = 8 + size as usize;
                    if bytes[8] == CALL && bytes.len() < 21 {
                        end.min(21)
                    } else {
                        end
                    }
                }
            };
            if bytes.len() == target {
                let cutoff = self.deadline(bytes);
                self.first_ns = None;
                let mut frame = std::mem::take(&mut conn.input);
                frame.drain(..8);
                return Ok(Some((frame, cutoff)));
            }
            let n = buffer.len().min(target - bytes.len());
            match conn.stream.read(&mut buffer[..n]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    if bytes.is_empty() {
                        self.first_ns = Some(
                            hirsel_rt_kernel::host::clock::monotonic_ns()
                                .ok_or_else(|| io::Error::other("host clock unavailable"))?,
                        );
                    }
                    conn.input.extend_from_slice(&buffer[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if self
                        .deadline(bytes)
                        .is_some_and(|end| hirsel_rt_kernel::tasks::clock::monotonic_ns() >= end)
                    {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    return Ok(None);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
                Err(e) => return Err(e),
            }
        }
    }

    pub(super) fn close(&mut self, conn: &mut Conn) {
        self.first_ns = None;
        conn.closed = true;
        conn.input = Vec::new();
        let _ = conn.stream.shutdown(std::net::Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::ready::Readiness;
    use crate::launcher::session::{Child, Group, Role};
    use crate::launcher::supervision::places::PlacesStream;
    use std::{io::Write, os::unix::net::UnixStream};

    #[test]
    fn bounded_slot_input_closes_oversize_and_expired_partial_frames() {
        let poll = Readiness::new().unwrap();
        let child = Child {
            group: Group {
                name: "source".into(),
                incarnation: 2,
            },
            role: Role::Serving(5),
        };
        let open = || {
            let (client, server) = UnixStream::pair().unwrap();
            client.set_nonblocking(true).unwrap();
            let conn = Conn::new(&poll, server).unwrap();
            (
                client,
                PlacesStream::new(conn, hirsel_launch::PlacesService::default()),
            )
        };
        let mut notices = Vec::new();
        let (mut client, mut relay) = open();
        client.write_all(&65_558u64.to_le_bytes()).unwrap();
        client.write_all(&[CALL]).unwrap();
        relay.read(&child, &mut notices);
        assert!(relay.conn.closed && relay.conn.input.capacity() == 0);
        assert_eq!(client.read(&mut [0]).unwrap(), 0);
        let (mut client, mut relay) = open();
        client.write_all(&21u64.to_le_bytes()[..1]).unwrap();
        relay.read(&child, &mut notices);
        let first = relay.input.first_ns.unwrap();
        assert_eq!(relay.deadline(), Some(first + 10_000_000_000));
        client.write_all(&21u64.to_le_bytes()[1..]).unwrap();
        client.write_all(&[CALL]).unwrap();
        client.write_all(&2u64.to_le_bytes()).unwrap();
        client.write_all(&9000u32.to_le_bytes()).unwrap();
        relay.read(&child, &mut notices);
        assert_eq!(relay.deadline(), Some(first + 9_000_000_000));
        relay.input.first_ns = Some(first.saturating_sub(10_000_000_000));
        relay.read(&child, &mut notices);
        assert_eq!(client.read(&mut [0]).unwrap(), 0);
        assert!(notices.is_empty());
    }
}
