use super::cfg;
use cfg::{Directory as D, Grant as G, NetRule as N, NonDirGrant as O};
use hirsel_core_ids::{DefPath, launch::GrantKind as Kind};
use hirsel_core_net::{
    self as net, AddressDirection as A, EnvPatterns, GrantRule, NetGrant, RULE_SYNTAX, Reach,
    SecretGrant, UnixDirection as U,
};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

/// One run's grants, as `--dir` and `--grant` give them or a package's
/// manifest declares them, in the same syntax.
#[derive(Clone, Default)]
pub struct Grants {
    pub directories: Vec<String>,
    pub delegated_places: BTreeMap<String, String>,
    plain: BTreeSet<Kind>,
    pub net_rules: Vec<GrantRule>,
    pub unix_roots: BTreeMap<String, String>,
    pub secrets: Vec<SecretGrant>,
    pub creds: Vec<hirsel_core_net::CredGrant>,
    pub foreign: BTreeSet<String>,
    pub loader_pools: Vec<String>,
    pub exec: Vec<crate::exec_binding::ExecBinding>,
    pub env: Option<EnvPatterns>,
    pub sim_providers: crate::grant::SimProviders,
}

impl Grants {
    /// The clock grant for the SDK's generated Describe entry.
    pub fn clock_only() -> Self {
        Self {
            plain: [Kind::Clock].into(),
            ..Self::default()
        }
    }

    pub fn delegate(&mut self, parameter: String, class: String) -> Result<(), String> {
        if parameter.is_empty() || class.is_empty() {
            return Err("a delegated Places grant requires a parameter and target class".into());
        }
        match self.delegated_places.entry(parameter) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(class);
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(_) => {
                Err("a Places parameter can be granted only once".into())
            }
        }
    }

    fn loader(&mut self, pool: &str) -> Result<(), String> {
        if !hirsel_core_ids::launch::valid_pool_name(pool) {
            return Err(
                "Loader requires a pool name of letters, digits, dots, hyphens or underscores"
                    .into(),
            );
        }
        self.loader_pools.push(pool.to_owned());
        Ok(())
    }

    /// Add one `--grant` value.
    pub fn grant(&mut self, value: &str) -> Result<(), Box<dyn Error>> {
        if let Some(binding) = value.strip_prefix("Places:") {
            let (parameter, class) = binding
                .split_once('=')
                .ok_or("expected Places:PARAM=CLASS")?;
            self.delegate(parameter.into(), class.into())?;
        } else if let Some(path) = value.strip_prefix("ReadOnlyDir=") {
            self.directories
                .push(hirsel_core_ids::launch::read_only_dir_slot(path)?);
        } else if value == "ReadOnlyDir" {
            return Err("ReadOnlyDir requires --grant ReadOnlyDir=PATH".into());
        } else if let Some(pool) = value.strip_prefix("Loader=") {
            self.loader(pool)?;
        } else if value == "Loader" {
            return Err("Loader requires --grant Loader=POOL".into());
        } else if let Some(request) = value.strip_prefix("Exec=") {
            let request = hirsel_core_net::exec::Request::parse(request)?;
            self.exec.push(crate::exec_binding::ExecBinding {
                request,
                policy: None,
                workdir: None,
            });
        } else if value == "Exec" {
            return Err(hirsel_core_net::exec::GRANT_SYNTAX.into());
        } else if let Some(interface) = value.strip_prefix("Foreign=") {
            DefPath::from_full(interface)
                .ok_or("expected Foreign=package@major/module/interface")?;
            if !self.foreign.insert(interface.to_owned()) {
                return Err("a Foreign interface can be granted only once".into());
            }
        } else if value == "Secret" || value.starts_with("Secret:") {
            let grant = SecretGrant::parse(value)?;
            if self
                .secrets
                .iter()
                .any(|old| old.parameter() == grant.parameter())
            {
                return Err("a Secret parameter can be granted only once".into());
            }
            self.secrets.push(grant);
        } else if value == "Cred" || value.starts_with("Cred:") {
            let grant = hirsel_core_net::CredGrant::parse(value)?;
            if self
                .creds
                .iter()
                .any(|old| old.parameter() == grant.parameter())
            {
                return Err("a Cred parameter can be granted only once".into());
            }
            self.creds.push(grant);
        } else if value == "Net" {
            return Err(format!("Net requires --grant {RULE_SYNTAX}").into());
        } else if let Some(rules) = value.strip_prefix("Net=") {
            let grant = NetGrant::parse(rules.split(';'))?;
            if grant
                .roots
                .keys()
                .any(|label| self.unix_roots.contains_key(label))
            {
                return Err(format!("expected --grant {RULE_SYNTAX}: duplicate UnixRoot").into());
            }
            self.net_rules.extend(grant.rules);
            self.unix_roots.extend(grant.roots);
        } else if value == "SimClock" {
            self.sim_providers.clock = Some(crate::grant::SimClock::default());
        } else if let Some(spec) = value.strip_prefix("SimClock=") {
            let Some((mono, wall)) = spec.split_once(',') else {
                return Err(
                    "SimClock requires --grant SimClock or --grant SimClock=MONO_NS,WALL_MS".into(),
                );
            };
            let start_mono_ns = mono
                .parse::<u64>()
                .map_err(|_| "SimClock start_mono_ns must be a u64")?;
            let start_wall_ms = wall
                .parse::<u64>()
                .map_err(|_| "SimClock start_wall_ms must be a u64")?;
            self.sim_providers.clock = Some(crate::grant::SimClock {
                start_mono_ns,
                start_wall_ms,
            });
        } else if value == "SimRandom" {
            self.sim_providers.random = Some(crate::grant::SimRandom);
        } else if value == "SimDir" {
            self.directories
                .push(hirsel_core_ids::launch::SIM_DIR_SLOT.to_owned());
        } else if value == "SimTelemetry" {
            self.sim_providers.telemetry = Some(crate::grant::SimTelemetry);
        } else if value == "Env" {
            return Err(EnvPatterns::SYNTAX.into());
        } else if let Some(patterns) = value.strip_prefix("Env=") {
            let patterns = EnvPatterns::parse(patterns).ok_or(EnvPatterns::SYNTAX)?;
            match &mut self.env {
                Some(granted) => granted.extend(patterns),
                None => self.env = Some(patterns),
            }
        } else {
            let kind = crate::grant::kind(value)
                .and_then(Kind::from_tag)
                .filter(|kind| Kind::MASKED.contains(kind))
                .ok_or("expected Net, Clock, Random, Stdout, Stderr, Stdin, Env, Process, Tasks, Compiler or Telemetry; use --dir for Dir; Args is always present")?;
            self.plain.insert(kind);
        }
        Ok(())
    }

    /// The provider bits for launch, derived from the grants and their payloads.
    pub fn mask(&self) -> u64 {
        let mut mask = self.plain.iter().fold(0, |mask, kind| mask | kind.bit());
        for (kind, present) in [
            (
                Kind::Net,
                !self.net_rules.is_empty() || !self.unix_roots.is_empty(),
            ),
            (Kind::Env, self.env.is_some()),
            (Kind::Clock, self.sim_providers.clock.is_some()),
            (Kind::Random, self.sim_providers.random.is_some()),
            (Kind::Telemetry, self.sim_providers.telemetry.is_some()),
        ] {
            if present {
                mask |= kind.bit();
            }
        }
        mask
    }

    pub fn is_empty(&self) -> bool {
        self.delegated_places.is_empty()
            && self.directories.is_empty()
            && self.mask() == 0
            && self.secrets.is_empty()
            && self.creds.is_empty()
            && self.foreign.is_empty()
            && self.exec.is_empty()
            && self.loader_pools.is_empty()
    }
}

impl serde::Serialize for Grants {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;

        // Test run identities hash these fields, in this order.
        let mut row = serializer.serialize_struct("Grants", 12)?;
        row.serialize_field("directories", &self.directories)?;
        row.serialize_field("mask", &self.mask())?;
        row.serialize_field("net_rules", &self.net_rules)?;
        row.serialize_field("unix_roots", &self.unix_roots)?;
        row.serialize_field("secrets", &self.secrets)?;
        row.serialize_field("creds", &self.creds)?;
        row.serialize_field("foreign", &self.foreign)?;
        row.serialize_field("loader_pools", &self.loader_pools)?;
        row.serialize_field("exec", &self.exec)?;
        row.serialize_field("env", &self.env)?;
        row.serialize_field("sim_providers", &self.sim_providers)?;
        row.serialize_field("delegated_places", &self.delegated_places)?;
        row.end()
    }
}

pub(super) fn directory(dir: D) -> Result<String, String> {
    match dir {
        D::Dir(path) if !path.is_empty() && !path.contains('\0') => Ok(path),
        D::Dir(_) => Err("Dir requires a nonempty path without NUL".into()),
        D::ReadOnlyDir(path) => {
            hirsel_core_ids::launch::read_only_dir_slot(&path).map_err(str::to_owned)
        }
        D::ScopedDir { kind, app } => {
            let form = match kind {
                cfg::DirectoryKind::ConfigDir => 0,
                cfg::DirectoryKind::CacheDir => 1,
                cfg::DirectoryKind::DataDir => 2,
                cfg::DirectoryKind::StateDir => 3,
            };
            if !hirsel_core_ids::launch::valid_app(&app) {
                return Err("invalid application directory name".into());
            }
            Ok(hirsel_core_ids::launch::Xdg { form, app: &app }.slot())
        }
    }
}

pub fn non_dir(g: O) -> G {
    match g {
        O::Places { parameter, class } => G::Places { parameter, class },
        O::Loader(pool) => G::Loader(pool),
        O::Clock => G::Clock,
        O::Telemetry => G::Telemetry,
        O::Random => G::Random,
        O::Tasks => G::Tasks,
        O::Stdin => G::Stdin,
        O::Stdout => G::Stdout,
        O::Stderr => G::Stderr,
        O::Process => G::Process,
        O::Compiler => G::Compiler,
        O::Net(n) => G::Net(n),
        O::Env(n) => G::Env(n),
        O::Foreign(n) => G::Foreign(n),
        O::Secret {
            parameter,
            source,
            policy,
        } => G::Secret {
            parameter,
            source,
            policy,
        },
        O::Cred {
            parameter,
            source,
            policy,
        } => G::Cred {
            parameter,
            source,
            policy,
        },
        O::Exec { policy, profiles } => G::Exec { policy, profiles },
    }
}

fn network(net: &mut net::NetGrant, rule: N) -> Result<(), String> {
    let address = |dir, cidr: &str, first, last, reach| {
        net::Rule::from_cidr(dir, cidr, first, last, reach).map(GrantRule::Address)
    };
    let unix = |dir: U, label: &str, path: &str| {
        if label.contains('\0') {
            return Err(format!(
                "invalid Net({}(label: {label:?}, path: {path:?})) rule: label must not contain NUL",
                dir.word()
            ));
        }
        net::UnixRule::new(dir, label, path)
            .map(GrantRule::Unix)
            .ok_or_else(|| {
                format!(
                    "invalid Net({}(label: {label:?}, path: {path:?})) rule: expected a nonempty label and valid relative path",
                    dir.word()
                )
            })
    };
    let rule = match rule {
        N::Listen {
            cidr,
            first_port,
            last_port,
        } => address(A::Listen, &cidr, first_port, last_port, Reach::Any),
        N::Connect {
            cidr,
            first_port,
            last_port,
            public_only,
        } => address(
            A::Connect,
            &cidr,
            first_port,
            last_port,
            if public_only.unwrap_or(false) {
                Reach::Public
            } else {
                Reach::Any
            },
        ),
        N::UdpBind {
            cidr,
            first_port,
            last_port,
        } => address(A::UdpBind, &cidr, first_port, last_port, Reach::Any),
        N::UdpSend {
            cidr,
            first_port,
            last_port,
        } => address(A::UdpSend, &cidr, first_port, last_port, Reach::Any),
        N::UnixRoot { label, path } => return net.add_root(&label, &path).map_err(str::to_owned),
        N::UnixListen { label, path } => unix(U::Listen, &label, &path),
        N::UnixConnect { label, path } => unix(U::Connect, &label, &path),
        N::UnixBind { label, path } => unix(U::Bind, &label, &path),
        N::UnixSend { label, path } => unix(U::Send, &label, &path),
        N::Resolve(patterns) => net::ResolveRule::new(&patterns)
            .map(GrantRule::Resolve)
            .ok_or_else(|| {
                format!(
                    "invalid Net(Resolve({patterns:?})) rule: expected comma-separated DNS names, wildcards (`*.example.com`), IP addresses, or `*`"
                )
            }),
        N::Tls(policy) => net::TlsRule::parse_checked(&format!("Tls {policy}")).map(GrantRule::Tls),
    }?;
    net.rules.push(rule);
    Ok(())
}

/// Resolve the Program's typed grants using the package loader's binding rules.
pub fn decode(values: impl IntoIterator<Item = G>) -> Result<Grants, String> {
    let mut out = Grants::default();
    let mut net = net::NetGrant::default();
    for value in values {
        match value {
            G::Places { parameter, class } => out.delegate(parameter, class)?,
            G::Loader(pool) => out.loader(&pool)?,
            G::Clock => {
                out.plain.insert(Kind::Clock);
            }
            G::Telemetry => {
                out.plain.insert(Kind::Telemetry);
            }
            G::Random => {
                out.plain.insert(Kind::Random);
            }
            G::Tasks => {
                out.plain.insert(Kind::Tasks);
            }
            G::Stdin => {
                out.plain.insert(Kind::Stdin);
            }
            G::Stdout => {
                out.plain.insert(Kind::Stdout);
            }
            G::Stderr => {
                out.plain.insert(Kind::Stderr);
            }
            G::Process => {
                out.plain.insert(Kind::Process);
            }
            G::Compiler => {
                out.plain.insert(Kind::Compiler);
            }
            G::Dir(p) => out.directories.push(directory(D::Dir(p))?),
            G::ReadOnlyDir(p) => out.directories.push(directory(D::ReadOnlyDir(p))?),
            G::ScopedDir { kind, app } => {
                out.directories.push(directory(D::ScopedDir { kind, app })?)
            }
            G::Net(rule) => {
                network(&mut net, rule)?;
            }
            G::Env(names) => {
                if names.is_empty() {
                    return Err("empty environment grant".into());
                }
                let patterns = net::EnvPatterns::from_patterns(names.iter().map(String::as_str))
                    .ok_or(net::EnvPatterns::SYNTAX)?;
                out.env
                    .get_or_insert_with(Default::default)
                    .extend(patterns);
            }
            G::Secret {
                parameter,
                source,
                policy,
            } => {
                let source = match source {
                    cfg::Binding::Environment(v) => format!("env:{v}"),
                    cfg::Binding::File(v) => format!("file:{v}"),
                    cfg::Binding::Sealed(v) => format!("sealed:{v}"),
                };
                if out.secrets.iter().any(|g| g.parameter() == parameter) {
                    return Err("a Secret parameter can be granted only once".into());
                }
                let policy = net::SecretPolicy::parse(&policy).ok_or(net::SecretGrant::SYNTAX)?;
                out.secrets.push(
                    net::SecretGrant::with_policy(&parameter, &source, policy)
                        .map_err(|_| net::SecretGrant::SYNTAX)?,
                );
            }
            G::Cred {
                parameter,
                source,
                policy,
            } => {
                if out.creds.iter().any(|g| g.parameter() == parameter) {
                    return Err("a Cred parameter can be granted only once".into());
                }
                let policy = net::SecretPolicy::parse(&policy).ok_or(net::CredGrant::SYNTAX)?;
                out.creds
                    .push(net::CredGrant::with_policy(&parameter, &source, policy)?);
            }
            G::Foreign(name) => {
                hirsel_core_ids::DefPath::from_full(&name)
                    .ok_or("expected a qualified Foreign interface")?;
                if !out.foreign.insert(name) {
                    return Err("a Foreign interface can be granted only once".into());
                }
            }
            G::Exec { policy, profiles } => out.exec.push(crate::exec_binding::ExecBinding {
                request: net::exec::Request::new(policy, profiles)?,
                policy: None,
                workdir: None,
            }),
        }
    }
    net.check_roots()?;
    out.net_rules = net.rules;
    out.unix_roots = net.roots;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads_derive_launch_mask_and_run_identity() {
        let empty = Grants::default();
        assert!(empty.is_empty());
        assert_eq!(empty.mask(), 0);
        assert_eq!(
            serde_json::to_string(&Grants::clock_only()).unwrap(),
            concat!(
                r#"{"directories":[],"mask":4,"net_rules":[],"unix_roots":{},"secrets":[],"creds":[],"#,
                r#""foreign":[],"loader_pools":[],"exec":[],"env":null,"sim_providers":{"clock":null,"random":null,"telemetry":null}}"#,
            ),
        );

        let mut roots = Grants::default();
        roots.unix_roots.insert("ctl".into(), ".".into());
        let mut env = Grants::default();
        env.env = EnvPatterns::parse("PATH");
        let mut simulated = Grants::default();
        simulated.sim_providers.clock = Some(crate::grant::SimClock::default());
        simulated.sim_providers.random = Some(crate::grant::SimRandom);
        simulated.sim_providers.telemetry = Some(crate::grant::SimTelemetry);
        let mut rules = Grants::default();
        rules.net_rules = NetGrant::parse(["Resolve example.com"]).unwrap().rules;
        for (grants, expected) in [
            (roots, Kind::Net.bit()),
            (rules, Kind::Net.bit()),
            (env, Kind::Env.bit()),
            (
                simulated,
                Kind::Clock.bit() | Kind::Random.bit() | Kind::Telemetry.bit(),
            ),
        ] {
            assert!(!grants.is_empty());
            assert_eq!(grants.mask(), expected);
            let row = serde_json::to_value(grants).unwrap();
            assert_eq!(row["mask"], expected);
            assert!(row.get("plain").is_none());
        }
    }

    #[test]
    fn network_grant_errors_name_rule_and_system_casing() {
        let err = decode([G::Net(N::Tls("*.example.com 443-443 system".into()))])
            .err()
            .unwrap();
        assert!(err.contains("Net(Tls(...))"), "{err}");
        assert!(err.contains("`System`"), "{err}");
        assert!(!err.eq("invalid network rule"), "{err}");

        let err = decode([G::Net(N::Resolve("not a host!".into()))])
            .err()
            .unwrap();
        assert!(err.contains("Net(Resolve("), "{err}");

        let err = decode([G::Net(N::UnixConnect {
            label: "".into(),
            path: "sock".into(),
        })])
        .err()
        .unwrap();
        assert!(err.contains("Net(UnixConnect("), "{err}");
    }
}
