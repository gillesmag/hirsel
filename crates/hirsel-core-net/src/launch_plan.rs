//! The grants one admitted launch gives its entry.
//!
//! The driver derives one plan from a checked recipe and the entry's startup
//! parameters. The link step writes an executable's launch record from it, and
//! a host that serves the same recipe in its own process builds the grants from
//! the same value.

use crate::{CredGrant, EnvPatterns, GrantRule, RuleView, SecretGrant};
use hirsel_core_ids::launch::GrantKind;
use std::collections::BTreeMap;

/// The capability kinds granted by a boolean presence bit in `OsConfig.grant_mask`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize)]
pub enum MaskedGrant {
    Net,
    Clock,
    Random,
    Stdout,
    Stderr,
    Stdin,
    Env,
    Process,
    Tasks,
    Compiler,
    Telemetry,
    Handover,
}

impl MaskedGrant {
    pub const fn from_kind(kind: GrantKind) -> Option<Self> {
        match kind {
            GrantKind::Net => Some(Self::Net),
            GrantKind::Clock => Some(Self::Clock),
            GrantKind::Random => Some(Self::Random),
            GrantKind::Stdout => Some(Self::Stdout),
            GrantKind::Stderr => Some(Self::Stderr),
            GrantKind::Stdin => Some(Self::Stdin),
            GrantKind::Env => Some(Self::Env),
            GrantKind::Process => Some(Self::Process),
            GrantKind::Tasks => Some(Self::Tasks),
            GrantKind::Compiler => Some(Self::Compiler),
            GrantKind::Handover => Some(Self::Handover),
            GrantKind::Telemetry => Some(Self::Telemetry),
            GrantKind::Dir
            | GrantKind::Args
            | GrantKind::Secret
            | GrantKind::Foreign
            | GrantKind::Exec
            | GrantKind::Cred
            | GrantKind::Loader
            | GrantKind::Hub
            | GrantKind::ChildCall
            | GrantKind::Places
            | GrantKind::Seed
            | GrantKind::TelemetrySource
            | GrantKind::Cores => None,
        }
    }

    pub const fn kind(self) -> GrantKind {
        match self {
            Self::Net => GrantKind::Net,
            Self::Clock => GrantKind::Clock,
            Self::Random => GrantKind::Random,
            Self::Stdout => GrantKind::Stdout,
            Self::Stderr => GrantKind::Stderr,
            Self::Stdin => GrantKind::Stdin,
            Self::Env => GrantKind::Env,
            Self::Process => GrantKind::Process,
            Self::Tasks => GrantKind::Tasks,
            Self::Compiler => GrantKind::Compiler,
            Self::Handover => GrantKind::Handover,
            Self::Telemetry => GrantKind::Telemetry,
        }
    }
}

/// One entry parameter's capability kind and resolved grant binding.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub enum LaunchBinding {
    /// A `Dir` parameter: its resolved directory slot, or `None` when unbound.
    Dir(Option<String>),
    /// A `Secret` parameter: its resolved grant, or `None` when unbound.
    Secret(Option<SecretGrant>),
    /// A `Cred` parameter: its resolved grant, or `None` when unbound.
    Cred(Option<CredGrant>),
    /// A `Loader` parameter: its resolved pool designation, or `None` when unbound.
    Loader(Option<String>),
    /// A mask-granted capability kind, with whether the launch grants it.
    Masked {
        kind: MaskedGrant,
        granted: bool,
    },
    /// `Args` is always supplied by the host.
    Args,
    /// A `Foreign[I]` parameter (verified granted before constructing a launch plan).
    Foreign,
    /// An `Exec` parameter (whose executable bindings travel on the link plan).
    Exec,
    /// A `Places` parameter served by the launcher's `places` stream.
    Places,
    DelegatedPlaces(String),
    Hub(Option<String>),
    ChildCall(Option<(String, String)>),
    /// A `places.Seed` parameter served by the launcher's `places` stream.
    Seed,
    /// `TelemetrySource`, supplied by the host to the Telemetry Unit.
    TelemetrySource,
    /// A `Cores` parameter (CAP-4): its granted dedicated-core count (`Some(0)` is legal), or `None` when unbound.
    Cores(Option<u32>),
}

impl LaunchBinding {
    pub const fn kind(&self) -> GrantKind {
        match self {
            Self::Dir(_) => GrantKind::Dir,
            Self::Secret(_) => GrantKind::Secret,
            Self::Cred(_) => GrantKind::Cred,
            Self::Loader(_) => GrantKind::Loader,
            Self::Masked { kind, .. } => kind.kind(),
            Self::Args => GrantKind::Args,
            Self::Foreign => GrantKind::Foreign,
            Self::Exec => GrantKind::Exec,
            Self::Hub(_) => GrantKind::Hub,
            Self::ChildCall(_) => GrantKind::ChildCall,
            Self::Places | Self::DelegatedPlaces(_) => GrantKind::Places,
            Self::Seed => GrantKind::Seed,
            Self::TelemetrySource => GrantKind::TelemetrySource,
            Self::Cores(_) => GrantKind::Cores,
        }
    }

    pub const fn is_granted(&self) -> bool {
        match self {
            Self::Hub(entry) => entry.is_some(),
            Self::ChildCall(target) => target.is_some(),
            Self::Dir(slot) => slot.is_some(),
            Self::Secret(grant) => grant.is_some(),
            Self::Cred(grant) => grant.is_some(),
            Self::Loader(pool) => pool.is_some(),
            Self::Cores(count) => count.is_some(),
            Self::Masked { granted, .. } => *granted,
            Self::Args
            | Self::Foreign
            | Self::Exec
            | Self::Places
            | Self::DelegatedPlaces(_)
            | Self::Seed
            | Self::TelemetrySource => true,
        }
    }
}

/// One entry parameter: its ordinal among its kind, its name, and its typed binding.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct LaunchParameter {
    pub index: u64,
    pub name: String,
    pub binding: LaunchBinding,
}

impl LaunchParameter {
    /// Preserve the source ordinal and the kind of Places binding in the image.
    pub fn requirement_index(&self) -> u64 {
        if matches!(
            self.binding,
            LaunchBinding::DelegatedPlaces(_)
                | LaunchBinding::Hub(Some(_))
                | LaunchBinding::ChildCall(Some(_))
        ) {
            self.index | hirsel_core_ids::launch::CALLED_PLACES
        } else {
            self.index
        }
    }

    pub fn uses_places_stream(&self) -> bool {
        matches!(
            self.binding,
            LaunchBinding::Places
                | LaunchBinding::DelegatedPlaces(_)
                | LaunchBinding::Seed
                | LaunchBinding::Hub(Some(_))
                | LaunchBinding::ChildCall(Some(_))
        )
    }

    pub const fn kind(&self) -> GrantKind {
        self.binding.kind()
    }

    pub const fn is_granted(&self) -> bool {
        self.binding.is_granted()
    }
}

/// Derive the runtime `OsConfig.grant_mask` word from a slice of bound parameters.
pub fn derived_grant_mask(parameters: &[LaunchParameter]) -> u64 {
    parameters
        .iter()
        .fold(0u64, |mask, param| match param.binding {
            LaunchBinding::Masked {
                kind,
                granted: true,
            } => mask | kind.kind().bit(),
            LaunchBinding::Foreign => mask | GrantKind::Foreign.bit(),
            LaunchBinding::Cores(Some(_)) => mask | GrantKind::Cores.bit(),
            _ => mask,
        })
}

/// Bound directory slots across `parameters`, in parameter order.
pub fn bound_directories(parameters: &[LaunchParameter]) -> impl Iterator<Item = &str> {
    parameters.iter().filter_map(|param| match &param.binding {
        LaunchBinding::Dir(Some(slot)) => Some(slot.as_str()),
        _ => None,
    })
}

/// Secret grant rows across `parameters`, in Secret parameter order (`None` = unbound).
pub fn bound_secret_grants(
    parameters: &[LaunchParameter],
) -> impl Iterator<Item = Option<&SecretGrant>> {
    parameters.iter().filter_map(|param| match &param.binding {
        LaunchBinding::Secret(grant) => Some(grant.as_ref()),
        _ => None,
    })
}

/// Cred grant rows across `parameters`, in Cred parameter order (`None` = unbound).
pub fn bound_cred_grants(
    parameters: &[LaunchParameter],
) -> impl Iterator<Item = Option<&CredGrant>> {
    parameters.iter().filter_map(|param| match &param.binding {
        LaunchBinding::Cred(grant) => Some(grant.as_ref()),
        _ => None,
    })
}

/// Bound loader pool names across `parameters`, in Loader parameter order.
pub fn bound_loader_pools(parameters: &[LaunchParameter]) -> impl Iterator<Item = &str> {
    parameters.iter().filter_map(|param| match &param.binding {
        LaunchBinding::Loader(Some(pool)) => Some(pool.as_str()),
        _ => None,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaunchPlan {
    /// The entry's parameters in declaration order, each carrying its resolved binding.
    pub parameters: Vec<LaunchParameter>,
    pub net_rules: Vec<GrantRule>,
    pub unix_roots: BTreeMap<String, String>,
    pub env_patterns: Option<EnvPatterns>,
    pub root_limit: u64,
    pub place_allowance: Option<u64>,
    /// The closure reaches `places.accept` (host operation 228), so the run takes the
    /// launcher's `places` stream for the links offered to it even without a grant
    /// that uses the stream.
    pub accepts_place_links: bool,
    pub target: String,
}

impl LaunchPlan {
    /// A process-only parameter excludes a shared Execution even when unbound.
    pub fn process_parameter(&self) -> Option<GrantKind> {
        self.parameters.iter().find_map(|parameter| {
            let dedicated = match parameter.binding {
                LaunchBinding::Cores(Some(count)) => count,
                _ => 0,
            };
            let kind = parameter.kind();
            kind.process_parameter(dedicated).then_some(kind)
        })
    }

    /// The Front replaces TCP Listen for a served Place. UDP and Unix sockets
    /// still need their own process. Keep the specific direction for preview.
    pub fn process_socket(&self) -> Option<&'static str> {
        self.net_rules
            .iter()
            .find_map(|rule| {
                let word = match rule {
                    GrantRule::Address(rule) => rule.direction().word(),
                    GrantRule::Unix(rule) => rule.direction.word(),
                    GrantRule::Tls(_) | GrantRule::TlsClient(_) | GrantRule::Resolve(_) => {
                        return None;
                    }
                };
                GrantKind::Net.process_socket(word).then_some(word)
            })
            .or_else(|| {
                (!self.unix_roots.is_empty() && GrantKind::Net.process_socket("UnixRoot"))
                    .then_some("UnixRoot")
            })
    }

    /// Whether the run takes the launcher's `places` stream: a grant uses it, or the
    /// closure accepts same-host links.
    pub fn uses_places_stream(&self) -> bool {
        self.accepts_place_links
            || self
                .parameters
                .iter()
                .any(LaunchParameter::uses_places_stream)
    }

    /// Derive the runtime `OsConfig.grant_mask` bitmask from the bound parameters.
    pub fn grant_mask(&self) -> u64 {
        derived_grant_mask(&self.parameters)
    }

    /// Whether the entry declares a parameter of `kind`.
    pub fn has_kind(&self, kind: GrantKind) -> bool {
        self.parameters.iter().any(|p| p.kind() == kind)
    }

    /// Bound directory slots in Dir parameter order.
    pub fn directories(&self) -> impl Iterator<Item = &str> {
        bound_directories(&self.parameters)
    }

    /// Secret grant rows in Secret parameter order (`None` = unbound).
    pub fn secret_grants(&self) -> impl Iterator<Item = Option<&SecretGrant>> {
        bound_secret_grants(&self.parameters)
    }

    /// Cred grant rows in Cred parameter order (`None` = unbound).
    pub fn cred_grants(&self) -> impl Iterator<Item = Option<&CredGrant>> {
        bound_cred_grants(&self.parameters)
    }

    /// Bound loader pool names in Loader parameter order.
    pub fn loader_pools(&self) -> impl Iterator<Item = &str> {
        bound_loader_pools(&self.parameters)
    }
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
