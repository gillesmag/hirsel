//! A called slot has one synchronous exchange in flight. Its cutoff covers every
//! short read and write, including a peer that makes partial progress repeatedly.
use super::Answer;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

fn remaining(end: Instant) -> io::Result<Duration> {
    end.checked_duration_since(Instant::now())
        .filter(|t| !t.is_zero())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

fn send(stream: &mut UnixStream, mut src: &[u8], end: Instant) -> io::Result<()> {
    while !src.is_empty() {
        stream.set_write_timeout(Some(remaining(end)?))?;
        match stream.write(src) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => src = &src[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn read(stream: &mut UnixStream, mut dst: &mut [u8], end: Instant) -> io::Result<()> {
    while !dst.is_empty() {
        stream.set_read_timeout(Some(remaining(end)?))?;
        match stream.read(dst) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => dst = &mut dst[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub(super) fn exchange(stream: &mut UnixStream, frame: &[u8], end: Instant) -> io::Result<Answer> {
    if Instant::now() >= end {
        return Ok((20, Vec::new()));
    }
    send(stream, &(frame.len() as u64).to_le_bytes(), end)?;
    send(stream, frame, end)?;
    let mut word = [0; 8];
    read(stream, &mut word, end)?;
    let len = u64::from_le_bytes(word);
    if !(1..=65_537).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut tag = [0];
    read(stream, &mut tag, end)?;
    let n = len as usize - 1;
    match tag[0] {
        0 => (),
        3 | 4 | 5 | 10 | 20..=24 if n == 0 => (),
        _ => return Err(io::ErrorKind::InvalidData.into()),
    }
    let mut answer = vec![0; n];
    read(stream, &mut answer, end)?;
    remaining(end)?;
    Ok((tag[0], answer))
}
