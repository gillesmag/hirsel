//! Assemble, lower and describe closed compute modules. The embedding driver
//! checks sources, proves authority and supplies the host tool inputs.
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::Identity;
use hirsel_sdk::Schema;
use std::collections::BTreeSet;
use std::io;

mod attribution;
pub mod descriptor;
pub mod frame;
mod link;
pub mod operations;

pub use attribution::RetainedSymbol;
pub use link::{
    ComputeKit, ComputeProfile, EngineDepth, LINK_PROFILE, LinkTools, ModuleBuild, ModuleLink,
    ObjectCache, Observe, Units, has_f, link, link_module,
};

#[cfg(test)]
hirsel_guard::install!();

/// What an export does with the artifact's state, read from its signature.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Call,
    Open,
    Step,
    View,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ComputeExport {
    pub definition: DefPath,
    pub key: hirsel_sdk::ExportKey,
    pub role: Role,
    /// The parameters that cross the boundary: a step or view omits its state.
    pub parameters: Vec<Schema>,
    pub parameter_names: Vec<String>,
    pub modes: Vec<hirsel_core_front::Mode>,
    /// What crosses back. An open returns `()` or `Result[(), E]`.
    pub result: Schema,
    pub codecs: BTreeSet<Identity>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct ComputeIndirect {
    pub caller: ContentHash,
    pub instruction: usize,
    pub targets: BTreeSet<ContentHash>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ComputeDescriptor {
    pub abi: u32,
    pub target: String,
    pub layout: String,
    pub features: Vec<String>,
    pub compiler: ContentHash,
    /// The type whose value stays in the instance between calls.
    pub state: Option<DefPath>,
    /// An entry ID is its index in this canonical identity order.
    pub exports: Vec<ComputeExport>,
    pub indirect: Vec<ComputeIndirect>,
    /// Content hashes of retained functions, codec bodies and computed initializers.
    pub bodies: Vec<(Identity, ContentHash)>,
}

impl ComputeDescriptor {
    pub fn hash(&self) -> io::Result<ContentHash> {
        hirsel_core_ids::encoding::key("hirsel.compute.admission.v2", self)
    }
}
