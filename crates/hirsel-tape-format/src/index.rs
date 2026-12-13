use std::collections::{BTreeMap, BTreeSet};

use super::blobs::{BLOB_CHUNK, BLOB_START, BlobEntry, BlobIndex, BlobKind, BlobSlice};
use super::blocks::{
    check_digest, check_head, header_block, header_payload, read_block, sequence, stream,
};
use super::{
    BLOB_STREAM, Cursor, Decoder, END, Header, OPAQUE, PAYLOAD_CHUNK, PRUNED, ReadError, Stop,
    TRUNCATED,
};

#[derive(Clone, Copy)]
struct Location {
    number: u64,
    offset: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StreamState {
    Recorded {
        ended: bool,
        truncated: bool,
    },
    Opaque {
        parent: (u32, u64),
        descriptor: Vec<u8>,
    },
    Pruned {
        parent: (u32, u64),
    },
}

enum Stream {
    Recorded {
        header: Location,
        parent: Option<(u32, u64)>,
        blocks: Vec<Location>,
        flags: u8,
    },
    Opaque {
        header: Location,
        parent: (u32, u64),
        descriptor: Vec<u8>,
    },
    Pruned {
        header: Location,
        parent: (u32, u64),
    },
}

impl Stream {
    fn header(&self) -> Location {
        match self {
            Self::Recorded { header, .. }
            | Self::Opaque { header, .. }
            | Self::Pruned { header, .. } => *header,
        }
    }

    fn parent(&self) -> Option<(u32, u64)> {
        match self {
            Self::Recorded { parent, .. } => *parent,
            Self::Opaque { parent, .. } | Self::Pruned { parent, .. } => Some(*parent),
        }
    }

    fn is_ended(&self) -> bool {
        match self {
            Self::Recorded { flags, .. } => *flags == END,
            Self::Opaque { .. } | Self::Pruned { .. } => true,
        }
    }

    fn state(&self) -> StreamState {
        match self {
            Self::Recorded { flags, .. } => StreamState::Recorded {
                ended: *flags == END,
                truncated: *flags == TRUNCATED,
            },
            Self::Opaque {
                parent, descriptor, ..
            } => StreamState::Opaque {
                parent: *parent,
                descriptor: descriptor.clone(),
            },
            Self::Pruned { parent, .. } => StreamState::Pruned { parent: *parent },
        }
    }
}

struct OpenBlob {
    digest: [u8; 32],
    kind: BlobKind,
    total_len: u64,
    received: u64,
    chunks: Vec<BlobSlice>,
    last_block: u64,
}

pub struct Index {
    tape_id: [u8; 16],
    streams: BTreeMap<u32, Stream>,
    children: BTreeMap<(u32, u64), u32>,
    blobs: BTreeMap<[u8; 32], BlobEntry>,
    partial: bool,
    blob_truncated: bool,
}

impl Index {
    pub fn open<E>(
        mut read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
    ) -> Result<(Self, Header), ReadError<E>> {
        let mut offset = 0;
        let mut next = |current: &mut u64, buf: &mut [u8]| {
            let n = read(*current, buf)?;
            *current += n as u64;
            Ok(n)
        };
        let mut bytes = header_block(&mut |buf| next(&mut offset, buf), Some(super::FORMAT))?;
        let header = Header::decode(header_payload(&bytes)).map_err(Stop::from)?;
        let mut index = Self {
            tape_id: header.tape_id,
            streams: BTreeMap::new(),
            children: BTreeMap::new(),
            blobs: BTreeMap::new(),
            partial: false,
            blob_truncated: false,
        };
        index.streams.insert(
            0,
            Stream::Recorded {
                header: Location {
                    number: 0,
                    offset: 0,
                },
                parent: None,
                blocks: Vec::new(),
                flags: 0,
            },
        );
        let mut blob_next_seq = 0u64;
        let mut blob_truncated = false;
        let mut open_blob: Option<OpenBlob> = None;

        for number in 1.. {
            let location = Location { number, offset };
            let root_ended = index.streams[&0].is_ended();
            match read_block(&mut bytes, number, &mut |buf| next(&mut offset, buf)) {
                Ok(()) => {}
                Err(ReadError::Format(Stop::Missing)) => break,
                Err(ReadError::Format(Stop::Truncated)) if !root_ended => {
                    index.partial = true;
                    break;
                }
                Err(ReadError::Format(Stop::Truncated)) => {
                    return Err(Stop::Damaged(number).into());
                }
                Err(other) => return Err(other),
            }
            check_head(&bytes, number)?;
            check_digest(&bytes, &index.tape_id, number)?;
            if root_ended {
                return Err(Stop::Damaged(number).into());
            }
            let (id, seq, flags) = (stream(&bytes), sequence(&bytes), bytes[0]);
            let damaged = Stop::Damaged(number);
            if id == BLOB_STREAM {
                if blob_truncated || seq != blob_next_seq || !matches!(flags, 0 | TRUNCATED) {
                    return Err(damaged.into());
                }
                blob_next_seq += 1;
                if flags == TRUNCATED {
                    blob_truncated = true;
                    index.blob_truncated = true;
                    index.partial = true;
                    open_blob = None;
                    continue;
                }
                index
                    .scan_blob_block(location, seq, header_payload(&bytes), &mut open_blob)
                    .map_err(|()| damaged)?;
                continue;
            }
            if let Some(stream) = index.streams.get_mut(&id) {
                let Stream::Recorded {
                    blocks,
                    flags: stream_flags,
                    ..
                } = stream
                else {
                    return Err(damaged.into());
                };
                if *stream_flags != 0
                    || !matches!(flags, 0 | END | TRUNCATED)
                    || seq != blocks.len() as u64 + 1
                {
                    return Err(damaged.into());
                }
                blocks.push(location);
                *stream_flags = flags;
            } else {
                if seq != 0 {
                    return Err(damaged.into());
                }
                let mut c = Cursor::new(header_payload(&bytes));
                let parent = (c.u32().map_err(|_| damaged)?, c.u64().map_err(|_| damaged)?);
                if parent.0 == id || index.children.insert(parent, id).is_some() {
                    return Err(damaged.into());
                }
                let entry = match flags {
                    0 => Stream::Recorded {
                        header: location,
                        parent: Some(parent),
                        blocks: Vec::new(),
                        flags: 0,
                    },
                    OPAQUE => {
                        let descriptor = c.bytes().map_err(|_| damaged)?;
                        if descriptor.first() != Some(&hirsel_core_ids::CODE_IDENTITY_VERSION)
                            || !c.done()
                        {
                            return Err(damaged.into());
                        }
                        Stream::Opaque {
                            header: location,
                            parent,
                            descriptor: descriptor.to_vec(),
                        }
                    }
                    PRUNED => {
                        if !c.done() {
                            return Err(damaged.into());
                        }
                        Stream::Pruned {
                            header: location,
                            parent,
                        }
                    }
                    _ => return Err(damaged.into()),
                };
                index.streams.insert(id, entry);
            }
        }
        if let Some(ob) = open_blob {
            if index.streams[&0].is_ended() {
                return Err(Stop::Damaged(ob.last_block).into());
            }
            index.partial = true;
        }
        index.check_parents()?;
        Ok((index, header))
    }

    fn scan_blob_block(
        &mut self,
        location: Location,
        block_seq: u64,
        payload: &[u8],
        open: &mut Option<OpenBlob>,
    ) -> Result<(), ()> {
        let mut c = Cursor::new(payload);
        while !c.done() {
            match c.u8().map_err(|_| ())? {
                BLOB_START => {
                    if open.is_some() {
                        return Err(());
                    }
                    let digest: [u8; 32] = c.fixed().map_err(|_| ())?;
                    let kind = BlobKind::read(c.u8().map_err(|_| ())?).map_err(|_| ())?;
                    let total_len = c.varint().map_err(|_| ())?;
                    if self.blobs.contains_key(&digest) {
                        return Err(());
                    }
                    let chunk_len = c.varint().map_err(|_| ())?;
                    let chunk_usize = usize::try_from(chunk_len).map_err(|_| ())?;
                    if chunk_usize > PAYLOAD_CHUNK
                        || chunk_len > total_len
                        || (total_len == 0) != (chunk_len == 0)
                    {
                        return Err(());
                    }
                    let payload_offset = u32::try_from(c.at).map_err(|_| ())?;
                    c.take(chunk_usize).map_err(|_| ())?;
                    let chunks = if chunk_usize == 0 {
                        Vec::new()
                    } else {
                        vec![BlobSlice {
                            block_number: location.number,
                            block_offset: location.offset,
                            block_seq,
                            payload_offset,
                            len: chunk_usize as u32,
                        }]
                    };
                    if chunk_len == total_len {
                        self.blobs.insert(
                            digest,
                            BlobEntry {
                                kind,
                                total_len,
                                chunks,
                            },
                        );
                    } else {
                        *open = Some(OpenBlob {
                            digest,
                            kind,
                            total_len,
                            received: chunk_len,
                            chunks,
                            last_block: location.number,
                        });
                    }
                }
                BLOB_CHUNK => {
                    let Some(ob) = open.as_mut() else {
                        return Err(());
                    };
                    let chunk_len = c.varint().map_err(|_| ())?;
                    let chunk_usize = usize::try_from(chunk_len).map_err(|_| ())?;
                    let remaining = ob.total_len - ob.received;
                    if chunk_usize == 0 || chunk_usize > PAYLOAD_CHUNK || chunk_len > remaining {
                        return Err(());
                    }
                    let payload_offset = u32::try_from(c.at).map_err(|_| ())?;
                    c.take(chunk_usize).map_err(|_| ())?;
                    ob.chunks.push(BlobSlice {
                        block_number: location.number,
                        block_offset: location.offset,
                        block_seq,
                        payload_offset,
                        len: chunk_usize as u32,
                    });
                    ob.received += chunk_len;
                    ob.last_block = location.number;
                    if ob.received == ob.total_len {
                        let done = open.take().expect("open blob");
                        self.blobs.insert(
                            done.digest,
                            BlobEntry {
                                kind: done.kind,
                                total_len: done.total_len,
                                chunks: done.chunks,
                            },
                        );
                    }
                }
                _ => return Err(()),
            }
        }
        Ok(())
    }

    fn check_parents(&self) -> Result<(), Stop> {
        let mut checked = BTreeSet::new();
        let mut damaged = None;
        for &id in self.streams.keys() {
            let mut positions = BTreeMap::new();
            let mut chain = Vec::new();
            let mut next = id;
            while let Some(parent) = self.streams.get(&next).and_then(Stream::parent) {
                if checked.contains(&next) {
                    break;
                }
                if let Some(first) = positions.insert(next, chain.len()) {
                    let smallest = chain[first..].iter().min().unwrap();
                    let block = self.streams[smallest].header().number;
                    damaged = Some(damaged.map_or(block, |earliest: u64| earliest.min(block)));
                    break;
                }
                chain.push(next);
                next = parent.0;
            }
            checked.extend(chain);
        }
        damaged.map_or(Ok(()), |block| Err(Stop::Damaged(block)))
    }

    pub fn is_complete(&self) -> bool {
        !self.partial
            && self.streams.values().all(|stream| {
                stream.is_ended()
                    && stream
                        .parent()
                        .is_none_or(|(id, _)| self.streams.contains_key(&id))
            })
    }

    pub fn stream_state(&self, id: u32) -> Option<StreamState> {
        self.streams.get(&id).map(Stream::state)
    }

    pub fn stream_parent(&self, id: u32) -> Option<(u32, u64)> {
        self.streams.get(&id).and_then(Stream::parent)
    }

    pub fn tape_id(&self) -> [u8; 16] {
        self.tape_id
    }

    pub fn is_blob_truncated(&self) -> bool {
        self.blob_truncated
    }

    pub fn blobs(&self) -> &BTreeMap<[u8; 32], BlobEntry> {
        &self.blobs
    }

    pub fn blob_index(&self) -> BlobIndex {
        BlobIndex {
            tape_id: self.tape_id,
            partial: self.partial,
            blobs: self.blobs.clone(),
        }
    }

    pub(crate) fn stream_locations(&self, id: u32) -> Option<Vec<(u64, u64)>> {
        let stream = self.streams.get(&id)?;
        let mut out = Vec::new();
        let h = stream.header();
        out.push((h.number, h.offset));
        if let Stream::Recorded { blocks, .. } = stream {
            out.reserve(blocks.len());
            for loc in blocks {
                out.push((loc.number, loc.offset));
            }
        }
        Some(out)
    }

    pub(crate) fn read_raw_block<E>(
        tape_id: &[u8; 16],
        number: u64,
        mut offset: u64,
        mut read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
    ) -> Result<Vec<u8>, ReadError<E>> {
        let mut bytes = Vec::new();
        read_block(&mut bytes, number, &mut |buf| {
            let n = read(offset, buf)?;
            offset += n as u64;
            Ok(n)
        })?;
        check_head(&bytes, number)?;
        check_digest(&bytes, tape_id, number)?;
        Ok(bytes)
    }

    pub(crate) fn index_blob_stream<E>(
        tape_id: [u8; 16],
        mut read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
    ) -> Result<BlobIndex, ReadError<E>> {
        let mut index = Self {
            tape_id,
            streams: BTreeMap::new(),
            children: BTreeMap::new(),
            blobs: BTreeMap::new(),
            partial: false,
            blob_truncated: false,
        };
        let mut offset = 0u64;
        let mut next = |current: &mut u64, buf: &mut [u8]| {
            let n = read(*current, buf)?;
            *current += n as u64;
            Ok(n)
        };
        let mut bytes = Vec::new();
        let mut blob_next_seq = 0u64;
        let mut open_blob: Option<OpenBlob> = None;
        for number in 0u64.. {
            let location = Location { number, offset };
            match read_block(&mut bytes, number, &mut |buf| next(&mut offset, buf)) {
                Ok(()) => {}
                Err(ReadError::Format(Stop::Missing)) => break,
                Err(ReadError::Format(Stop::Truncated)) => {
                    index.partial = true;
                    break;
                }
                Err(other) => return Err(other),
            }
            check_head(&bytes, number)?;
            check_digest(&bytes, &tape_id, number)?;
            let (id, seq, flags) = (stream(&bytes), sequence(&bytes), bytes[0]);
            let damaged = Stop::Damaged(number);
            if id != BLOB_STREAM
                || index.blob_truncated
                || seq != blob_next_seq
                || !matches!(flags, 0 | TRUNCATED)
            {
                return Err(damaged.into());
            }
            blob_next_seq += 1;
            if flags == TRUNCATED {
                index.blob_truncated = true;
                index.partial = true;
                open_blob = None;
                continue;
            }
            index
                .scan_blob_block(location, seq, header_payload(&bytes), &mut open_blob)
                .map_err(|()| damaged)?;
        }
        if open_blob.is_some() {
            index.partial = true;
        }
        Ok(index.blob_index())
    }

    pub fn read_blob<E>(
        &self,
        digest: &[u8; 32],
        read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
    ) -> Result<(BlobKind, Vec<u8>), ReadError<E>> {
        self.blob_index().read_blob(digest, read)
    }

    pub fn paths(&self) -> impl Iterator<Item = (u32, String)> + '_ {
        let mut stack: Vec<_> = self
            .streams
            .iter()
            .rev()
            .filter_map(|(&id, stream)| {
                let (parent, _) = stream.parent()?;
                (!self.streams.contains_key(&parent)).then(|| (id, format!("?.{id}")))
            })
            .collect();
        stack.push((0, String::from("root")));
        std::iter::from_fn(move || {
            let (id, name) = stack.pop()?;
            stack.extend(
                self.children
                    .range((id, 0)..=(id, u64::MAX))
                    .rev()
                    .map(|((_, spawn), child)| (*child, format!("{name}.{spawn}"))),
            );
            Some((id, name))
        })
    }

    pub fn take(&mut self, id: u32) -> Option<StreamBlocks> {
        if !matches!(self.streams.get(&id), Some(Stream::Recorded { .. })) {
            return None;
        }
        let Some(Stream::Recorded {
            header,
            blocks,
            flags,
            ..
        }) = self.streams.remove(&id)
        else {
            return None;
        };
        Some(StreamBlocks {
            tape_id: self.tape_id,
            id,
            header,
            blocks: blocks.into_iter(),
            seq: 0,
            end: flags == END,
            partial: self.partial,
            bytes: Vec::new(),
        })
    }
}

pub struct StreamBlocks {
    tape_id: [u8; 16],
    id: u32,
    header: Location,
    blocks: std::vec::IntoIter<Location>,
    seq: u64,
    end: bool,
    partial: bool,
    bytes: Vec<u8>,
}

impl StreamBlocks {
    pub fn swap_buffer(&mut self, bytes: &mut Vec<u8>) {
        std::mem::swap(&mut self.bytes, bytes);
    }

    pub fn buffer_capacity(&self) -> usize {
        self.bytes.capacity()
    }

    pub fn discard_buffer(&mut self) {
        self.bytes = Vec::new();
    }

    pub fn decoder<E>(
        &mut self,
        read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
    ) -> Result<Decoder, ReadError<E>> {
        if self.id == 0 {
            return Ok(Decoder::default());
        }
        let location = self.header;
        let (_, payload) = self.read(location, 0, read)?;
        Decoder::helper(payload).map_err(|err| ReadError::Format(err.into()))
    }

    pub fn next<E>(
        &mut self,
        read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
    ) -> Result<Option<(u8, &[u8])>, ReadError<E>> {
        let Some(location) = self.blocks.next() else {
            return if self.end {
                Ok(None)
            } else {
                Err(if self.partial {
                    Stop::Truncated
                } else {
                    Stop::Missing
                }
                .into())
            };
        };
        self.seq += 1;
        let (flags, payload) = self.read(location, self.seq, read)?;
        if flags == TRUNCATED {
            return Err(Stop::Truncated.into());
        }
        Ok(Some((flags, payload)))
    }

    fn read<E>(
        &mut self,
        location: Location,
        seq: u64,
        mut read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
    ) -> Result<(u8, &[u8]), ReadError<E>> {
        let Location { number, mut offset } = location;
        read_block(&mut self.bytes, number, &mut |buf| {
            let n = read(offset, buf)?;
            offset += n as u64;
            Ok(n)
        })?;
        check_head(&self.bytes, number)?;
        check_digest(&self.bytes, &self.tape_id, number)?;
        if stream(&self.bytes) != self.id || sequence(&self.bytes) != seq {
            return Err(Stop::Damaged(number).into());
        }
        Ok((self.bytes[0], header_payload(&self.bytes)))
    }
}
