//! Admission error types, limit context, and streaming body summaries/sources.
use super::{ObjectKey, check_hash, object_error, read_stored_object, read_verified};
use crate::code_store::{CodeStore, Object, ObjectKind};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::decode::{Debit, DecodeError, DecodeLimit};
use hirsel_core_ir::normal::{DecodedBody, Slot};
use hirsel_core_ir::release_recipe::ObjectRef;
use hirsel_core_ir::{FuncId, Identity};
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Limit {
    RecipeBytes,
    ClosureObjects,
    ObjectBytes,
    StagingBytes,
    DecodeBytes,
    Members,
    Edges,
    Nesting,
    Outstanding,
    Deadline,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LimitContext {
    pub recipe: Option<ContentHash>,
    pub object_kind: Option<ObjectKind>,
    pub hash: Option<ContentHash>,
    pub used: Option<u64>,
    pub limit: Option<u64>,
}

#[derive(Debug)]
pub enum AdmissionError {
    Hash(ContentHash),
    Missing(ContentHash),
    Extra(ContentHash),
    Unsolicited(ObjectKey),
    Malformed(&'static str),
    Binding(&'static str),
    Conflict(Box<Identity>),
    Unsupported(&'static str),
    Limit(Limit, Box<LimitContext>),
    Disconnected,
    InvalidCoreIr(String),
    Refused(String),
    RecordingForeign(String),
    Io(io::Error),
}

impl AdmissionError {
    pub fn limit(kind: Limit) -> Self {
        Self::Limit(kind, Box::default())
    }

    pub fn limit_with(kind: Limit, ctx: LimitContext) -> Self {
        Self::Limit(kind, Box::new(ctx))
    }

    pub fn limit_kind(&self) -> Option<Limit> {
        match self {
            Self::Limit(kind, _) => Some(*kind),
            _ => None,
        }
    }

    pub(crate) fn with_limit_context(
        self,
        recipe: Option<ContentHash>,
        object_kind: Option<ObjectKind>,
        hash: Option<ContentHash>,
    ) -> Self {
        match self {
            Self::Limit(kind, mut ctx) => {
                if ctx.recipe.is_none() {
                    ctx.recipe = recipe;
                }
                if ctx.object_kind.is_none() {
                    ctx.object_kind = object_kind;
                }
                if ctx.hash.is_none() {
                    ctx.hash = hash;
                }
                Self::Limit(kind, ctx)
            }
            other => other,
        }
    }
}

impl fmt::Display for AdmissionError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hash(hash) => write!(out, "Hash({hash})"),
            Self::Missing(hash) => write!(out, "Missing({hash})"),
            Self::Extra(hash) => write!(out, "Extra({hash})"),
            Self::Unsolicited(key) => {
                write!(out, "Unsolicited({:?} {})", key.kind, key.hash)
            }
            Self::Malformed(reason) => write!(out, "Malformed({reason})"),
            Self::Binding(reason) => write!(out, "Binding({reason})"),
            Self::Conflict(identity) => write!(out, "Conflict({identity:?})"),
            Self::Unsupported(reason) => write!(out, "Unsupported({reason})"),
            Self::Limit(limit, ctx) => {
                write!(out, "Limit({limit:?}")?;
                if let Some(recipe) = ctx.recipe {
                    write!(out, ", recipe={recipe}")?;
                }
                if let Some(kind) = ctx.object_kind {
                    write!(out, ", object_kind={kind:?}")?;
                }
                if let Some(hash) = ctx.hash {
                    write!(out, ", hash={hash}")?;
                }
                if let Some(used) = ctx.used {
                    write!(out, ", used={used}")?;
                }
                if let Some(cap) = ctx.limit {
                    write!(out, ", limit={cap}")?;
                }
                out.write_str(")")
            }
            Self::Disconnected => out.write_str("admission peer disconnected"),
            Self::InvalidCoreIr(reason) => write!(out, "InvalidCoreIr({reason})"),
            Self::Refused(reason) | Self::RecordingForeign(reason) => out.write_str(reason),
            Self::Io(error) => error.fmt(out),
        }
    }
}

impl std::error::Error for AdmissionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<DecodeError> for AdmissionError {
    fn from(error: DecodeError) -> Self {
        match error {
            DecodeError::Malformed(reason) => Self::Malformed(reason),
            DecodeError::Unsupported(reason) => Self::Unsupported(reason),
            DecodeError::Limit(limit) => {
                let (kind, used, cap) = match limit {
                    DecodeLimit::Bytes { used, limit } => {
                        (Limit::DecodeBytes, Some(used), Some(limit))
                    }
                    DecodeLimit::Members { used, limit } => {
                        (Limit::Members, Some(used), Some(limit))
                    }
                    DecodeLimit::Slots { used, limit } => (Limit::Edges, Some(used), Some(limit)),
                    DecodeLimit::Depth { used, limit } => (Limit::Nesting, Some(used), Some(limit)),
                    DecodeLimit::Deadline => (Limit::Deadline, None, None),
                };
                Self::limit_with(
                    kind,
                    LimitContext {
                        used,
                        limit: cap,
                        ..LimitContext::default()
                    },
                )
            }
        }
    }
}

impl From<hirsel_core_ir::wf::Error> for AdmissionError {
    fn from(error: hirsel_core_ir::wf::Error) -> Self {
        match error {
            hirsel_core_ir::wf::Error::Invalid(reason) => Self::InvalidCoreIr(reason),
            hirsel_core_ir::wf::Error::Limit(limit) => Self::from(DecodeError::Limit(limit)),
        }
    }
}

impl From<io::Error> for AdmissionError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Self::limit(Limit::Deadline),
            io::ErrorKind::UnexpectedEof
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset => Self::Disconnected,
            _ => Self::Io(error),
        }
    }
}

#[derive(Clone)]
pub(crate) struct SlotContract {
    pub(crate) identity: Identity,
    pub(crate) signature: Option<ContentHash>,
    pub(crate) func: Option<FuncId>,
}

impl SlotContract {
    pub(crate) fn read_all(
        decoded: &mut DecodedBody,
        budget: &Debit<'_>,
    ) -> Result<Vec<Self>, DecodeError> {
        let mut slots = Vec::new();
        budget.reserve(&mut slots, decoded.slots.len())?;
        for index in 0..decoded.slots.len() {
            let identity = decoded.slot_identity(index, budget)?;
            let (signature, func) = match decoded.slots[index] {
                Slot::External(function) => {
                    (Some(decoded.signature(function, budget)?), Some(function))
                }
                Slot::Builtin(_) => (None, None),
            };
            slots.push(SlotContract {
                identity,
                signature,
                func,
            });
        }
        Ok(slots)
    }
}

/// Compact verified metadata for one recipe body; decoded `Module` and `Annex`
/// payloads are dropped immediately after per-body streaming verification.
#[derive(Clone)]
pub(super) struct BodySummary {
    pub(super) identity: Identity,
    pub(super) signature: ContentHash,
    pub(super) slots: Vec<SlotContract>,
    pub(super) constant_slots: Vec<hirsel_core_ids::DefPath>,
    pub(super) pack_export: bool,
    pub(super) function_count: usize,
    pub(super) has_entry_params: bool,
    pub(super) has_error_desc: bool,
    pub(super) export_decl: Option<hirsel_core_ir::normal::ExportDeclaration>,
    pub(super) values: Vec<Arc<hirsel_core_ir::StaticValue>>,
}

pub(crate) enum BodySource {
    Store(CodeStore),
    Bundle(BTreeMap<ObjectKey, Arc<[u8]>>),
    Reservation {
        store: CodeStore,
        prepared: Option<CodeStore>,
        staged: BTreeMap<ObjectKey, PathBuf>,
    },
    None,
}

impl BodySource {
    pub(crate) fn read_verified(
        &self,
        kind: ObjectKind,
        object: &ObjectRef,
    ) -> Result<Vec<u8>, AdmissionError> {
        let key = ObjectKey {
            kind,
            hash: object.hash,
        };
        match self {
            Self::Store(store) => read_stored_object(store, kind, object, &Debit::unlimited()),
            Self::Bundle(entries) => {
                let bytes = entries
                    .get(&key)
                    .ok_or(AdmissionError::Missing(object.hash))?;
                if bytes.len() as u64 != object.len {
                    return Err(AdmissionError::Hash(object.hash));
                }
                check_hash(kind.hash(bytes), object.hash)?;
                Ok(bytes.to_vec())
            }
            Self::Reservation {
                store,
                prepared,
                staged,
            } => {
                if let Some(path) = staged.get(&key)
                    && let Ok(file) = std::fs::File::open(path)
                {
                    let file = Object::file(file).map_err(|e| object_error(object.hash, e))?;
                    read_verified(file, kind, object, &Debit::unlimited())
                } else if let Ok(file) = store.open(kind, object.hash) {
                    read_verified(file, kind, object, &Debit::unlimited())
                } else if let Some(prepared) = prepared
                    && let Ok(file) = prepared.open(kind, object.hash)
                {
                    read_verified(file, kind, object, &Debit::unlimited())
                } else {
                    Err(AdmissionError::Missing(object.hash))
                }
            }
            Self::None => Err(AdmissionError::Missing(object.hash)),
        }
    }
}

pub(super) fn bind_module_constants(
    module: &mut hirsel_core_ir::Module,
    values: &[(hirsel_core_ids::DefPath, Arc<hirsel_core_ir::StaticValue>)],
) {
    for (path, value) in values {
        for row in 0..module.statics.len() {
            let hirsel_core_ir::Static::Computed { ty, constant } = &module.statics[row] else {
                continue;
            };
            if constant != path {
                continue;
            }
            module.statics[row] =
                hirsel_core_ir::static_data::bound_static(ty, value.as_ref().clone());
        }
    }
}
