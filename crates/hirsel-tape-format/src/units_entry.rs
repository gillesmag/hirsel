use super::super::{Corrupt, Cursor, EndKind, PAYLOAD_CHUNK, put_payload, put_varint};
use super::{
    CanonicalValue, HelperOutcome, Value, decode, outcome, read_canonical_value, read_value, tag,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HelperEnding {
    kind: EndKind,
    body: Vec<u8>,
}

impl HelperEnding {
    pub fn encode(
        outcome: &HelperOutcome<'_, CanonicalValue<'_>>,
        residual: u64,
        charge: u64,
    ) -> Self {
        let mut body = Vec::new();
        outcome.put(&mut body, |v| v.bytes());
        put_varint(&mut body, residual);
        put_varint(&mut body, charge);
        Self {
            kind: outcome.kind(),
            body,
        }
    }

    pub fn decode(kind: EndKind, body: Vec<u8>) -> Result<Self, Corrupt> {
        decode(&body, |c| {
            let outcome = outcome(c, kind, read_canonical_value)?;
            c.varint()?;
            c.varint()?;
            Ok(outcome)
        })?;
        Ok(Self { kind, body })
    }

    pub fn residual(&self) -> u64 {
        self.accounts().0
    }

    pub fn charge(&self) -> u64 {
        self.accounts().1
    }

    fn accounts(&self) -> (u64, u64) {
        decode(&self.body, |c| {
            outcome(c, self.kind, read_canonical_value)?;
            Ok((c.varint()?, c.varint()?))
        })
        .ok()
        .expect("a checked helper END")
    }

    pub fn kind(&self) -> EndKind {
        self.kind
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub fn outcome(&self) -> HelperOutcome<'_, CanonicalValue<'_>> {
        decode(&self.body, |c| {
            let outcome = outcome(c, self.kind, read_canonical_value)?;
            c.varint()?;
            c.varint()?;
            Ok(outcome)
        })
        .ok()
        .expect("a checked helper END")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub parent: u32,
    pub spawn: u64,
    body: Vec<u8>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct EntryBody<'a> {
    pub descriptor: &'a [u8],
    pub n: u64,
    pub bound: Option<u64>,
    pub value: Value<'a>,
}

fn read_entry<'a>(c: &mut Cursor<'a>) -> Result<EntryBody<'a>, Corrupt> {
    let descriptor = c.bytes()?;
    if descriptor.first() != Some(&hirsel_core_ids::CODE_IDENTITY_VERSION) {
        return Err(Corrupt);
    }
    let n = c.u64()?;
    let bound = if tag(c, 1)? == 1 {
        Some(c.u64()?)
    } else {
        None
    };
    Ok(EntryBody {
        descriptor,
        n,
        bound,
        value: read_value(c)?,
    })
}

impl Entry {
    pub fn decode(parent: u32, spawn: u64, body: Vec<u8>) -> Result<Self, Corrupt> {
        decode(&body, read_entry)?;
        Ok(Self {
            parent,
            spawn,
            body,
        })
    }

    pub fn body(&self) -> EntryBody<'_> {
        decode(&self.body, read_entry)
            .ok()
            .expect("a checked helper entry")
    }

    pub fn encode(&self, out: &mut Vec<u8>) -> Vec<&[u8]> {
        out.extend_from_slice(&self.parent.to_le_bytes());
        out.extend_from_slice(&self.spawn.to_le_bytes());
        let mut rest = Vec::new();
        put_carrier(out, &self.body, &mut rest);
        rest
    }
}

pub(crate) fn put_carrier<'a>(out: &mut Vec<u8>, body: &'a [u8], rest: &mut Vec<&'a [u8]>) {
    put_varint(out, body.len() as u64);
    put_payload(out, body, rest);
}

pub(crate) fn carrier<'a>(c: &mut Cursor<'a>) -> Result<(usize, &'a [u8]), Corrupt> {
    let total = usize::try_from(c.varint()?).map_err(|_| Corrupt)?;
    let first = c.bytes()?;
    if first.is_empty() || first.len() > total.min(PAYLOAD_CHUNK) {
        return Err(Corrupt);
    }
    Ok((total, first))
}
