// `hirsel add`'s command line: the SOURCE forms and the options (packages.md section 11).

use super::{Failure, git};
use hirsel_cli_args::{AddOption as Opt, Request};
use hirsel_pkg::package_content::{Id, Root};
use hirsel_pkg_registry::package_sources::PackageSources;
use std::path::PathBuf;

/// A refused SOURCE: `first`, then every accepted form with one example.
pub(super) fn refused(first: &str) -> Failure {
    format!("{first}\n{}", hirsel_cli_args::ADD_SOURCES.trim_end()).into()
}

pub(crate) enum Source {
    Registry(hirsel_pkg_registry::registry_select::Query),
    Archive(String),
    Url(String),
    Git(git::Request),
    Store(Root),
    Toolchain(Id),
    Member(String),
}

impl Source {
    pub(crate) fn parse(text: String) -> Result<Self, Failure> {
        if text.starts_with("https://") {
            Ok(Self::Url(text))
        } else if text.starts_with("git+") {
            Ok(Self::Git(git::Request::parse_git(&text)?))
        } else if text.starts_with("github:") {
            Ok(Self::Git(git::Request::parse_github(&text)?))
        } else if text.starts_with("sha256:") {
            Ok(Self::Store(Root::parse(&text).ok_or_else(|| {
                refused(&format!(
                    "{text}: expected sha256: followed by 64 lowercase hex digits"
                ))
            })?))
        } else if (text.starts_with('/') || text.starts_with("./") || text.starts_with("../"))
            && text.contains('@')
        {
            Ok(Self::Git(git::Request::parse_path(&text)?))
        } else if text.contains("://") {
            Err(refused(&format!("{text} is not a SOURCE form")))
        } else if text.ends_with(".hpkg") {
            Ok(Self::Archive(text))
        } else if let Some(query) = hirsel_pkg_registry::registry_select::Query::parse(&text)
            .map_err(|error| refused(&format!("{text}: {error}")))?
        {
            Ok(Self::Registry(query))
        } else if let Some((name, major)) = text.split_once('@')
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && !major.is_empty()
            && major.bytes().all(|b| b.is_ascii_digit())
        {
            let major = major
                .parse()
                .map_err(|_| refused(&format!("{text}: the major does not fit in 32 bits")))?;
            Ok(Self::Toolchain(Id {
                name: name.to_owned(),
                major,
            }))
        } else {
            Ok(Self::Member(text))
        }
    }
}

pub(super) struct Options {
    pub(super) sources: Vec<Source>,
    pub(super) expected: Option<Root>,
    pub(super) store: PackageSources,
    pub(super) libraries: Option<PathBuf>,
    pub(super) alias: Option<String>,
    pub(super) workspace: bool,
    pub(super) plan: bool,
    /// The ceiling `--allow` names: the only authority `add` ever writes into a binding.
    pub(super) allow: u32,
}

/// `--allow Net,Clock` as a grant mask. Each name is a launch grant kind, named once.
fn allow_mask(value: &str) -> Result<u32, Failure> {
    hirsel_pkg::package_manifest::capability_mask(value)
        .map_err(|error| format!("--allow: {error}").into())
}

/// The `--allow` spelling of a ceiling, in grant order.
pub(crate) fn allow_text(mask: u32) -> String {
    hirsel_core_driver::reachability::authority::card::names(mask).join(",")
}

impl Options {
    pub(super) fn read(invocation: Request<Opt>, json: bool) -> Result<Self, Failure> {
        let mut settings = hirsel_config_schema::launch::Assignments::default();
        let mut expected = None;
        let mut store = None;
        let mut libraries = None;
        let mut alias = None;
        let mut workspace = false;
        let mut plan = false;
        let mut allow = 0;
        let mut offline = false;
        for option in invocation.options {
            match option {
                Opt::Locked | Opt::Frozen => {
                    let flag = if option == Opt::Locked {
                        "--locked"
                    } else {
                        hirsel_pkg::package_lock::FROZEN_FLAG
                    };
                    return Err(
                        format!("hirsel.hcfg needs to be updated but {flag} was passed").into(),
                    );
                }
                Opt::Setting(value) => settings.insert(&value)?,
                Opt::AddRoot(value) => {
                    expected = Some(
                        Root::parse(&value)
                            .ok_or("--root requires sha256: followed by 64 lowercase hex digits")?,
                    );
                }
                Opt::AddAs(value) => {
                    if !hirsel_pkg::package_manifest::name::alias(&value) {
                        return Err(format!("{value:?} is not a dependency alias").into());
                    }
                    alias = Some(value);
                }
                Opt::AddAllow(value) => allow = allow_mask(&value)?,
                Opt::AddWorkspace => workspace = true,
                Opt::PackagePlan => plan = true,
                Opt::Offline => offline = true,
                Opt::Json => {}
                Opt::PackageStore(value) => store = Some(PathBuf::from(value)),
                Opt::Libraries(value) => libraries = Some(PathBuf::from(value)),
            }
        }
        let first = invocation.positional.ok_or("add requires SOURCE")?;
        let sources = std::iter::once(first)
            .chain(invocation.arguments)
            .map(Source::parse)
            .collect::<Result<Vec<_>, _>>()?;
        if sources.len() > 1 && (alias.is_some() || expected.is_some()) {
            return Err("--as and --root require a single SOURCE".into());
        }
        for source in &sources {
            let instead = match source {
                Source::Registry(_) => Some(
                    "a registry release is bound to its logged root, so name it exactly as NAME@VERSION",
                ),
                Source::Store(_) => Some("a sha256: source already names its root"),
                Source::Toolchain(_) | Source::Member(_) => {
                    Some("a toolchain package or member fetches nothing")
                }
                Source::Url(_) | Source::Archive(_) | Source::Git(_) => None,
            };
            if allow != 0 && matches!(source, Source::Toolchain(_)) {
                return Err("--allow: a toolchain binding takes no authority".into());
            }
            if let (Some(_), Some(instead)) = (expected, instead) {
                return Err(format!(
                    "--root applies to a fetched source: an https:// URL, a .hpkg archive, or a git+https://, git+file://, PATH@COMMIT or github: source; {instead}"
                )
                .into());
            }
        }
        Ok(Self {
            sources,
            expected,
            store: PackageSources::with_transport(
                store,
                crate::progress::transport(
                    "add",
                    hirsel_pkg::package_lock::Mode {
                        locked: false,
                        offline,
                    },
                    json,
                ),
            )?
            .bind_registry(settings)?,
            libraries,
            alias,
            workspace,
            plan,
            allow,
        })
    }

    /// A cooldown refusal names the exact add that takes its youngest eligible release now.
    pub(super) fn cooldown(&self, error: Failure) -> Failure {
        use hirsel_pkg_registry::registry_select::{RegistryCooldown, age_text};
        let Some(young) = error.downcast_ref::<RegistryCooldown>() else {
            return error;
        };
        let (version, age) = &young.youngest;
        let mut command = format!("hirsel add {}@{version}", young.package);
        if let Some(alias) = &self.alias {
            command.push_str(&format!(" --as {alias}"));
        }
        if self.workspace {
            command.push_str(" --workspace");
        }
        hirsel_cli_output::Failure::blocked(
            hirsel_envelope::RefusalCode::RegistryCooldown,
            &format!(
                "{young}.\n{} {version} was published {} ago.\nTo take it now: {command}",
                young.package,
                age_text(*age)
            ),
        )
        .into()
    }
}
