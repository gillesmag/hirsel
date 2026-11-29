//! Framing records whose name is derived from their inputs.
use super::*;

fn trailer(key: ContentHash, len: u64, mut check: XxHash3_64) -> [u8; TRAILER] {
    let mut trailer = [0; TRAILER];
    trailer[..8].copy_from_slice(&len.to_le_bytes());
    check.write(&trailer[..8]);
    trailer[8..16].copy_from_slice(&check.finish().to_le_bytes());
    trailer[16..].copy_from_slice(&key.0);
    trailer
}

struct Payload<'a> {
    file: &'a mut File,
    check: XxHash3_64,
    len: u64,
}

impl Write for Payload<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.file.write(&bytes[..bytes.len().min(WRITE_CHUNK)])?;
        self.check.write(&bytes[..written]);
        self.len += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Store {
    /// Publish `payload` framed under `key`, an address its caller derives
    /// from the payload's inputs, never from its bytes: the frame's checksum
    /// guards the bytes on every read and no digest of them is computed. A
    /// key's payload is a function of its inputs, so a rewrite replaces the
    /// file by a rename and a reader sees one whole frame or none. The
    /// frame is written around the borrowed payload without copying it.
    pub fn put_keyed(&self, key: ContentHash, payload: &[u8]) -> io::Result<()> {
        let header = header(self.origin);
        let trailer = {
            hirsel_core_front::cost_scope!("non-check", "archive write and digest");
            let mut check = XxHash3_64::new();
            check.write(&header);
            check.write(payload);
            trailer(key, payload.len() as u64, check)
        };
        self.publish(&self.path(key), "record", [&header, payload, &trailer])
    }

    /// Encode a native record into the content store's locked temporary so its
    /// complete wire representation need never coexist with the source value.
    pub(crate) fn put_keyed_value(
        &self,
        key: ContentHash,
        value: &impl serde::Serialize,
    ) -> io::Result<()> {
        let Some(cas) = &self.cas else {
            return self.put_keyed(key, &crate::encode(value)?);
        };
        let framed = self.publish_to(|file| {
            hirsel_core_front::cost_scope!("non-check", "archive write and digest");
            let header = header(self.origin);
            file.write_all(&header)?;
            let mut check = XxHash3_64::new();
            check.write(&header);
            let mut payload = Payload {
                file,
                check,
                len: 0,
            };
            {
                let mut writer = io::BufWriter::new(&mut payload);
                encoding::write_fixed(&mut writer, value)?;
                writer.flush()?;
            }
            let trailer = trailer(key, payload.len, payload.check);
            payload.file.write_all(&trailer)?;
            Ok((self.path(key), HEADER + payload.len as usize + TRAILER))
        })?;
        cas.wrote(framed);
        wrote("record");
        Ok(())
    }
}

#[cfg(test)]
#[path = "store_keyed_tests.rs"]
mod tests;
