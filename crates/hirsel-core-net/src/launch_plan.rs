//! The grants one admitted launch gives its entry.
//!
//! The driver derives one plan from a checked recipe and the entry's startup
//! parameters. The link step writes an executable's launch record from it, and
//! a host that serves the same recipe in its own process builds the grants from
//! the same value.

use crate::{CredGrant, EnvPatterns, GrantRule, RuleView, SecretGrant};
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

/// A Net grant's launch rows: Unix roots first, then the rules in order. Each
/// text row's view points into the text returned beside it.
pub fn launch_rule_rows(
    rules: &[GrantRule],
    roots: &BTreeMap<String, String>,
) -> Vec<(RuleView, Option<String>)> {
    let roots = roots.iter().map(|(label, path)| {
        let text = [label.as_str(), path.as_str()].concat();
        (RuleView::unix_root(label.len(), &text), Some(text))
    });
    let rules = rules.iter().map(|rule| match rule {
        GrantRule::Address(address) => (RuleView::address(*address), None),
        GrantRule::Tls(rule) => {
            let patterns = rule.pattern_text();
            (RuleView::tls(rule, &patterns), Some(patterns))
        }
        GrantRule::TlsClient(rule) => {
            let patterns = rule.pattern_text();
            (RuleView::tls_client(rule, &patterns), Some(patterns))
        }
        GrantRule::Resolve(rule) => {
            let patterns = rule.pattern_text();
            (RuleView::resolve(&patterns), Some(patterns))
        }
        GrantRule::Unix(rule) => {
            let (label, path) = rule
                .endpoint()
                .expect("launch rule has a concrete endpoint");
            let text = [label, path].concat();
            (RuleView::unix(rule, &text), Some(text))
        }
    });
    roots.chain(rules).collect()
}
