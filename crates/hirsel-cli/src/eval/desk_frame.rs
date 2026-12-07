//! Rust `std.codec` wire types matching `core/programs/store/desk_frame.hirsel`.
use hirsel_client::codec::{CodecError, Reader, Wire, Writer};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KeyBound {
    Unbounded,
    Included(Vec<u8>),
    Excluded(Vec<u8>),
}

impl Wire for KeyBound {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        match r.count()? {
            0 => Ok(Self::Unbounded),
            1 => Ok(Self::Included(Vec::<u8>::read(r)?)),
            2 => Ok(Self::Excluded(Vec::<u8>::read(r)?)),
            _ => Err(CodecError::InvalidTag),
        }
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        match self {
            Self::Unbounded => {
                w.tag(0);
                Ok(())
            }
            Self::Included(b) => {
                w.tag(1);
                b.write(w)
            }
            Self::Excluded(b) => {
                w.tag(2);
                b.write(w)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PageLimits {
    pub(crate) rows: u64,
    pub(crate) byte_limit: u64,
}

impl Wire for PageLimits {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        Ok(Self {
            rows: u64::read(r)?,
            byte_limit: u64::read(r)?,
        })
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        self.rows.write(w)?;
        self.byte_limit.write(w)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeskRequest {
    Catalog,
    Get {
        source: String,
        keys: Vec<Vec<u8>>,
    },
    Page {
        source: String,
        lo: KeyBound,
        hi: KeyBound,
        limits: PageLimits,
        resume: Option<Vec<u8>>,
    },
    Count {
        source: String,
        lo: KeyBound,
        hi: KeyBound,
    },
    ChangesPage {
        source: String,
        lo: KeyBound,
        hi: KeyBound,
        limits: PageLimits,
    },
    Stats,
}

impl Wire for DeskRequest {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        match r.count()? {
            0 => Ok(Self::Catalog),
            1 => Ok(Self::Get {
                source: String::read(r)?,
                keys: Vec::<Vec<u8>>::read(r)?,
            }),
            2 => Ok(Self::Page {
                source: String::read(r)?,
                lo: KeyBound::read(r)?,
                hi: KeyBound::read(r)?,
                limits: PageLimits::read(r)?,
                resume: Option::<Vec<u8>>::read(r)?,
            }),
            3 => Ok(Self::Count {
                source: String::read(r)?,
                lo: KeyBound::read(r)?,
                hi: KeyBound::read(r)?,
            }),
            4 => Ok(Self::ChangesPage {
                source: String::read(r)?,
                lo: KeyBound::read(r)?,
                hi: KeyBound::read(r)?,
                limits: PageLimits::read(r)?,
            }),
            5 => Ok(Self::Stats),
            _ => Err(CodecError::InvalidTag),
        }
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        match self {
            Self::Catalog => {
                w.tag(0);
                Ok(())
            }
            Self::Get { source, keys } => {
                w.tag(1);
                source.write(w)?;
                keys.write(w)
            }
            Self::Page {
                source,
                lo,
                hi,
                limits,
                resume,
            } => {
                w.tag(2);
                source.write(w)?;
                lo.write(w)?;
                hi.write(w)?;
                limits.write(w)?;
                resume.write(w)
            }
            Self::Count { source, lo, hi } => {
                w.tag(3);
                source.write(w)?;
                lo.write(w)?;
                hi.write(w)
            }
            Self::ChangesPage {
                source,
                lo,
                hi,
                limits,
            } => {
                w.tag(4);
                source.write(w)?;
                lo.write(w)?;
                hi.write(w)?;
                limits.write(w)
            }
            Self::Stats => {
                w.tag(5);
                Ok(())
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Form {
    Table,
    SeqTable,
    ManyIndex,
    UniqueIndex,
    Aggregate,
    Cell,
    Log,
    Blobs,
}

impl Wire for Form {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        match r.count()? {
            0 => Ok(Self::Table),
            1 => Ok(Self::SeqTable),
            2 => Ok(Self::ManyIndex),
            3 => Ok(Self::UniqueIndex),
            4 => Ok(Self::Aggregate),
            5 => Ok(Self::Cell),
            6 => Ok(Self::Log),
            7 => Ok(Self::Blobs),
            _ => Err(CodecError::InvalidTag),
        }
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        w.tag(match self {
            Self::Table => 0,
            Self::SeqTable => 1,
            Self::ManyIndex => 2,
            Self::UniqueIndex => 3,
            Self::Aggregate => 4,
            Self::Cell => 5,
            Self::Log => 6,
            Self::Blobs => 7,
        });
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Public,
    Backfilling,
    Failed,
}

impl Wire for State {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        match r.count()? {
            0 => Ok(Self::Public),
            1 => Ok(Self::Backfilling),
            2 => Ok(Self::Failed),
            _ => Err(CodecError::InvalidTag),
        }
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        w.tag(match self {
            Self::Public => 0,
            Self::Backfilling => 1,
            Self::Failed => 2,
        });
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ValueSchema {
    pub(crate) number: u16,
    pub(crate) fingerprint: u64,
    pub(crate) schema: Vec<u8>,
}

impl Wire for ValueSchema {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        Ok(Self {
            number: u16::read(r)?,
            fingerprint: u64::read(r)?,
            schema: Vec::<u8>::read(r)?,
        })
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        self.number.write(w)?;
        self.fingerprint.write(w)?;
        self.schema.write(w)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Collection {
    pub(crate) name: String,
    pub(crate) table: String,
    pub(crate) form: Form,
    pub(crate) state: State,
    pub(crate) revision: Vec<u8>,
    pub(crate) key: Vec<u8>,
    pub(crate) values: Vec<ValueSchema>,
    pub(crate) rows: u64,
    pub(crate) charge: u64,
    pub(crate) tiered: bool,
}

impl Wire for Collection {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        Ok(Self {
            name: String::read(r)?,
            table: String::read(r)?,
            form: Form::read(r)?,
            state: State::read(r)?,
            revision: Vec::<u8>::read(r)?,
            key: Vec::<u8>::read(r)?,
            values: Vec::<ValueSchema>::read(r)?,
            rows: u64::read(r)?,
            charge: u64::read(r)?,
            tiered: bool::read(r)?,
        })
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        self.name.write(w)?;
        self.table.write(w)?;
        self.form.write(w)?;
        self.state.write(w)?;
        self.revision.write(w)?;
        self.key.write(w)?;
        self.values.write(w)?;
        self.rows.write(w)?;
        self.charge.write(w)?;
        self.tiered.write(w)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    pub(crate) store_hi: u64,
    pub(crate) store_lo: u64,
    pub(crate) head: u64,
}

impl Wire for Identity {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        Ok(Self {
            store_hi: u64::read(r)?,
            store_lo: u64::read(r)?,
            head: u64::read(r)?,
        })
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        self.store_hi.write(w)?;
        self.store_lo.write(w)?;
        self.head.write(w)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) key: Vec<u8>,
    pub(crate) value: Vec<u8>,
}

impl Wire for Row {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        Ok(Self {
            key: Vec::<u8>::read(r)?,
            value: Vec::<u8>::read(r)?,
        })
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        self.key.write(w)?;
        self.value.write(w)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Upserted(Vec<u8>, Vec<u8>),
    Deleted(Vec<u8>),
    Trimmed(Vec<u8>, Vec<u8>),
}

impl Wire for Change {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        match r.count()? {
            0 => Ok(Self::Upserted(Vec::<u8>::read(r)?, Vec::<u8>::read(r)?)),
            1 => Ok(Self::Deleted(Vec::<u8>::read(r)?)),
            2 => Ok(Self::Trimmed(Vec::<u8>::read(r)?, Vec::<u8>::read(r)?)),
            _ => Err(CodecError::InvalidTag),
        }
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        match self {
            Self::Upserted(k, v) => {
                w.tag(0);
                k.write(w)?;
                v.write(w)
            }
            Self::Deleted(k) => {
                w.tag(1);
                k.write(w)
            }
            Self::Trimmed(lo, hi) => {
                w.tag(2);
                lo.write(w)?;
                hi.write(w)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CollectionStats {
    pub(crate) name: String,
    pub(crate) form: Form,
    pub(crate) state: State,
    pub(crate) revision: Vec<u8>,
    pub(crate) rows: u64,
    pub(crate) charge: u64,
    pub(crate) tiered: bool,
}

impl Wire for CollectionStats {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        Ok(Self {
            name: String::read(r)?,
            form: Form::read(r)?,
            state: State::read(r)?,
            revision: Vec::<u8>::read(r)?,
            rows: u64::read(r)?,
            charge: u64::read(r)?,
            tiered: bool::read(r)?,
        })
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        self.name.write(w)?;
        self.form.write(w)?;
        self.state.write(w)?;
        self.revision.write(w)?;
        self.rows.write(w)?;
        self.charge.write(w)?;
        self.tiered.write(w)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Unknown(String),
    Limits,
    Malformed,
    Store(String),
    Reserved(String),
    Denied,
    Busy,
    SnapshotExpired,
}

impl Wire for Refusal {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        match r.count()? {
            0 => Ok(Self::Unknown(String::read(r)?)),
            1 => Ok(Self::Limits),
            2 => Ok(Self::Malformed),
            3 => Ok(Self::Store(String::read(r)?)),
            4 => Ok(Self::Reserved(String::read(r)?)),
            5 => Ok(Self::Denied),
            6 => Ok(Self::Busy),
            7 => Ok(Self::SnapshotExpired),
            _ => Err(CodecError::InvalidTag),
        }
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        match self {
            Self::Unknown(s) => {
                w.tag(0);
                s.write(w)
            }
            Self::Limits => {
                w.tag(1);
                Ok(())
            }
            Self::Malformed => {
                w.tag(2);
                Ok(())
            }
            Self::Store(s) => {
                w.tag(3);
                s.write(w)
            }
            Self::Reserved(s) => {
                w.tag(4);
                s.write(w)
            }
            Self::Denied => {
                w.tag(5);
                Ok(())
            }
            Self::Busy => {
                w.tag(6);
                Ok(())
            }
            Self::SnapshotExpired => {
                w.tag(7);
                Ok(())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeskReply {
    Cataloged(Identity, Vec<Collection>),
    Got(Vec<Option<Vec<u8>>>),
    Paged {
        rows: Vec<Row>,
        next: Option<Vec<u8>>,
    },
    Counted(u64),
    Changed {
        changes: Vec<Change>,
        next: Option<Vec<u8>>,
    },
    Sized(Identity, Vec<CollectionStats>, Vec<String>),
    Refused(Refusal),
}

impl Wire for DeskReply {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        match r.count()? {
            0 => Ok(Self::Cataloged(
                Identity::read(r)?,
                Vec::<Collection>::read(r)?,
            )),
            1 => Ok(Self::Got(Vec::<Option<Vec<u8>>>::read(r)?)),
            2 => Ok(Self::Paged {
                rows: Vec::<Row>::read(r)?,
                next: Option::<Vec<u8>>::read(r)?,
            }),
            3 => Ok(Self::Counted(u64::read(r)?)),
            4 => Ok(Self::Changed {
                changes: Vec::<Change>::read(r)?,
                next: Option::<Vec<u8>>::read(r)?,
            }),
            5 => Ok(Self::Sized(
                Identity::read(r)?,
                Vec::<CollectionStats>::read(r)?,
                Vec::<String>::read(r)?,
            )),
            6 => Ok(Self::Refused(Refusal::read(r)?)),
            _ => Err(CodecError::InvalidTag),
        }
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        match self {
            Self::Cataloged(id, cols) => {
                w.tag(0);
                id.write(w)?;
                cols.write(w)
            }
            Self::Got(vals) => {
                w.tag(1);
                vals.write(w)
            }
            Self::Paged { rows, next } => {
                w.tag(2);
                rows.write(w)?;
                next.write(w)
            }
            Self::Counted(n) => {
                w.tag(3);
                n.write(w)
            }
            Self::Changed { changes, next } => {
                w.tag(4);
                changes.write(w)?;
                next.write(w)
            }
            Self::Sized(id, stats, lines) => {
                w.tag(5);
                id.write(w)?;
                stats.write(w)?;
                lines.write(w)
            }
            Self::Refused(r) => {
                w.tag(6);
                r.write(w)
            }
        }
    }
}

/// Speculative write frame sent from `desk.write_frame` into `DeskHost`'s CoW
/// `--what-if` overlay (never forwarded to the live Store).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeskWriteOp {
    Put {
        source: String,
        key: Vec<u8>,
        value: Vec<u8>,
    },
    Delete {
        source: String,
        key: Vec<u8>,
    },
}

impl Wire for DeskWriteOp {
    fn read(r: &mut Reader<'_>) -> Result<Self, CodecError> {
        match r.count()? {
            0 => Ok(Self::Put {
                source: String::read(r)?,
                key: Vec::<u8>::read(r)?,
                value: Vec::<u8>::read(r)?,
            }),
            1 => Ok(Self::Delete {
                source: String::read(r)?,
                key: Vec::<u8>::read(r)?,
            }),
            _ => Err(CodecError::InvalidTag),
        }
    }

    fn write(&self, w: &mut Writer) -> Result<(), CodecError> {
        match self {
            Self::Put { source, key, value } => {
                w.tag(0);
                source.write(w)?;
                key.write(w)?;
                value.write(w)
            }
            Self::Delete { source, key } => {
                w.tag(1);
                source.write(w)?;
                key.write(w)
            }
        }
    }
}
