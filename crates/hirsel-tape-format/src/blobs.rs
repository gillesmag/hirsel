use std::collections::BTreeMap;
use std::io::Write;

use super::blocks::{check_digest, check_head, header_payload, read_block, sequence, stream};
use super::{
    BLOB_STREAM, CLOSE_AT, CanonicalValue, Corrupt, Cursor, MAX_LEN, PAYLOAD_CHUNK, ReadError,
    Stop, put_bytes, put_varint,
};

pub const BLOB_START: u8 = 0x01;
pub const BLOB_CHUNK: u8 = 0x02;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum BlobKind {
    RawBytes = 0,
    SharedPayload = 1,
}

impl BlobKind {
    pub const fn tag(self) -> u8 {
        self as u8
    }

    pub fn read(tag: u8) -> Result<Self, Corrupt> {
        match tag {
            0 => Ok(Self::RawBytes),
            1 => Ok(Self::SharedPayload),
            _ => Err(Corrupt),
        }
    }
}

pub fn blob_digest(kind: BlobKind, body: &[u8]) -> [u8; 32] {
    let mut h = hirsel_core_ids::sha256::Sha256Writer::default();
    let _ = h.write_all(&[kind.tag()]);
    let _ = h.write_all(body);
    h.finish()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlobSlice {
    pub block_number: u64,
    pub block_offset: u64,
    pub block_seq: u64,
    pub payload_offset: u32,
    pub len: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlobEntry {
    pub kind: BlobKind,
    pub total_len: u64,
    pub chunks: Vec<BlobSlice>,
}

#[derive(Clone, Debug)]
pub struct BlobIndex {
    pub(crate) tape_id: [u8; 16],
    pub(crate) partial: bool,
    pub(crate) blobs: BTreeMap<[u8; 32], BlobEntry>,
}

impl BlobIndex {
    pub fn empty(tape_id: [u8; 16]) -> Self {
        Self {
            tape_id,
            partial: false,
            blobs: BTreeMap::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.blobs.is_empty()
    }

    pub fn len(&self) -> usize {
        self.blobs.len()
    }

    pub fn is_partial(&self) -> bool {
        self.partial
    }

    pub fn get(&self, digest: &[u8; 32]) -> Option<&BlobEntry> {
        self.blobs.get(digest)
    }

    pub fn entries(&self) -> &BTreeMap<[u8; 32], BlobEntry> {
        &self.blobs
    }

    /// Stream and verify one blob by SHA-256 digest.
    ///
    /// Returns `Stop::Truncated` if the digest is absent on a partial/truncated
    /// tape, `Stop::Corrupt` if absent on a complete tape or if the SHA-256
    /// digest does not match.
    pub fn read_blob<E>(
        &self,
        digest: &[u8; 32],
        mut read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
    ) -> Result<(BlobKind, Vec<u8>), ReadError<E>> {
        let Some(entry) = self.blobs.get(digest) else {
            return Err(if self.partial {
                Stop::Truncated
            } else {
                Stop::Corrupt
            }
            .into());
        };
        let total = usize::try_from(entry.total_len).map_err(|_| Stop::Corrupt)?;
        let mut body = Vec::with_capacity(total);
        let mut block_buf = Vec::new();
        let mut loaded: Option<u64> = None;
        for slice in &entry.chunks {
            if loaded != Some(slice.block_offset) {
                let mut off = slice.block_offset;
                read_block(&mut block_buf, slice.block_number, &mut |buf| {
                    let n = read(off, buf)?;
                    off += n as u64;
                    Ok(n)
                })?;
                check_head(&block_buf, slice.block_number)?;
                check_digest(&block_buf, &self.tape_id, slice.block_number)?;
                if stream(&block_buf) != BLOB_STREAM || sequence(&block_buf) != slice.block_seq {
                    return Err(Stop::Damaged(slice.block_number).into());
                }
                loaded = Some(slice.block_offset);
            }
            let payload = header_payload(&block_buf);
            let start = slice.payload_offset as usize;
            let end = start.checked_add(slice.len as usize).ok_or(Stop::Corrupt)?;
            let chunk = payload.get(start..end).ok_or(Stop::Corrupt)?;
            body.extend_from_slice(chunk);
        }
        if body.len() != total || blob_digest(entry.kind, &body) != *digest {
            return Err(Stop::Corrupt.into());
        }
        Ok((entry.kind, body))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SharedPayload<'a> {
    pub flat_bytes: u64,
    pub owners: Vec<[u64; 4]>,
    pub value: CanonicalValue<'a>,
}

impl<'a> SharedPayload<'a> {
    pub fn decode(bytes: &'a [u8]) -> Result<Self, Corrupt> {
        let mut c = Cursor::new(bytes);
        let flat_bytes = c.varint()?;
        let row_count = usize::try_from(c.varint()?).map_err(|_| Corrupt)?;
        let mut owners = Vec::with_capacity(row_count.min(1024));
        for _ in 0..row_count {
            owners.push([c.varint()?, c.varint()?, c.varint()?, c.varint()?]);
        }
        let value = CanonicalValue::decode(&bytes[c.at..])?;
        Ok(Self {
            flat_bytes,
            owners,
            value,
        })
    }
}

pub fn encode_shared_payload(
    flat_bytes: u64,
    owners: &[[u64; 4]],
    canonical_value: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + owners.len() * 8 + canonical_value.len());
    put_varint(&mut out, flat_bytes);
    put_varint(&mut out, owners.len() as u64);
    for row in owners {
        for &word in row {
            put_varint(&mut out, word);
        }
    }
    out.extend_from_slice(canonical_value);
    out
}

pub fn encode_blob_payloads(digest: [u8; 32], kind: BlobKind, body: &[u8]) -> Vec<Vec<u8>> {
    let mut payloads = Vec::new();
    let first = body.len().min(PAYLOAD_CHUNK);
    let mut buf = Vec::with_capacity(48 + first);
    buf.push(BLOB_START);
    buf.extend_from_slice(&digest);
    buf.push(kind.tag());
    put_varint(&mut buf, body.len() as u64);
    put_bytes(&mut buf, &body[..first]);
    if first == body.len() {
        payloads.push(buf);
        return payloads;
    }
    for chunk in body[first..].chunks(PAYLOAD_CHUNK) {
        let record_len = 1 + 4 + chunk.len();
        if buf.len() >= CLOSE_AT || buf.len() + record_len > MAX_LEN {
            payloads.push(std::mem::take(&mut buf));
        }
        buf.push(BLOB_CHUNK);
        put_bytes(&mut buf, chunk);
    }
    if !buf.is_empty() {
        payloads.push(buf);
    }
    payloads
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{END, Ending, Frame, Grants, Header, Index, StreamState, TapeKind, block};
    use std::convert::Infallible;

    fn read(tape: &[u8]) -> impl FnMut(u64, &mut [u8]) -> Result<usize, Infallible> + '_ {
        move |offset, out| {
            let start = offset as usize;
            let n = out.len().min(tape.len().saturating_sub(start));
            if n != 0 {
                out[..n].copy_from_slice(&tape[start..start + n]);
            }
            Ok(n)
        }
    }

    fn header(tape_id: [u8; 16]) -> Vec<u8> {
        let h = Header {
            kind: TapeKind::Run(Grants::default()),
            tape_id,
            identity: b"app@1/main/main".to_vec(),
            revision: [7u8; 32],
            charge_policy: 0,
            limit: 65_536,
            bound: 0,
            chooser: crate::Chooser::Fifo,
            arg: Vec::new(),
        };
        block(&tape_id, 0, 0, &h.encode([7u8; 32]).unwrap())
    }

    fn root_end(tape_id: [u8; 16]) -> Vec<u8> {
        let mut enc = crate::Encoder::default();
        let (frame, _) = enc
            .frame(&Frame::End {
                gap: 0,
                ending: Ending::returned(&0u32.to_le_bytes()),
            })
            .unwrap();
        block(&tape_id, END, 1, &frame)
    }

    #[test]
    fn blob_roundtrip_multi_chunk_and_tamper_detection() {
        let tape_id = [0x42u8; 16];
        let raw_bytes: Vec<u8> = (0..(160 * 1024)).map(|i| (i * 31 + 7) as u8).collect();
        let mut canon = Vec::new();
        put_bytes(&mut canon, &vec![0u8; 24]);
        put_varint(&mut canon, 1);
        canon.push(0);
        put_bytes(&mut canon, &raw_bytes);
        let body = encode_shared_payload(24, &[[0, 0, 1, 1]], &canon);
        let digest = blob_digest(BlobKind::SharedPayload, &body);

        let payloads = encode_blob_payloads(digest, BlobKind::SharedPayload, &body);
        assert!(payloads.len() >= 3);
        let mut tape = header(tape_id);
        for (seq, payload) in payloads.iter().enumerate() {
            tape.extend(crate::stream_block(
                &tape_id,
                0,
                BLOB_STREAM,
                seq as u64,
                payload,
            ));
        }
        tape.extend(root_end(tape_id));

        let (index, _) = Index::open(read(&tape)).unwrap();
        assert!(index.is_complete());
        assert_eq!(index.blobs().len(), 1);
        let (kind, got) = index.read_blob(&digest, read(&tape)).unwrap();
        assert_eq!(kind, BlobKind::SharedPayload);
        assert_eq!(got, body);
        let decoded = SharedPayload::decode(&got).unwrap();
        assert_eq!(decoded.flat_bytes, 24);
        assert_eq!(decoded.owners, vec![[0, 0, 1, 1]]);
        assert_eq!(decoded.value.bytes(), canon);

        let missing = [0x99u8; 32];
        assert!(matches!(
            index.read_blob(&missing, read(&tape)),
            Err(ReadError::Format(Stop::Corrupt))
        ));

        let bad_digest = [0x11u8; 32];
        let mut bad_tape = header(tape_id);
        for (seq, payload) in encode_blob_payloads(bad_digest, BlobKind::SharedPayload, &body)
            .iter()
            .enumerate()
        {
            bad_tape.extend(crate::stream_block(
                &tape_id,
                0,
                BLOB_STREAM,
                seq as u64,
                payload,
            ));
        }
        bad_tape.extend(root_end(tape_id));
        let (bad_index, _) = Index::open(read(&bad_tape)).unwrap();
        assert!(matches!(
            bad_index.read_blob(&bad_digest, read(&bad_tape)),
            Err(ReadError::Format(Stop::Corrupt))
        ));

        let mut dup_tape = header(tape_id);
        let small = encode_blob_payloads(
            blob_digest(BlobKind::RawBytes, b"abc"),
            BlobKind::RawBytes,
            b"abc",
        );
        dup_tape.extend(crate::stream_block(&tape_id, 0, BLOB_STREAM, 0, &small[0]));
        dup_tape.extend(crate::stream_block(&tape_id, 0, BLOB_STREAM, 1, &small[0]));
        dup_tape.extend(root_end(tape_id));
        assert!(matches!(
            Index::open(read(&dup_tape)),
            Err(ReadError::Format(Stop::Damaged(2)))
        ));

        let mut unfinished = header(tape_id);
        unfinished.extend(crate::stream_block(
            &tape_id,
            0,
            BLOB_STREAM,
            0,
            &payloads[0],
        ));
        unfinished.extend(root_end(tape_id));
        assert!(matches!(
            Index::open(read(&unfinished)),
            Err(ReadError::Format(Stop::Damaged(1)))
        ));

        let mut partial = header(tape_id);
        partial.extend(crate::stream_block(
            &tape_id,
            0,
            BLOB_STREAM,
            0,
            &payloads[0],
        ));
        let (partial_index, _) = Index::open(read(&partial)).unwrap();
        assert!(!partial_index.is_complete());
        assert!(matches!(
            partial_index.read_blob(&digest, read(&partial)),
            Err(ReadError::Format(Stop::Truncated))
        ));
    }

    #[test]
    fn opaque_and_pruned_stream_tombstones_index_cleanly() {
        let tape_id = [0x77u8; 16];
        let mut opaque_payload = Vec::new();
        opaque_payload.extend_from_slice(&0u32.to_le_bytes());
        opaque_payload.extend_from_slice(&0u64.to_le_bytes());
        put_bytes(
            &mut opaque_payload,
            &[hirsel_core_ids::CODE_IDENTITY_VERSION, b'f'],
        );

        let mut pruned_payload = Vec::new();
        pruned_payload.extend_from_slice(&0u32.to_le_bytes());
        pruned_payload.extend_from_slice(&1u64.to_le_bytes());
        assert_eq!(pruned_payload.len(), 12);

        let mut grandchild_payload = Vec::new();
        grandchild_payload.extend_from_slice(&2u32.to_le_bytes());
        grandchild_payload.extend_from_slice(&0u64.to_le_bytes());
        grandchild_payload.extend_from_slice(&[13, 13, 1, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let mut enc = crate::Encoder::default();
        let (gc_end, _) = enc
            .frame(&Frame::HelperEnd {
                gap: 0,
                ending: crate::HelperEnding::encode(&crate::HelperOutcome::Deadlock(0), 0, 0),
            })
            .unwrap();

        let mut tape = header(tape_id);
        tape.extend(crate::stream_block(
            &tape_id,
            crate::OPAQUE,
            1,
            0,
            &opaque_payload,
        ));
        tape.extend(crate::stream_block(
            &tape_id,
            crate::PRUNED,
            2,
            0,
            &pruned_payload,
        ));
        tape.extend(crate::stream_block(&tape_id, 0, 3, 0, &grandchild_payload));
        tape.extend(crate::stream_block(&tape_id, END, 3, 1, &gc_end));
        tape.extend(root_end(tape_id));

        let (mut index, _) = Index::open(read(&tape)).unwrap();
        assert!(index.is_complete());
        assert_eq!(
            index.paths().collect::<Vec<_>>(),
            vec![
                (0, "root".into()),
                (1, "root.0".into()),
                (2, "root.1".into()),
                (3, "root.1.0".into()),
            ]
        );
        assert_eq!(
            index.stream_state(1),
            Some(StreamState::Opaque {
                parent: (0, 0),
                descriptor: vec![hirsel_core_ids::CODE_IDENTITY_VERSION, b'f'],
            })
        );
        assert_eq!(
            index.stream_state(2),
            Some(StreamState::Pruned { parent: (0, 1) })
        );
        assert!(index.take(1).is_none());
        assert!(index.take(2).is_none());
        assert!(index.take(3).is_some());

        let mut bad = header(tape_id);
        bad.extend(crate::stream_block(
            &tape_id,
            crate::PRUNED,
            2,
            0,
            &pruned_payload,
        ));
        bad.extend(crate::stream_block(&tape_id, 0, 2, 1, &[]));
        assert!(matches!(
            Index::open(read(&bad)),
            Err(ReadError::Format(Stop::Damaged(2)))
        ));
    }
}
