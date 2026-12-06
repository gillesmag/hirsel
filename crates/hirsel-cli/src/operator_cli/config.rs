//! Host configuration projected from the toolchain-owned data schemas.
use super::{Error, finite::Failure};
use crate::operator::{
    ClassLine, ClassTemplate, Disposal, FixedLine, Forward, Front, FrontChallenge, FrontName,
    OpenKind, OpenLine, Record, Registration,
};
use hirsel_config_schema::{
    Config,
    pkg_v1::{self as h, Grant as G, NetRule as N},
};
use hirsel_core_ids::hex;
use std::io::Read;
use std::path::{Path, PathBuf};

pub(super) fn decode<T: Config>(reader: impl Read) -> Result<T, Failure> {
    let limits = hirsel_config_schema::Limits::default();
    let mut bytes = Vec::new();
    // The schema reader enforces its input limit before lexing. Bound the read too.
    let max = limits.input_bytes;
    reader
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(Failure::io)?;
    T::read(&bytes, limits).map_err(|e| Failure::input("document", format!("{e:?}")))
}

fn grant(g: G) -> String {
    match g {
        G::Dir(p) => format!("Dir={p}"),
        G::ReadOnlyDir(p) => format!("ReadOnlyDir={p}"),
        G::Loader(pool) => format!("Loader={pool}"),
        G::Compiler => "Compiler".into(),
        G::ScopedDir { kind, app } => format!(
            "Dir=xdg-{}:{app}",
            match kind {
                h::DirectoryKind::ConfigDir => "config",
                h::DirectoryKind::DataDir => "data",
                h::DirectoryKind::StateDir => "state",
                h::DirectoryKind::CacheDir => "cache",
            }
        ),
        G::Clock => "Clock".into(),
        G::Telemetry => "Telemetry".into(),
        G::Random => "Random".into(),
        G::Tasks => "Tasks".into(),
        G::Stdin => "Stdin".into(),
        G::Stdout => "Stdout".into(),
        G::Stderr => "Stderr".into(),
        G::Process => "Process".into(),
        G::Foreign(n) => format!("Foreign={n}"),
        G::Exec { policy, profiles } => format!("Exec={policy} {}", profiles.join(",")),
        G::Env(names) => format!("Env={}", names.join(",")),
        G::Secret {
            parameter,
            source,
            policy,
        } => {
            let source = match source {
                h::Binding::Environment(p) => format!("env:{p}"),
                h::Binding::File(p) => format!("file:{p}"),
                h::Binding::Sealed(p) => format!("sealed:{p}"),
            };
            format!("Secret:{parameter}={source} {policy}")
        }
        G::Cred {
            parameter,
            source,
            policy,
        } => format!("Cred:{parameter}={source} {policy}"),
        G::Net(rule) => format!(
            "Net={}",
            match rule {
                N::Listen {
                    cidr,
                    first_port,
                    last_port,
                } => format!("Listen {cidr} {first_port}-{last_port}"),
                N::Connect {
                    cidr,
                    first_port,
                    last_port,
                    public_only,
                } => format!(
                    "Connect {cidr} {first_port}-{last_port}{}",
                    if public_only.unwrap_or(false) {
                        " public"
                    } else {
                        ""
                    }
                ),
                N::UdpBind {
                    cidr,
                    first_port,
                    last_port,
                } => format!("UdpBind {cidr} {first_port}-{last_port}"),
                N::UdpSend {
                    cidr,
                    first_port,
                    last_port,
                } => format!("UdpSend {cidr} {first_port}-{last_port}"),
                N::UnixBind { label, path } => format!("UnixBind {label} {path}"),
                N::UnixSend { label, path } => format!("UnixSend {label} {path}"),
                N::UnixRoot { label, path } => format!("UnixRoot {label} {path}"),
                N::UnixListen { label, path } => format!("UnixListen {label} {path}"),
                N::UnixConnect { label, path } => format!("UnixConnect {label} {path}"),
                N::Resolve(names) => format!("Resolve {names}"),
                N::Tls(policy) => format!("Tls {policy}"),
            }
        ),
    }
}

/// A document's grant bindings as grant-diff lines, with every `Net` rule on one line.
fn lines(grants: Vec<G>) -> Vec<String> {
    let (network, mut lines): (Vec<_>, Vec<_>) = grants
        .into_iter()
        .map(grant)
        .partition(|line| line.starts_with("Net="));
    if !network.is_empty() {
        let rules = network
            .iter()
            .map(|s| &s[4..])
            .collect::<Vec<_>>()
            .join(";");
        lines.push(format!("Net={rules}"));
    }
    lines
}

pub(crate) struct GroupPlan {
    pub registration: Registration,
    pub desired_digest: [u8; 32],
    pub approvals: Vec<String>,
    pub sealed: Vec<(String, String)>,
    pub dependencies: Vec<crate::operator::StackDependency>,
    pub job: bool,
    pub recipe: Option<String>,
    pub manifest_digest: [u8; 32],
    pub spread: Option<Vec<String>>,
    pub assets: Vec<h::Asset>,
}

fn pins(package: &h::Package) -> Result<Vec<[u8; 32]>, Error> {
    let explicit = package.dependencies.iter().filter_map(|(_, d)| match d {
        h::Dependency::Published { root, .. } => Some(root),
        _ => None,
    });
    let selected = package
        .selections
        .iter()
        .flatten()
        .map(|(_, selection)| &selection.root);
    explicit
        .chain(selected)
        .map(|s| {
            hirsel_pkg::package_content::Root::parse(s)
                .map(|r| r.0)
                .ok_or_else(|| "invalid pinned package root".into())
        })
        .collect::<Result<std::collections::BTreeSet<_>, _>>()
        .map(|roots| roots.into_iter().collect())
}

fn group_name(id: &str, is_stack: bool) -> &str {
    if is_stack {
        id
    } else {
        id.rsplit('/').next().unwrap_or(id)
    }
}

#[derive(Default)]
struct MemberSettings {
    workdir: Option<String>,
    store: Option<String>,
    listen: Option<String>,
    arguments: Option<String>,
    recordings: Option<String>,
    trusted: Option<bool>,
}

pub(crate) struct Declaration {
    desired: hirsel_config_schema::deployment::DesiredPlan,
    settings: hirsel_config_schema::launch::Assignments,
    member_settings: std::collections::BTreeMap<String, MemberSettings>,
    trusted: bool,
    challenges: std::collections::BTreeMap<String, FrontChallenge>,
    pub stack_name: Option<String>,
    pub previous: Option<Vec<u8>>,
    manifest_digest: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SealedBinding {
    pub name: String,
    pub members: Vec<String>,
    pub policies: Vec<String>,
}

pub(crate) fn resolve_manifest(path: &Path) -> Result<PathBuf, Error> {
    let selected = std::path::absolute(path)?;
    let direct_file = !selected.is_dir()
        && (selected.is_file() || selected.extension().is_some_and(|e| e == "hcfg"));
    let manifest = if direct_file {
        selected
    } else {
        selected.join("hirsel.hcfg")
    };
    if !manifest.try_exists()? {
        if direct_file {
            return Err(format!("manifest not found: {}", manifest.display()).into());
        }
        return Err(format!("manifest requires hirsel.hcfg in {}", path.display()).into());
    }
    Ok(manifest)
}

pub(crate) fn group(
    path: &Path,
    selected: Option<&str>,
    state: &Path,
    assignments: &[String],
) -> Result<GroupPlan, Failure> {
    let declaration = Declaration::read(path, assignments)?;
    let names = declaration.members();
    let name = match (selected, names.as_slice()) {
        (Some(name), _) => name,
        (None, [only]) => only,
        _ => return Err(Failure::input("group", "select a single root of the stack")),
    };
    declaration
        .group(name, state)
        .map_err(|why| Failure::input("manifest", why))
}

impl Declaration {
    pub fn read(path: &Path, assignments: &[String]) -> Result<Self, Failure> {
        Self::parse(path, assignments).map_err(|why| Failure::input("manifest", why))
    }

    fn parse(path: &Path, assignments: &[String]) -> Result<Self, Error> {
        use hirsel_config_schema::{deployment, launch::Assignments};
        hirsel_core_eval::validate::install();
        let bytes = hirsel_config_schema::read_bounded(std::fs::File::open(path)?)?;
        let mut settings = Assignments::default();
        for assignment in assignments {
            settings.insert(assignment)?;
        }
        let mut portable = deployment::Settings {
            target: settings.take("deploy.target"),
            ..Default::default()
        };
        for assignment in assignments {
            let (key, _) = assignment.split_once('=').expect("checked assignment");
            if let Some(name) = key.strip_prefix("deploy.memory_bytes.") {
                let value = settings.take(key).expect("unique assignment");
                portable.memory_bytes.insert(name.into(), value.parse()?);
            }
        }
        let trusted = settings
            .take("deploy.trusted")
            .map(|v| v.parse::<bool>())
            .transpose()?
            .unwrap_or(false);
        let desired = deployment::lower(&bytes, &portable)?;
        for (member, row) in &desired.rows {
            if row["target"]
                .as_str()
                .is_some_and(|t| t != hirsel_core_driver::host::HOST_TARGET.triple())
            {
                return Err(
                    format!("{member}: target is incompatible with the selected host").into(),
                );
            }
            let package = h::Package::from_value(&row["package"]).expect("checked package");
            let grants = package
                .program
                .expect("checked Program")
                .grants
                .unwrap_or_default();
            let deploy = package.deploy.expect("checked Deploy");
            if row["role"] == "Template"
                && (deploy.serve.is_some()
                    || deploy.keep.is_some()
                    || deploy.spread.is_some()
                    || !deploy.places.is_empty()
                    || deploy.jobs.is_some()
                    || deploy.readiness.is_some()
                    || deploy.edge_policy.is_some()
                    || deploy.memory_bytes.is_some()
                    || deploy.tenant.is_some()
                    || deploy.trusted.is_some()
                    || deploy.assets.is_some())
            {
                return Err(format!(
                    "{member}: class resources belong in the parent's class declaration"
                )
                .into());
            }
            hirsel_pkg::package_dir::grants::decode(grants)
                .map_err(|why| format!("{member}: {why}"))?;
        }
        let mut challenges = std::collections::BTreeMap::new();
        for assignment in assignments {
            let (key, _) = assignment.split_once('=').expect("checked assignment");
            let Some(name) = key.strip_prefix("deploy.challenge.") else {
                continue;
            };
            let value = settings.take(key).expect("unique assignment");
            let challenge = match value.as_str() {
                "dns-01" => FrontChallenge::Dns01,
                "http-01" if !name.starts_with("*.") => FrontChallenge::Http01,
                "tls-alpn-01" if !name.starts_with("*.") => FrontChallenge::TlsAlpn01,
                _ => {
                    return Err(
                        format!("{name}: invalid certificate challenge for this name").into(),
                    );
                }
            };
            let served = desired.rows.values().any(|row| {
                let package = h::Package::from_value(&row["package"]).expect("checked package");
                package
                    .deploy
                    .and_then(|d| d.serve)
                    .into_iter()
                    .flatten()
                    .any(|front| {
                        let names = match front {
                            h::Serve::Http(names)
                            | h::Serve::Stream(names)
                            | h::Serve::Turn(names, _) => names,
                        };
                        names.iter().any(|served| served == name)
                    })
            });
            if !served {
                return Err(
                    format!("{name}: certificate challenge names an undeclared listener").into(),
                );
            }
            challenges.insert(name.to_owned(), challenge);
        }
        let mut stack_name = None;
        let mut previous = None;
        if desired.is_stack {
            stack_name = settings.take("deploy.stack.name");
            previous = settings
                .take("deploy.stack.previous")
                .map(|raw| {
                    hex::decode(&raw)
                        .filter(|b| b.len() == 32)
                        .ok_or("invalid previous stack revision digest")
                })
                .transpose()?;
        }
        let known_members: std::collections::BTreeSet<String> = desired
            .rows
            .iter()
            .filter(|(_, row)| row["role"] != "Template")
            .map(|(id, _)| group_name(id, desired.is_stack).to_owned())
            .collect();
        let mut member_settings: std::collections::BTreeMap<String, MemberSettings> =
            std::collections::BTreeMap::new();
        let remaining_keys: Vec<String> = settings.keys().map(str::to_owned).collect();
        for key in remaining_keys {
            let scoped = [
                "deploy.workdir.",
                "deploy.store.",
                "deploy.listen.",
                "deploy.arguments.",
                "deploy.recordings.",
                "deploy.trusted.",
            ]
            .into_iter()
            .find_map(|prefix| key.strip_prefix(prefix).map(|member| (prefix, member)));
            let Some((prefix, member)) = scoped else {
                continue;
            };
            if !known_members.contains(member) {
                return Err(format!("{key}: setting refers to unknown member {member}").into());
            }
            let value = settings.take(&key).expect("present assignment");
            let entry = member_settings.entry(member.to_owned()).or_default();
            match prefix {
                "deploy.workdir." => entry.workdir = Some(value),
                "deploy.store." => entry.store = Some(value),
                "deploy.listen." => entry.listen = Some(value),
                "deploy.arguments." => entry.arguments = Some(value),
                "deploy.recordings." => entry.recordings = Some(value),
                "deploy.trusted." => entry.trusted = Some(value.parse::<bool>()?),
                _ => unreachable!(),
            }
        }
        Ok(Self {
            desired,
            settings,
            member_settings,
            trusted,
            challenges,
            stack_name,
            previous,
            manifest_digest: <sha2::Sha256 as sha2::Digest>::digest(&bytes).into(),
        })
    }

    pub fn is_stack(&self) -> bool {
        self.desired.is_stack
    }

    pub fn members(&self) -> Vec<&str> {
        self.desired
            .rows
            .iter()
            .filter(|(_, row)| row["role"] != "Template")
            .map(|(id, _)| group_name(id, self.is_stack()))
            .collect()
    }

    pub(crate) fn front_names(&self) -> Vec<String> {
        let mut seen = std::collections::BTreeSet::new();
        let mut names = Vec::new();
        for row in self.desired.rows.values() {
            if row["role"] == "Template" {
                continue;
            }
            let package = h::Package::from_value(&row["package"]).expect("checked package");
            for serve in package.deploy.and_then(|d| d.serve).into_iter().flatten() {
                let served = match serve {
                    h::Serve::Http(n) | h::Serve::Stream(n) | h::Serve::Turn(n, _) => n,
                };
                for name in served {
                    if name.parse::<std::net::IpAddr>().is_ok() {
                        continue;
                    }
                    let canonical = name.trim_end_matches('.').to_ascii_lowercase();
                    if seen.insert(canonical.clone()) {
                        names.push(canonical);
                    }
                }
            }
        }
        names
    }

    pub(crate) fn sealed_bindings(&self, state: &Path) -> Result<Vec<SealedBinding>, Error> {
        let state = std::path::absolute(state)?;
        let mut required: std::collections::BTreeMap<
            String,
            (
                std::collections::BTreeSet<String>,
                std::collections::BTreeSet<String>,
            ),
        > = std::collections::BTreeMap::new();
        let mut record = |name: &str, member: &str, policy: &str| {
            let entry = required.entry(name.to_owned()).or_default();
            entry.0.insert(member.to_owned());
            entry.1.insert(policy.to_owned());
        };
        for member in self.members() {
            let plan = self.group(member, &state)?;
            for (source, policy) in plan.sealed {
                if let Some(name) = source.strip_prefix("sealed:") {
                    record(name, member, &policy);
                }
            }
        }
        for (id, row) in &self.desired.rows {
            let member = group_name(id, self.is_stack());
            let is_template = row["role"] == "Template";
            let package = h::Package::from_value(&row["package"]).expect("checked package");
            let grants = package
                .program
                .expect("checked Program")
                .grants
                .unwrap_or_default();
            for grant in grants {
                match grant {
                    G::Secret {
                        source: h::Binding::Sealed(name),
                        policy,
                        ..
                    } if is_template => record(&name, member, &policy),
                    G::Cred { source, policy, .. } => {
                        if let Some(hirsel_core_net::SecretSource::Sealed(name)) =
                            hirsel_core_net::SecretSource::parse(&source)
                        {
                            record(name, member, &policy);
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(required
            .into_iter()
            .map(|(name, (members, policies))| SealedBinding {
                name,
                members: members.into_iter().collect(),
                policies: policies.into_iter().collect(),
            })
            .collect())
    }

    pub fn group(&self, selected: &str, state: &Path) -> Result<GroupPlan, Error> {
        let desired = &self.desired;
        let (id, row) = desired
            .rows
            .iter()
            .find(|(id, row)| {
                row["role"] != "Template" && selected == group_name(id, self.is_stack())
            })
            .ok_or("selected group is absent from the deployment")?;
        let mut settings = self.settings.clone();
        let name = group_name(id, self.is_stack());
        if name.is_empty()
            || name == "."
            || name == ".."
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
        {
            return Err("invalid group name".into());
        }
        let package = h::Package::from_value(&row["package"]).expect("checked package");
        let packages = pins(&package)?;
        let deploy = package.deploy.expect("checked Deploy");
        let program = package.program.expect("checked Program");
        let grants = program.grants.unwrap_or_default();
        let sealed = grants
            .iter()
            .filter_map(|g| match g {
                G::Secret {
                    source: h::Binding::Sealed(name),
                    policy,
                    ..
                } => Some((format!("sealed:{name}"), policy.clone())),
                _ => None,
            })
            .collect();
        let approvals = lines(grants)
            .into_iter()
            .filter(|s| s.starts_with("Foreign=") || s.starts_with("Exec="))
            .collect();
        let recipe = row["recipe"].as_str().map(str::to_owned);
        let mut classes = Vec::new();
        for class in deploy.places {
            let (param, template, children, memory, retire) = match class {
                h::DeployClass::Class {
                    param,
                    template,
                    children,
                    memory_bytes,
                    retire,
                } => {
                    let child = &desired.rows[template.as_ref().unwrap_or(&param)];
                    let digest = child["recipe"]
                        .as_str()
                        .and_then(hex::decode)
                        .and_then(|b| b.try_into().ok())
                        .ok_or("invalid class template recipe")?;
                    (
                        param,
                        ClassTemplate::Fixed(FixedLine {
                            recipe: digest,
                            bindings: Vec::new(),
                        }),
                        children,
                        memory_bytes,
                        retire,
                    )
                }
                h::DeployClass::Open {
                    param,
                    template,
                    children,
                    memory_bytes,
                    retire,
                    templates,
                } => {
                    let child = &desired.rows[template.as_ref().unwrap_or(&param)];
                    let package =
                        h::Package::from_value(&child["package"]).expect("checked template");
                    let package_roots = pins(&package)?;
                    let kinds = package
                        .program
                        .expect("checked Program")
                        .grants
                        .unwrap_or_default()
                        .into_iter()
                        .map(|g| match g {
                            G::Clock => Ok(OpenKind::Clock),
                            G::Random => Ok(OpenKind::Random),
                            G::Tasks => Ok(OpenKind::Tasks),
                            other => Err(format!("invalid open class grant {}", grant(other))),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    (
                        param,
                        ClassTemplate::Open(OpenLine {
                            package_roots,
                            templates,
                            kinds,
                        }),
                        children,
                        memory_bytes,
                        retire,
                    )
                }
            };
            classes.push(ClassLine {
                param,
                template,
                children,
                memory,
                retire: match retire {
                    h::Disposition::Keep => Disposal::Keep,
                    h::Disposition::Delete => Disposal::Delete,
                },
            });
        }
        let spread = deploy.spread.map(|h::Spread::Regions(regions)| regions);
        let pitr_days = deploy.keep.as_ref().and_then(|k| k.pitr_days);
        if pitr_days == Some(0) {
            return Err("pitr_days must be positive".into());
        }
        let member = self.member_settings.get(name);
        let group_dir = state.join("groups").join(name);
        let global_workdir = settings.take("deploy.workdir");
        let workdir = member
            .and_then(|m| m.workdir.clone())
            .or(global_workdir)
            .map(PathBuf::from)
            .unwrap_or_else(|| group_dir.clone());
        let global_store = settings.take("deploy.store");
        let store = member
            .and_then(|m| m.store.clone())
            .or(global_store)
            .map(PathBuf::from)
            .unwrap_or_else(|| workdir.join("live"));
        if !workdir.is_absolute() || !store.is_absolute() {
            return Err("host binding paths must be absolute".into());
        }
        let global_listen = settings.take("deploy.listen");
        let listen = member
            .and_then(|m| m.listen.clone())
            .or(global_listen)
            .unwrap_or_else(|| "127.0.0.1:0".into())
            .parse::<std::net::SocketAddr>()?;
        let front_name = |name: String| FrontName {
            challenge: self.challenges.get(&name).cloned(),
            name,
        };
        let mut fronts = Vec::new();
        let routes = deploy.edge_policy.unwrap_or_default();
        let mut args = Vec::new();
        for serve in deploy.serve.into_iter().flatten() {
            match serve {
                h::Serve::Http(names) => {
                    for name in names {
                        let mut policies: Vec<_> = routes
                            .iter()
                            .filter(|r| r.hostname == name)
                            .map(|r| r.policy.clone())
                            .collect();
                        if policies.is_empty() {
                            policies.push(default_route(if routes.is_empty() {
                                h::Exposure::Public
                            } else {
                                h::Exposure::Private
                            }));
                        }
                        for policy in &mut policies {
                            if policy.prefix.as_deref() == Some("/") {
                                policy.prefix = None;
                            }
                        }
                        policies.sort_by(|a, b| a.prefix.cmp(&b.prefix));
                        if !name.starts_with("*.") {
                            args.extend(["--origin".into(), format!("https://{name}")]);
                        }
                        fronts.push(Front {
                            names: vec![front_name(name)],
                            forward: Forward::Http(policies),
                        });
                    }
                }
                h::Serve::Stream(names) => fronts.push(Front {
                    names: names.into_iter().map(&front_name).collect(),
                    forward: Forward::Stream,
                }),
                h::Serve::Turn(names, max) => {
                    if !listen.ip().is_loopback() {
                        return Err("TURN requires a loopback listener for PROXY v2".into());
                    }
                    fronts.push(Front {
                        names: names.into_iter().map(&front_name).collect(),
                        forward: Forward::Turn(max),
                    });
                }
            }
        }
        if !fronts.is_empty() && listen.ip().is_unspecified() {
            return Err("serving a front requires a reachable deploy.listen binding".into());
        }
        args.extend(["--origin".into(), "{origin}".into()]);
        let global_args = settings.take("deploy.arguments");
        if let Some(raw) = member
            .and_then(|m| m.arguments.as_deref())
            .or(global_args.as_deref())
        {
            args.extend(serde_json::from_str::<Vec<String>>(raw)?);
        }
        let global_recordings = settings.take("deploy.recordings");
        let tape_dir = member
            .and_then(|m| m.recordings.clone())
            .or(global_recordings)
            .map(PathBuf::from)
            .unwrap_or_else(|| group_dir.join("recordings"));
        let record = deploy
            .keep
            .and_then(|k| k.recordings_days)
            .map(|days| Record {
                dir: tape_dir.to_string_lossy().into_owned(),
                retention_s: u64::from(days) * 86400,
            });
        settings.finish()?;
        // The host refuses these shapes InvalidRetention (fleet.md "Managed archive
        // enrollment"): a managed archive covers the root's own Store only.
        if pitr_days.is_some() {
            if !classes.is_empty() {
                let params = classes
                    .iter()
                    .map(|c| format!("`{}`", c.param))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "root `{name}`: a root with a managed PITR archive cannot declare Place classes ({params}): the archive covers only the root's own Store, so a restore would miss every class child's Store; remove the `places` classes, or register the root without `pitr_days`"
                )
                .into());
            }
            if record.is_some() {
                return Err(format!(
                    "root `{name}`: a root with a managed PITR archive cannot keep recordings (`recordings_days`): its Place is Bucket-seated, and a Bucket seat has no recording build; remove `recordings_days`, or register the root without `pitr_days`"
                )
                .into());
            }
        }
        // Every root, with or without `pitr_days`: the host seats a Place on its one host.
        if let Some(regions) = spread.as_ref().filter(|r| r.len() > 1) {
            return Err(format!(
                "root `{name}`: declares spread over {} regions; the host cannot apply multi-region spread; declare one region or deploy through a multi-region Fleet",
                regions.len()
            )
            .into());
        }
        use crate::operator::{StackCondition, StackDependency};
        let mut dependencies = Vec::new();
        for condition in deploy.readiness.into_iter().flatten() {
            let (group, condition, optional) = match condition {
                h::Readiness::Started(n) => (n, StackCondition::StackStarted, false),
                h::Readiness::Healthy(n) => (n, StackCondition::StackHealthy, false),
                h::Readiness::Optional(n) => (n, StackCondition::StackStarted, true),
                h::Readiness::CompletedJob(n) => (n, StackCondition::StackCompletedJob, false),
            };
            dependencies.push(StackDependency {
                group,
                condition,
                optional,
            });
        }
        dependencies.extend(
            deploy
                .jobs
                .into_iter()
                .flatten()
                .map(|group| StackDependency {
                    group,
                    condition: StackCondition::StackCompletedJob,
                    optional: false,
                }),
        );
        let tenant = deploy.tenant.unwrap_or_else(|| name.into());
        let trusted = member
            .and_then(|m| m.trusted)
            .or(deploy.trusted)
            .unwrap_or(self.trusted);
        Ok(GroupPlan {
            dependencies,
            job: row["role"] == "Job",
            registration: Registration {
                desired: desired.canonical.clone(),
                name: name.into(),
                tenant,
                listen: listen.to_string(),
                store: store.to_str().ok_or("non-UTF-8 store path")?.into(),
                workdir: workdir.to_str().ok_or("non-UTF-8 workdir")?.into(),
                trusted,
                memory: deploy.memory_bytes,
                args,
                packages,
                classes,
                record,
                fronts,
                assets: None,
                pitr_days,
            },
            desired_digest: desired.digest,
            approvals,
            sealed,
            recipe,
            manifest_digest: self.manifest_digest,
            spread,
            assets: deploy.assets.unwrap_or_default(),
        })
    }
}

fn default_route(exposure: h::Exposure) -> h::EdgePolicy {
    h::EdgePolicy {
        prefix: None,
        exposure,
        methods: vec![],
        allow_query: true,
        trusted_peer: None,
        rate: None,
        concurrent_max: None,
        body_max: None,
        body_timeout_ms: None,
        headers: vec![],
        strip_cookie: false,
    }
}
