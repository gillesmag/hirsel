//! PACK-17 private candidates in the literal band of a Place module.
use crate::{Image, Malformed, Module, SPAN};
use hirsel_core_ids::ContentHash;

pub const ACTIVATOR: &str = "hirsel_pack_place_bind";
const WIDTH: usize = 3 * 32 + 5 * 4;
/// Three accessor text offsets, the table's size and alignment, and the row count.
const FOOTER: usize = 7 * 4;
const SCHEMA: usize = 32;

/// Wire tags for registration rows and their checked operation families.
macro_rules! registration_kinds {
    ($($kind:ident = $kind_tag:literal { $($op:ident = $op_tag:literal),+ }),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u32)]
        pub enum RegistrationKind { $($kind = $kind_tag),+ }

        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u32)]
        pub enum BindingOperation { $($($op = $op_tag),+),+ }

        impl RegistrationKind {
            pub const ALL: &[Self] = &[$(Self::$kind),+];

            pub fn operations(self) -> &'static [BindingOperation] {
                match self {
                    $(Self::$kind => &[$(BindingOperation::$op),+]),+
                }
            }
        }

        impl BindingOperation {
            pub fn kind(self) -> RegistrationKind {
                match self {
                    $($(Self::$op)|+ => RegistrationKind::$kind),+
                }
            }

            fn from_word(word: u32) -> Option<Self> {
                match word {
                    $($($op_tag => Some(Self::$op),)+)+
                    _ => None,
                }
            }
        }
    };
}

registration_kinds! {
    Compute = 0 { Compute = 0 },
    Granted = 1 { Granted = 1 },
    Transact = 2 {
        TransactLocal = 2, TransactServe = 5, TransactResume = 6,
        TransactTrigger = 7, TransactAttempt = 8
    },
    Query = 3 { Query = 3 },
    FencedAttempt = 4 { FencedAttempt = 4 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindingCandidate {
    pub identity: ContentHash,
    pub signature: ContentHash,
    pub operation: BindingOperation,
    pub capture_type: ContentHash,
    pub waits: bool,
    /// The closed capture can be copied bitwise and has no destructor.
    pub plain: bool,
    pub adapter: u32,
    pub size: u32,
    pub align: u32,
}

/// The native contract of an activation's result. The reader holds the table as
/// `size` bytes at `align` and reaches it only through these functions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindingTable {
    /// `fact(table, row, field) -> u64`.
    pub fact: u32,
    /// `key(table, row, at) -> u64`: up to eight key bytes, little-endian.
    pub key: u32,
    /// `release(take table)`.
    pub release: u32,
    /// Checked schema commitment for a serving installation.
    pub schema: Option<ContentHash>,
    pub size: u32,
    pub align: u32,
}

impl Image {
    /// Write the directory once the linker has assigned final text offsets.
    pub fn append_bindings(
        &mut self,
        candidates: &mut [BindingCandidate],
        table: BindingTable,
    ) -> Result<(), &'static str> {
        let count = u32::try_from(candidates.len()).map_err(|_| "too many binding candidates")?;
        candidates.sort_unstable_by_key(|row| row.identity);
        if candidates
            .windows(2)
            .any(|pair| pair[0].identity == pair[1].identity)
        {
            return Err("duplicate binding candidate");
        }
        for row in candidates {
            self.data.extend_from_slice(&row.identity.0);
            self.data.extend_from_slice(&row.signature.0);
            self.data.extend_from_slice(&row.capture_type.0);
            for word in [
                row.operation as u32,
                row.adapter,
                row.size,
                row.align,
                u32::from(row.waits) | (u32::from(row.plain) << 1),
            ] {
                self.data.extend_from_slice(&word.to_le_bytes());
            }
        }
        if let Some(schema) = table.schema {
            self.data.extend_from_slice(&schema.0);
        }
        for word in [
            table.fact,
            table.key,
            table.release,
            table.size,
            table.align,
            u32::from(table.schema.is_some()),
            count,
        ] {
            self.data.extend_from_slice(&word.to_le_bytes());
        }
        Ok(())
    }
}

impl Module<'_> {
    /// The closed instance a pack host selects to assemble and install this Place.
    /// Callable and program roots have no registration authority.
    pub fn registration(&self) -> Result<Option<super::Descriptor<'_>>, Malformed> {
        self.private_descriptor(crate::EntryRole::Activation)
    }

    /// The package's checked serving entry, available only to its launch endpoint.
    pub fn serving_factory(&self) -> Result<Option<super::Descriptor<'_>>, Malformed> {
        self.private_descriptor(crate::EntryRole::ServingFactory)
    }

    fn private_descriptor(
        &self,
        role: crate::EntryRole,
    ) -> Result<Option<super::Descriptor<'_>>, Malformed> {
        let Some(entry) = self.entries().find(|entry| entry.role == role) else {
            return Ok(None);
        };
        self.descriptor(&entry)?
            .map(Some)
            .ok_or(Malformed::Bindings)
    }

    /// A compiler-generated private activation function identifies a Place image.
    /// Ordinary modules may end in arbitrary literal bytes.
    pub fn binding_candidates(
        &self,
    ) -> Result<Option<impl ExactSizeIterator<Item = BindingCandidate> + '_>, Malformed> {
        Ok(self.bindings()?.map(|(_, rows)| rows))
    }

    /// The activation result's native contract.
    pub fn binding_table(&self) -> Result<Option<BindingTable>, Malformed> {
        Ok(self.bindings()?.map(|(table, _)| table))
    }

    #[allow(clippy::type_complexity)]
    fn bindings(
        &self,
    ) -> Result<
        Option<(
            BindingTable,
            impl ExactSizeIterator<Item = BindingCandidate> + '_,
        )>,
        Malformed,
    > {
        let mut activators = self
            .spans()
            .enumerate()
            .filter(|(i, _)| self.name(*i) == ACTIVATOR);
        let registration = self
            .entries()
            .find(|e| e.role == crate::EntryRole::Activation);
        let Some(_) = activators.next() else {
            return if registration.is_some() {
                Err(Malformed::Bindings)
            } else {
                Ok(None)
            };
        };
        if registration.is_none() || activators.next().is_some() {
            return Err(Malformed::Bindings);
        }
        let end = self
            .data()
            .len()
            .checked_sub(FOOTER)
            .ok_or(Malformed::Bindings)?;
        let footer = |i: usize| {
            u32::from_le_bytes(
                self.data()[end + 4 * i..end + 4 * i + 4]
                    .try_into()
                    .unwrap(),
            )
        };
        let (records_end, schema) = match footer(5) {
            0 => (end, None),
            1 => {
                let at = end.checked_sub(SCHEMA).ok_or(Malformed::Bindings)?;
                (
                    at,
                    Some(ContentHash(self.data()[at..end].try_into().unwrap())),
                )
            }
            _ => return Err(Malformed::Bindings),
        };
        let table = BindingTable {
            schema,
            fact: footer(0),
            key: footer(1),
            release: footer(2),
            size: footer(3),
            align: footer(4),
        };
        let count = footer(6) as usize;
        let width = count.checked_mul(WIDTH).ok_or(Malformed::Bindings)?;
        let start = records_end.checked_sub(width).ok_or(Malformed::Bindings)?;
        if start < self.literals().start
            || self
                .data_fixups()
                .any(|f| u64::from(f.site) + 8 > start as u64)
        {
            return Err(Malformed::Bindings);
        }
        let text_start = |offset: u32| {
            self.sections[6]
                .as_chunks::<SPAN>()
                .0
                .binary_search_by_key(&offset, |s| u32::from_le_bytes(s[..4].try_into().unwrap()))
                .is_ok()
        };
        let records = self.data()[start..records_end].chunks_exact(WIDTH);
        let mut previous = None;
        for record in records.clone() {
            let row = decode(record).ok_or(Malformed::Bindings)?;
            if previous.is_some_and(|p| p >= row.identity)
                || !text_start(row.adapter)
                || !row.align.is_power_of_two()
                || !row.size.is_multiple_of(row.align)
            {
                return Err(Malformed::Bindings);
            }
            previous = Some(row.identity);
        }
        if ![table.fact, table.key, table.release]
            .into_iter()
            .all(text_start)
            || !table.align.is_power_of_two()
            || table.size == 0
            || !table.size.is_multiple_of(table.align)
        {
            return Err(Malformed::Bindings);
        }
        Ok(Some((
            table,
            records.map(|r| decode(r).expect("validated binding record")),
        )))
    }
}

fn decode(record: &[u8]) -> Option<BindingCandidate> {
    let hash = |at| ContentHash(record[at..at + 32].try_into().unwrap());
    let word = |at| u32::from_le_bytes(record[at..at + 4].try_into().unwrap());
    let flags = word(112);
    if flags & !3 != 0 {
        return None;
    }
    Some(BindingCandidate {
        identity: hash(0),
        signature: hash(32),
        capture_type: hash(64),
        operation: BindingOperation::from_word(word(96))?,
        adapter: word(100),
        size: word(104),
        align: word(108),
        waits: flags & 1 != 0,
        plain: flags & 2 != 0,
    })
}
