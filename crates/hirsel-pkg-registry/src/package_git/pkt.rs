use super::{Failure, quote_text};
use std::io::Read;

pub enum Packet {
    Data(Vec<u8>),
    Flush,
    Delim,
    End,
}

pub fn line(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(format!("{:04x}", text.len() + 5).as_bytes());
    out.extend_from_slice(text.as_bytes());
    out.push(b'\n');
}

pub fn flush(out: &mut Vec<u8>) {
    out.extend_from_slice(b"0000");
}

pub fn delim(out: &mut Vec<u8>) {
    out.extend_from_slice(b"0001");
}

pub struct Reader<R> {
    inner: R,
    bad: fn() -> Failure,
    authenticated: bool,
}

impl<R: Read> Reader<R> {
    pub fn new(inner: R, bad: fn() -> Failure, authenticated: bool) -> Self {
        Self {
            inner,
            bad,
            authenticated,
        }
    }

    fn exact(&mut self, buf: &mut [u8]) -> Result<bool, Failure> {
        let mut read = 0;
        while read < buf.len() {
            match self.inner.read(&mut buf[read..]) {
                Ok(0) if read == 0 => return Ok(false),
                Ok(0) => return Err((self.bad)()),
                Ok(n) => read += n,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(super::transport::io_failure(error)),
            }
        }
        Ok(true)
    }

    pub fn next(&mut self) -> Result<Option<Packet>, Failure> {
        let mut head = [0u8; 4];
        if !self.exact(&mut head)? {
            return Ok(None);
        }
        let length = std::str::from_utf8(&head)
            .ok()
            .and_then(|text| usize::from_str_radix(text, 16).ok())
            .ok_or_else(self.bad)?;
        match length {
            0 => return Ok(Some(Packet::Flush)),
            1 => return Ok(Some(Packet::Delim)),
            2 => return Ok(Some(Packet::End)),
            3 => return Err((self.bad)()),
            _ => {}
        }
        let mut data = vec![0u8; length - 4];
        if !self.exact(&mut data)? {
            return Err((self.bad)());
        }
        if let Some(text) = data.strip_prefix(b"ERR ") {
            return Err(server_said(text, self.authenticated));
        }
        Ok(Some(Packet::Data(data)))
    }
}

pub fn server_said(text: &[u8], authenticated: bool) -> Failure {
    if authenticated {
        return Failure::Fetch("the server refused the authenticated Git request".into());
    }
    let text = text.strip_suffix(b"\n").unwrap_or(text);
    Failure::Fetch(format!("the server said: {}", quote_text(text)))
}

pub fn text(data: &[u8]) -> &[u8] {
    data.strip_suffix(b"\n").unwrap_or(data)
}
