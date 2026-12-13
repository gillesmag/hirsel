//! Versioned, bounded batch envelope for one native operation.
//!
//! A request carries request-local integer item indices and length-delimited
//! payloads, bound to the request, provider revision, target, settings,
//! sequence, consumed input digests and an output limit. No pointer or
//! handle crosses it. A reply is decoded completely before any of it is used:
//! version, correlation, arity, indices, kinds, lengths and the output limit
//! are all checked, and every item must be answered exactly once.

use super::{Digest, OPERATION_ABI_VERSION, Operation};
use hirsel_core_layout::Target;

/// The wire tag of a kit target.
pub fn target_tag(target: Target) -> u8 {
    match target {
        Target::X86_64Linux => 1,
        Target::Aarch64Linux => 2,
        Target::Aarch64Darwin => 3,
        Target::Aarch64Ios => 4,
        Target::Aarch64IosSim => 5,
    }
}

/// One operation batch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchRequest {
    pub operation: Operation,
    pub request: u64,
    pub provider_revision: Digest,
    pub target: Target,
    pub settings: Digest,
    pub sequence: u32,
    pub inputs: Vec<Digest>,
    /// The most output bytes the whole reply may carry.
    pub output_limit: u64,
    /// Item payloads; an item's request-local index is its position.
    pub items: Vec<Vec<u8>>,
}

fn put_len(out: &mut Vec<u8>, len: usize) {
    out.extend(
        u32::try_from(len)
            .expect("a batch section fits a u32 length")
            .to_le_bytes(),
    );
}

impl BatchRequest {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = OPERATION_ABI_VERSION.to_le_bytes().to_vec();
        out.push(self.operation.tag());
        out.extend(self.request.to_le_bytes());
        out.extend(self.provider_revision);
        out.push(target_tag(self.target));
        out.extend(self.settings);
        out.extend(self.sequence.to_le_bytes());
        put_len(&mut out, self.inputs.len());
        for input in &self.inputs {
            out.extend(input);
        }
        out.extend(self.output_limit.to_le_bytes());
        put_len(&mut out, self.items.len());
        for item in &self.items {
            put_len(&mut out, item.len());
            out.extend(item);
        }
        out
    }
}

/// The answer to one item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ItemResult {
    Output(Vec<u8>),
    /// An engine failure, carried as the engine's own bytes.
    Failure(Vec<u8>),
}

const OUTPUT: u8 = 0;
const FAILURE: u8 = 1;

/// A reply's items in request-local index order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchReply {
    pub items: Vec<ItemResult>,
}

/// One reply entry as a provider writes it.
pub struct ReplyEntry<'a> {
    pub index: u32,
    pub kind: u8,
    pub bytes: &'a [u8],
}

/// Encodes a reply with `request`'s correlation, entries in the given order.
pub fn encode_reply(request: &BatchRequest, entries: &[ReplyEntry<'_>]) -> Vec<u8> {
    let mut out = OPERATION_ABI_VERSION.to_le_bytes().to_vec();
    out.push(request.operation.tag());
    out.extend(request.request.to_le_bytes());
    out.extend(request.sequence.to_le_bytes());
    out.extend(request.provider_revision);
    put_len(&mut out, entries.len());
    for entry in entries {
        out.extend(entry.index.to_le_bytes());
        out.push(entry.kind);
        put_len(&mut out, entry.bytes.len());
        out.extend(entry.bytes);
    }
    out
}

impl ReplyEntry<'_> {
    pub const OUTPUT: u8 = OUTPUT;
    pub const FAILURE: u8 = FAILURE;
}

/// Why a reply was refused. A refused reply is discarded whole.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BatchRefusal {
    Truncated,
    TrailingBytes,
    Version(u16),
    Operation(u8),
    Request(u64),
    Sequence(u32),
    ProviderRevision,
    Arity { items: usize, answered: u32 },
    Index { index: u32, items: usize },
    Duplicate(u32),
    Kind { index: u32, kind: u8 },
    OutputLimit { limit: u64 },
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], BatchRefusal> {
        if len > self.0.len() {
            return Err(BatchRefusal::Truncated);
        }
        let (head, rest) = self.0.split_at(len);
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], BatchRefusal> {
        Ok(self.take(N)?.try_into().expect("take returned N bytes"))
    }

    fn u8(&mut self) -> Result<u8, BatchRefusal> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32, BatchRefusal> {
        Ok(u32::from_le_bytes(self.array()?))
    }
}

/// Decodes and validates `bytes` as the reply to `request`.
pub fn decode_reply(request: &BatchRequest, bytes: &[u8]) -> Result<BatchReply, BatchRefusal> {
    let mut reader = Reader(bytes);
    let version = u16::from_le_bytes(reader.array()?);
    if version != OPERATION_ABI_VERSION {
        return Err(BatchRefusal::Version(version));
    }
    let operation = reader.u8()?;
    if operation != request.operation.tag() {
        return Err(BatchRefusal::Operation(operation));
    }
    let id = u64::from_le_bytes(reader.array()?);
    if id != request.request {
        return Err(BatchRefusal::Request(id));
    }
    let sequence = reader.u32()?;
    if sequence != request.sequence {
        return Err(BatchRefusal::Sequence(sequence));
    }
    if reader.array::<32>()? != request.provider_revision {
        return Err(BatchRefusal::ProviderRevision);
    }
    let answered = reader.u32()?;
    let items = request.items.len();
    if usize::try_from(answered).ok() != Some(items) {
        return Err(BatchRefusal::Arity { items, answered });
    }
    let mut slots: Vec<Option<ItemResult>> = vec![None; items];
    let mut remaining = request.output_limit;
    for _ in 0..answered {
        let index = reader.u32()?;
        let kind = reader.u8()?;
        let len = reader.u32()?;
        let slot = usize::try_from(index)
            .ok()
            .and_then(|at| slots.get_mut(at))
            .ok_or(BatchRefusal::Index { index, items })?;
        if slot.is_some() {
            return Err(BatchRefusal::Duplicate(index));
        }
        if kind != OUTPUT && kind != FAILURE {
            return Err(BatchRefusal::Kind { index, kind });
        }
        remaining = remaining
            .checked_sub(u64::from(len))
            .ok_or(BatchRefusal::OutputLimit {
                limit: request.output_limit,
            })?;
        let payload = reader
            .take(usize::try_from(len).map_err(|_| BatchRefusal::Truncated)?)?
            .to_vec();
        *slot = Some(if kind == OUTPUT {
            ItemResult::Output(payload)
        } else {
            ItemResult::Failure(payload)
        });
    }
    if !reader.0.is_empty() {
        return Err(BatchRefusal::TrailingBytes);
    }
    Ok(BatchReply {
        items: slots
            .into_iter()
            .map(|slot| slot.expect("arity and duplicate checks answer every index once"))
            .collect(),
    })
}
