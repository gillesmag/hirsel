//! FFI-16: a contained module's canonical import table.
use super::{MemberBinding, text};
use crate::decode::DecodeResult;
use crate::normal::{
    uleb,
    wire::{Read, Wire, invalid},
};
use hirsel_core_ids::ContentHash;
use hirsel_core_layout::abi_layout::contained_v3::{self, Lane};

/// FFI-16: the version of a contained module's canonical import table.
pub const CONTAINED_IMPORTS_VERSION: u64 = 1;
/// The image ABI revision the table's rows are packed for (FFI-15).
pub const CONTAINED_IMPORTS_ABI: u64 = 3;
/// The revision of the meter that prices a callback's call step (FFI-13).
pub const CONTAINED_IMPORTS_METER: u64 = 1;

/// A contained module's import table, one row per guest import in binary
/// order. Every row's state is unit: stateful interfaces are refused before
/// a table is made.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ContainedImports {
    pub rows: Vec<ContainedImport>,
}

/// One guest import and the Hirsel function bound to it (FFI-11, FFI-12).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContainedImport {
    pub namespace: String,
    pub field: String,
    pub params: Vec<Lane>,
    pub result: Option<Lane>,
    /// The bound target and its transitive code address (PROG-10).
    pub target: MemberBinding,
}

impl ContainedImports {
    pub(crate) fn encode(&self, bytes: &mut Vec<u8>) {
        uleb(bytes, CONTAINED_IMPORTS_VERSION);
        uleb(bytes, CONTAINED_IMPORTS_ABI);
        uleb(bytes, CONTAINED_IMPORTS_METER);
        // The state type identity: 0 is unit.
        bytes.push(0);
        uleb(bytes, self.rows.len() as u64);
        for row in &self.rows {
            text(bytes, &row.namespace);
            text(bytes, &row.field);
            uleb(bytes, row.params.len() as u64);
            bytes.extend(row.params.iter().map(|lane| lane.tag()));
            bytes.push(row.result.map_or(contained_v3::RESULT_UNIT, Lane::tag));
            row.target.encode(bytes);
        }
    }

    pub(super) fn decode(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let revisions = [input.count()?, input.count()?, input.count()?].map(|n| n as u64);
        if (revisions[0], revisions[1], revisions[2])
            != (
                CONTAINED_IMPORTS_VERSION,
                CONTAINED_IMPORTS_ABI,
                CONTAINED_IMPORTS_METER,
            )
        {
            return Err(invalid("unsupported contained import table revision"));
        }
        if input.take(1)?[0] != 0 {
            return Err(invalid("unsupported contained host state"));
        }
        let lane = |tag: u8| Lane::from_tag(tag).ok_or_else(|| invalid("invalid contained lane"));
        let count = input.count()?;
        let rows = input.read_vec(count, |input| {
            let namespace = Wire::read(input)?;
            let field = Wire::read(input)?;
            let count = input.count()?;
            let params = input
                .take(count)?
                .iter()
                .map(|&tag| lane(tag))
                .collect::<Result<_, _>>()?;
            let result = match input.take(1)?[0] {
                contained_v3::RESULT_UNIT => None,
                tag => Some(lane(tag)?),
            };
            Ok(ContainedImport {
                namespace,
                field,
                params,
                result,
                target: MemberBinding::decode(input)?,
            })
        })?;
        Ok(Self { rows })
    }

    /// `b` of FFI-16: the table's hash under its own domain.
    pub fn digest(&self) -> ContentHash {
        let mut bytes = Vec::new();
        self.encode(&mut bytes);
        ContentHash::of_parts("hirsel.contained-imports.v1", [&bytes[..]])
    }
}
