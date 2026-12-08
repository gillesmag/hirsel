use super::{
    File, HEAD, Pack, SIGNED_SECTIONS, TAIL, TAIL_CHECK, TAIL_FIELDS, Verifier, head, index_start,
    io, valid_index_range,
};

/// A signed pack on disk. Keep its authenticated index and read each payload
/// from the same descriptor into owned bytes before handing it to a consumer.
pub struct SignedFile {
    file: File,
    index: Pack,
}

impl SignedFile {
    pub fn open(
        file: File,
        signers: &[Verifier<'_>],
        index_len: u64,
        root: &[u8; 32],
    ) -> io::Result<Self> {
        use std::os::unix::fs::FileExt;

        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid signed package index");
        let len = file.metadata()?.len();
        let mut header = [0; HEAD];
        file.read_exact_at(&mut header, 0)?;
        if header.as_slice() != head(SIGNED_SECTIONS, 0) {
            return Err(invalid());
        }
        let mut tail = [0; TAIL];
        file.read_exact_at(&mut tail, len.checked_sub(TAIL as u64).ok_or_else(invalid)?)?;
        let start = index_start(&tail).ok_or_else(invalid)?;
        if !valid_index_range(start, len) {
            return Err(invalid());
        }
        if len - start != index_len || tail[TAIL_FIELDS..TAIL_CHECK] != root[..] {
            return Err(invalid());
        }
        let size = usize::try_from(len - start).map_err(|_| invalid())?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(io::Error::other)?;
        use std::io::{Read, Seek};
        let mut file = file;
        file.seek(io::SeekFrom::Start(start))?;
        (&mut file).take(size as u64).read_to_end(&mut bytes)?;
        if bytes.len() != size || bytes.get(size - TAIL..) != Some(&tail[..]) {
            return Err(invalid());
        }
        let index = Pack::signed_index(bytes, len, signers).ok_or_else(invalid)?;
        Ok(Self { file, index })
    }

    /// The index length and root to record in the producer's trusted registration.
    pub fn selection(file: &File) -> io::Result<(u64, [u8; 32])> {
        use std::os::unix::fs::FileExt;
        let len = file.metadata()?.len();
        let mut tail = [0; TAIL];
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid signed package tail");
        file.read_exact_at(&mut tail, len.checked_sub(TAIL as u64).ok_or_else(invalid)?)?;
        let start = index_start(&tail).ok_or_else(invalid)?;
        if !valid_index_range(start, len) {
            return Err(invalid());
        }
        Ok((
            len - start,
            tail[TAIL_FIELDS..TAIL_CHECK].try_into().unwrap(),
        ))
    }

    pub fn contains(&self, kind: u8, name: &[u8; 32], origin: &[u8; 32]) -> bool {
        self.index.find(kind, name, |id| id == origin).is_some()
    }

    pub fn get(&self, kind: u8, name: &[u8; 32], origin: &[u8; 32]) -> io::Result<Option<Vec<u8>>> {
        use std::os::unix::fs::FileExt;
        let Some(at) = self.index.find(kind, name, |id| id == origin) else {
            return Ok(None);
        };
        let row = self.index.row(at);
        let mut bytes = vec![0; row.stored as usize];
        self.file.read_exact_at(&mut bytes, row.offset)?;
        if !self.index.checks(at, &bytes) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "damaged signed package entry",
            ));
        }
        Ok(Some(bytes))
    }
}
