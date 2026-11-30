//! The grants one admitted launch gives its entry.
//!
//! The driver derives one plan from a checked recipe and the entry's startup
//! parameters. The link step writes an executable's launch record from it, and
//! a host that serves the same recipe in its own process builds the grants from
//! the same value.

use crate::{CredGrant, EnvPatterns, GrantRule, SecretGrant};
use std::collections::BTreeMap;

/// One entry parameter: its grant kind and its ordinal among that kind.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct LaunchParameter {
    pub kind: u8,
    pub index: u64,
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaunchPlan {
    /// The entry's parameters in declaration order.
    pub parameters: Vec<LaunchParameter>,
    /// One designation per Dir parameter, in Dir order.
    pub directories: Vec<String>,
    /// Bit k grants kind k. A Dir is granted by its designation and Args always exists.
    pub grant_mask: u64,
    pub net_rules: Vec<GrantRule>,
    pub unix_roots: BTreeMap<String, String>,
    pub env_patterns: Option<EnvPatterns>,
    /// One row per Secret parameter, in Secret order. `None` is an unbound parameter.
    pub secret_grants: Vec<Option<SecretGrant>>,
    /// One row per Cred parameter, in Cred order. `None` is an unbound parameter.
    pub cred_grants: Vec<Option<CredGrant>>,
    /// One pool designation per Loader parameter, in Loader order.
    pub loader_pools: Vec<String>,
    pub root_limit: u64,
    pub place_allowance: Option<u64>,
    pub target: String,
}
