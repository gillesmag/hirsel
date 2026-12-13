use super::{Conn, REQUEST_BYTES};
use hirsel_core_ids::launch::exchange;
use std::io::{self, Read};

fn timeout_at(op: u8) -> usize {
    if op == exchange::LINK {
        8 + 1 + 8
    } else {
        8 + 1 + 8 + 8
    }
}

fn timed(op: u8) -> bool {
    matches!(op, exchange::HUB | exchange::CHILD | exchange::LINK)
}

#[derive(Default)]
pub(super) struct Input {
    first_ns: Option<u64>,
}

impl Input {
    pub(super) fn deadline(&self, bytes: &[u8]) -> Option<u64> {
        let start = self.first_ns?;
        if bytes.get(8).is_some_and(|op| !timed(*op)) {
            return None;
        }
        let ms = bytes
            .get(8)
            .and_then(|op| bytes.get(timeout_at(*op)..timeout_at(*op) + 4))
            .map_or(exchange::MAX_TIMEOUT_MS, |raw| {
                u32::from_le_bytes(raw.try_into().expect("four bytes"))
                    .min(exchange::MAX_TIMEOUT_MS)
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
                    let numbered = timed(bytes[8]) || bytes[8] == exchange::CANCEL;
                    if numbered && exchange::max_body(bytes[8]).is_some_and(|max| size > max as u64)
                    {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    let end = 8 + size as usize;
                    let at = timeout_at(bytes[8]);
                    if timed(bytes[8]) && bytes.len() < at + 4 {
                        end.min(at + 4)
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
        let oversize = (exchange::HUB_HEADER + exchange::MAX_ARGUMENT + 1) as u64;
        client.write_all(&oversize.to_le_bytes()).unwrap();
        client.write_all(&[exchange::HUB]).unwrap();
        relay.read(&child, &mut notices);
        assert!(relay.conn.closed && relay.conn.input.capacity() == 0);
        assert_eq!(client.read(&mut [0]).unwrap(), 0);
        let (mut client, mut relay) = open();
        client.write_all(&29u64.to_le_bytes()[..1]).unwrap();
        relay.read(&child, &mut notices);
        let first = relay.input.first_ns.unwrap();
        assert_eq!(relay.deadline(), Some(first + 10_000_000_000));
        client.write_all(&29u64.to_le_bytes()[1..]).unwrap();
        client.write_all(&[exchange::HUB]).unwrap();
        client.write_all(&1u64.to_le_bytes()).unwrap();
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
