//! Host configuration projected from the toolchain-owned data schemas.
use super::{Error, finite::Failure};
use crate::operator::{
    ClassLine, ClassTemplate, Disposal, Forward, Front, FrontChallenge, FrontName, OpenLine,
    Record, Registration,
};
use hirsel_config_schema::{
    Config,
    host_v1::{self as h, Grant as G, NetRule as N},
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

pub(super) fn group(path: &Path) -> Result<(Registration, Vec<String>), Failure> {
    let g: h::Group = decode(std::fs::File::open(path).map_err(Failure::io)?)?;
    let parent = path.parent().unwrap_or(Path::new("."));
    let absolute = |s: String| -> Result<String, Error> {
        let p: PathBuf = std::path::absolute(parent.join(s))?;
        Ok(p.into_os_string()
            .into_string()
            .map_err(|_| "path must be UTF-8")?)
    };
    let make = || -> Result<_, Error> {
        let record = match (g.tape, g.recording_policy) {
            (None, None) => None,
            (Some(tape), Some(policy)) => Some(Record {
                dir: absolute(tape.dir)?,
                retention_s: crate::launch_settings::RETENTION.check(policy.retention_days)?
                    * 86_400,
            }),
            _ => return Err(
                "a tape destination and host.recording.retention_days must be supplied together"
                    .into(),
            ),
        };
        let names = |names: Vec<h::FrontName>| {
            names
                .into_iter()
                .map(|name| FrontName {
                    name: name.name,
                    challenge: name.challenge.map(|challenge| match challenge {
                        h::FrontChallenge::Http01 => FrontChallenge::Http01,
                        h::FrontChallenge::TlsAlpn01 => FrontChallenge::TlsAlpn01,
                        h::FrontChallenge::Dns01 => FrontChallenge::Dns01,
                    }),
                })
                .collect()
        };
        let front = g.front.map(|f| match f {
            h::Front::Http(declared, routes) => Front {
                names: names(declared),
                forward: Forward::Http(routes),
            },
            h::Front::Stream(declared) => Front {
                names: names(declared),
                forward: Forward::Stream,
            },
            h::Front::Turn(declared, lifetime_max_s) => Front {
                names: names(declared),
                forward: Forward::Turn(lifetime_max_s),
            },
        });
        let root = |v: &String| {
            hirsel_pkg::package_content::Root::parse(v)
                .map(|r| r.0)
                .ok_or("invalid package root")
        };
        let packages = g
            .package_roots
            .iter()
            .map(root)
            .collect::<Result<Vec<_>, _>>()?;
        let mut classes: Vec<ClassLine> = Vec::new();
        for class in g.places {
            let (param, template, grants, children, memory, retire) = match class {
                h::PlaceClass::Class {
                    param,
                    template,
                    grants,
                    children,
                    memory_bytes,
                    retire,
                } => {
                    let template = hex::decode(&template)
                        .and_then(|v| <[u8; 32]>::try_from(v).ok())
                        .ok_or("a Place class template is a recipe hash of 64 hex digits")?;
                    let template = ClassTemplate::Fixed(template);
                    (param, template, grants, children, memory_bytes, retire)
                }
                h::PlaceClass::Open {
                    param,
                    package_roots,
                    grants,
                    children,
                    templates,
                    memory_bytes,
                    retire,
                } => {
                    let package_roots = package_roots
                        .iter()
                        .map(root)
                        .collect::<Result<Vec<_>, _>>()?;
                    let template = ClassTemplate::Open(OpenLine {
                        package_roots,
                        templates,
                    });
                    (param, template, grants, children, memory_bytes, retire)
                }
            };
            if classes.iter().any(|c| c.param == param) {
                return Err(format!("two Place classes bind parameter `{param}`").into());
            }
            classes.push(ClassLine {
                param,
                template,
                grants: lines(grants),
                children,
                memory,
                retire: match retire {
                    h::Retire::Keep => Disposal::Keep,
                    h::Retire::Delete => Disposal::Delete,
                },
            });
        }
        Ok((
            Registration {
                name: g.name,
                tenant: g.tenant,
                workdir: absolute(g.workdir)?,
                trusted: g.trusted,
                listen: g.listen,
                store: absolute(g.store)?,
                memory: g.memory_bytes,
                args: g.args,
                record,
                front,
                packages,
                classes,
            },
            lines(g.grants),
        ))
    };
    make().map_err(|e| Failure::input("create", e))
}
