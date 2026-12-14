use crate::reach::Definitions;
use crate::store::Bare;
use hirsel_core_ids::ContentHash;
use serde::{Deserialize, Serialize};

/// A Cranelift development instance's record, under its instance key
/// (`hirsel.core-instance.v2` over the environment, the instance's identity
/// and its template body record's address, or none for glue). Every field a
/// hit reads is a function of the key: the object and its debug rows are the
/// emission of the materialised module, and `children`, `items` and
/// `closures` are read from that module (`hirsel_core_materialize::children`
/// and `Module::items`).
#[derive(Serialize, Deserialize)]
pub struct Instance {
    pub schema: u32,
    pub identity: hirsel_core_ir::Identity,
    pub own: Option<ContentHash>,
    /// The module's PROG-10 body hash, which a hit's revision reads.
    pub body: ContentHash,
    pub pass: std::sync::Arc<crate::pass_facts::PassFacts>,
    /// The digest of the encoded environment the key was made with.
    pub env: ContentHash,
    pub object: Bare,
    pub debug: Option<Bare>,
    pub definitions: Definitions,
    /// The instances the module calls outside itself, sorted and deduplicated.
    pub children: Vec<hirsel_core_ir::Identity>,
    /// Exact PROG-10 slot order, including symbolic builtins.
    pub slots: Vec<hirsel_core_ir::Identity>,
    pub signatures: crate::instances::CodeSignatures,
    pub adapters: Vec<crate::instances::Adapter>,
    /// The instances the module describes (`revision::described`).
    pub described: Vec<hirsel_core_ir::Identity>,
    pub items: Vec<hirsel_core_ids::DefPath>,
    /// Every closure a child's arguments name, deduplicated, by hash.
    pub closures: Vec<std::sync::Arc<hirsel_core_ir::Closure>>,
}
pub(crate) const INSTANCE_SCHEMA: u32 = 11;
