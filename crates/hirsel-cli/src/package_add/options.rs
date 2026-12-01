// `hirsel add`'s command line: the SOURCE forms and the options (packages.md section 11).

use super::{Failure, git};
use hirsel_cli_args::{AddOption as Opt, Request};
use hirsel_pkg::package_content::{Id, Root};
use hirsel_pkg::package_store::PackageStore;
use std::path::PathBuf;

/// A refused SOURCE: `first`, then every accepted form with one example.
pub(super) fn refused(first: &str) -> Failure {
    format!("{first}\n{}", hirsel_cli_args::ADD_SOURCES.trim_end()).into()
}

pub(crate) enum Source {
    Registry(hirsel_pkg::registry_select::Query),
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
        } else if text.contains("://") {
            Err(refused(&format!("{text} is not a SOURCE form")))
        } else if text.ends_with(".hpkg") {
            Ok(Self::Archive(text))
        } else if let Some(query) = hirsel_pkg::registry_select::Query::parse(&text)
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
    pub(super) source: Source,
    pub(super) expected: Option<Root>,
    pub(super) store: PackageStore,
    pub(super) alias: Option<String>,
    pub(super) workspace: bool,
    pub(super) plan: bool,
}

impl Options {
    pub(super) fn read(invocation: Request<Opt>) -> Result<Self, Failure> {
        let mut settings = crate::launch_settings::Assignments::default();
        let mut expected = None;
        let mut store = None;
        let mut alias = None;
        let mut workspace = false;
        let mut plan = false;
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
                Opt::AddWorkspace => workspace = true,
                Opt::PackagePlan => plan = true,
                Opt::Json => {}
                Opt::PackageStore(value) => store = Some(PathBuf::from(value)),
            }
        }
        let source = Source::parse(invocation.positional.ok_or("add requires SOURCE")?)?;
        if expected.is_some()
            && matches!(
                source,
                Source::Store(_) | Source::Toolchain(_) | Source::Member(_) | Source::Registry(_)
            )
        {
            return Err("--root applies to a fetched source".into());
        }
        Ok(Self {
            source,
            expected,
            store: PackageStore::with_transport(
                store,
                hirsel_pkg::package_lock::Mode::Update.transport(),
            )?
            .bind_registry(settings)?,
            alias,
            workspace,
            plan,
        })
    }
}
