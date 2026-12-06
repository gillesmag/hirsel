//! RFC 6455 client framing. The decoder consumes only through the next event.
pub const OP_BINARY: u8 = 2;
pub const OP_CLOSE: u8 = 8;
pub const OP_PING: u8 = 9;
pub const OP_PONG: u8 = 10;

pub(super) fn encode(op: u8, payload: &[u8]) -> Result<Vec<u8>, ()> {
    let mut mask = [0; 4];
    let mut off = 0;
    while off < mask.len() {
        // SAFETY: the remaining slice is writable until this call returns.
        let n =
            unsafe { hirsel_rt_kernel::host::sys::random(mask.as_mut_ptr().add(off), 4 - off, 0) };
        if n <= 0 {
            return Err(());
        }
        off += n as usize;
    }
    let mut out = Vec::new();
    out.try_reserve_exact(payload.len().checked_add(14).ok_or(())?)
        .map_err(|_| ())?;
    out.push(0x80 | op);
    match payload.len() {
        n @ 0..126 => out.push(0x80 | n as u8),
        n @ 126..65536 => {
            out.push(0xfe);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(0xff);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    Ok(out)
}

pub(super) enum Event {
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Close(u16, Vec<u8>),
}

pub(super) struct Decoder {
    header: [u8; 10],
    header_used: usize,
    remaining: usize,
    fragmented: bool,
    message: Vec<u8>,
    control: Vec<u8>,
    max: usize,
}

impl Decoder {
    pub fn new(max: usize) -> Self {
        Self {
            header: [0; 10],
            header_used: 0,
            remaining: 0,
            fragmented: false,
            message: Vec::new(),
            control: Vec::new(),
            max,
        }
    }

    /// Gate: bytes the decoder holds by allocation capacity.
    #[cfg(feature = "embed-gate")]
    pub fn held(&self) -> usize {
        self.message.capacity() + self.control.capacity()
    }

    #[expect(
        clippy::unwrap_used,
        reason = "a WebSocket header slice has its length field width"
    )]
    pub fn next(&mut self, input: &mut &[u8]) -> Result<Option<Event>, u16> {
        while !input.is_empty() {
            if self.remaining == 0 {
                let mut need = 2;
                loop {
                    let n = (need - self.header_used.min(need)).min(input.len());
                    self.header[self.header_used..self.header_used + n]
                        .copy_from_slice(&input[..n]);
                    self.header_used += n;
                    *input = &input[n..];
                    if self.header_used < need {
                        return Ok(None);
                    }
                    need = match self.header[1] & 127 {
                        126 => 4,
                        127 => 10,
                        _ => 2,
                    };
                    if self.header_used == need {
                        break;
                    }
                }
                let [first, second, ..] = self.header;
                let op = first & 15;
                let fin = first & 128 != 0;
                if first & 112 != 0 || second & 128 != 0 {
                    return Err(1002);
                }
                let len = match need {
                    2 => u64::from(second),
                    4 => {
                        let n = u16::from_be_bytes(self.header[2..4].try_into().unwrap());
                        if n < 126 {
                            return Err(1002);
                        }
                        u64::from(n)
                    }
                    _ => {
                        let n = u64::from_be_bytes(self.header[2..].try_into().unwrap());
                        if !(65536..=i64::MAX as u64).contains(&n) {
                            return Err(1002);
                        }
                        n
                    }
                };
                let len = usize::try_from(len).map_err(|_| 1009u16)?;
                match op {
                    0 if self.fragmented => {}
                    OP_BINARY if !self.fragmented => {}
                    1 if !self.fragmented => return Err(1003),
                    OP_CLOSE | OP_PING | OP_PONG if fin && len <= 125 => {}
                    _ => return Err(1002),
                }
                let buf = if op < 8 {
                    if len > self.max - self.message.len() {
                        return Err(1009);
                    }
                    self.fragmented = !fin;
                    &mut self.message
                } else {
                    &mut self.control
                };
                let needed = buf.len() + len;
                if needed > buf.capacity() {
                    let limit = if op < 8 { self.max } else { 125 };
                    let target = needed.max(buf.capacity().saturating_mul(2).min(limit));
                    buf.try_reserve_exact(target - buf.len())
                        .map_err(|_| 1011u16)?;
                }
                self.remaining = len;
            }
            let op = self.header[0] & 15;
            let buf = if op < 8 {
                &mut self.message
            } else {
                &mut self.control
            };
            let n = self.remaining.min(input.len());
            buf.extend_from_slice(&input[..n]);
            *input = &input[n..];
            self.remaining -= n;
            if self.remaining != 0 {
                return Ok(None);
            }
            self.header_used = 0;
            match op {
                OP_CLOSE => {
                    return match self.control.as_slice() {
                        [] => Ok(Some(Event::Close(1005, Vec::new()))),
                        [a, b, reason @ ..] => {
                            let code = u16::from_be_bytes([*a, *b]);
                            if !matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999) {
                                return Err(1002);
                            }
                            std::str::from_utf8(reason).map_err(|_| 1007u16)?;
                            self.control.drain(..2);
                            Ok(Some(Event::Close(code, std::mem::take(&mut self.control))))
                        }
                        _ => Err(1002),
                    };
                }
                OP_PING => return Ok(Some(Event::Ping(std::mem::take(&mut self.control)))),
                OP_PONG => self.control.clear(),
                _ if !self.fragmented => {
                    return Ok(Some(Event::Binary(std::mem::take(&mut self.message))));
                }
                _ => {}
            }
        }
        Ok(None)
    }
}
