use crate::{Body, FuncId};
use hirsel_core_ids::{ContentHash, encoding};
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::FileExt;

pub struct BodyFrame {
    offset: u64,
    len: usize,
    digest: ContentHash,
}

impl BodyFrame {
    pub fn append(
        file: &mut File,
        offset: &mut u64,
        unit: usize,
        function: FuncId,
        body: &Body,
        bytes: &mut Vec<u8>,
    ) -> io::Result<Self> {
        bytes.clear();
        super::compact_encode::write_body_frame(bytes, unit, function, body)?;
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
