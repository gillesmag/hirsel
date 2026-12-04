//! Request-local storage for the prepared partition bodies.

use super::*;
use hirsel_core_ids::{ContentHash, encoding};
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::FileExt;

struct Frame {
    offset: u64,
    len: usize,
    digest: ContentHash,
}

pub(super) struct Bodies {
    file: File,
    frames: Vec<Option<Frame>>,
}

impl Bodies {
    /// Seal the prepared bodies in module order after whole-unit analysis.
    /// Keep a present, empty body in each definition's row for ABI queries.
    pub(super) fn seal(module: &mut Module, mut file: File) -> io::Result<Self> {
        let mut frames = Vec::with_capacity(module.functions.len());
        let mut bytes = Vec::new();
        let mut offset = 0u64;
        for (index, function) in module.functions.iter_mut().enumerate() {
            let frame = if let Some(body) = &mut function.body {
                let body = std::mem::take(body);
                bytes.clear();
                encoding::write_compact_vec(
                    &mut bytes,
                    &(
                        FuncId(index as u32),
                        &body,
                        &body.parked_returns,
                        &body.debug,
                    ),
                )?;
                let end = offset
                    .checked_add(bytes.len() as u64)
                    .ok_or_else(|| io::Error::other("prepared body file is too large"))?;
                file.write_all(&bytes)?;
                let frame = Frame {
                    offset,
                    len: bytes.len(),
                    digest: ContentHash::of_bytes(&bytes),
                };
                offset = end;
                Some(frame)
            } else {
                None
            };
            frames.push(frame);
        }
        Ok(Self { file, frames })
    }

    /// The frame length and digest come from the sealed index. Read at its
    /// offset so partition workers never share a mutable file cursor.
    pub(super) fn read(&self, member: FuncId, bytes: &mut Vec<u8>) -> io::Result<Body> {
        let frame = self.frames[member.index()]
            .as_ref()
            .expect("a partition member has a body frame");
        bytes.resize(frame.len, 0);
        self.file.read_exact_at(bytes, frame.offset)?;
        if ContentHash::of_bytes(bytes) != frame.digest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "prepared body frame digest mismatch",
            ));
        }
        let (function, mut body, parked, debug): (FuncId, Body, _, _) =
            encoding::read_compact(bytes)?;
        if function != member {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "prepared body frame has a different function",
            ));
        }
        body.parked_returns = parked;
        body.debug = debug;
        Ok(body)
    }
}
