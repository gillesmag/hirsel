//! Compact native preparation records, private to one compiler request.
//! The compiler creates and discards these files within that request.

use crate::{Body, FuncId};
use hirsel_core_ids::{ContentHash, encoding};
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::FileExt;

/// An authenticated range in the request's body file. The owner keeps this
/// index in memory and verifies the frame before decoding it.
pub struct BodyFrame {
    offset: u64,
    len: usize,
    digest: ContentHash,
}

impl BodyFrame {
    /// Append the native body alongside the fields its durable codec skips.
    pub fn append(
        file: &mut File,
        offset: &mut u64,
        unit: usize,
        function: FuncId,
        body: &Body,
        bytes: &mut Vec<u8>,
    ) -> io::Result<Self> {
        bytes.clear();
        encoding::write_compact_vec(
            bytes,
            &(unit, function, body, &body.parked_returns, &body.debug),
        )?;
        let next = offset
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("prepared body file is too large"))?;
        file.write_all(bytes)?;
        let frame = Self {
            offset: *offset,
            len: bytes.len(),
            digest: ContentHash::of_bytes(bytes),
        };
        *offset = next;
        Ok(frame)
    }

    /// Check and read the body at its authorized range without moving the
    /// file cursor. The byte allocation is scratch owned by the reader.
    pub fn read(
        &self,
        file: &File,
        unit: usize,
        function: FuncId,
        bytes: &mut Vec<u8>,
    ) -> io::Result<Body> {
        bytes.resize(self.len, 0);
        file.read_exact_at(bytes, self.offset)?;
        if ContentHash::of_bytes(bytes) != self.digest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "prepared body frame digest mismatch",
            ));
        }
        let (owner, id, mut body, parked, debug): (usize, FuncId, Body, _, _) =
            encoding::read_compact(bytes)?;
        if owner != unit || id != function {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "prepared body frame belongs to a different function",
            ));
        }
        body.parked_returns = parked;
        body.debug = debug;
        Ok(body)
    }
}
