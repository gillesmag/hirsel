//! The Actions lookup key partitions candidate depot directories. Record admission uses
//! the build's own compiler keys and the consumer's current builder policy.
use hirsel_cli_args::{CacheOption, Request};
use hirsel_core_driver::Backend;
use hirsel_core_driver::store::remote::{self, Capabilities};
use hirsel_distribution::Digest;
use hirsel_pkg::package_lock::Lock;
use hirsel_pkg::package_workspace::Workspace;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

type Error = Box<dyn std::error::Error>;

#[derive(Clone, Serialize)]
pub(crate) struct CacheKey<'a> {
    pub format: &'a str,
    pub store_version: u32,
    pub builders: BTreeSet<String>,
    pub checkers: BTreeSet<String>,
    pub compiler: &'a str,
    pub host: &'a str,
    pub archive: Option<Digest>,
    pub targets: BTreeSet<String>,
    pub settings: Digest,
    pub lock: Digest,
}

impl CacheKey<'_> {
    pub(crate) fn digest(&self) -> Result<Digest, serde_json::Error> {
        Ok(Digest::of(&serde_json::to_vec(self)?))
    }
}

fn info(cap: Capabilities, options: Vec<CacheOption>) -> Result<serde_json::Value, Error> {
    use hirsel_config_schema::launch::{self, Assignments};
    let mut directory = PathBuf::from(".");
    let mut targets = BTreeSet::new();
    let mut assignments = Assignments::default();
    let mut release = false;
    let mut backend = None;
    for option in options {
        match option {
            CacheOption::WorkingDirectory(dir) => directory = dir.into(),
            CacheOption::Target(target) => {
                if hirsel_core_layout::Target::from_triple(&target).is_none()
                    && target != "wasm32-unknown-unknown"
                {
                    return Err(format!("unknown target {target}").into());
                }
                targets.insert(target);
            }
            CacheOption::Release => release = true,
            CacheOption::Backend(engine) => backend = Some(engine.parse::<Backend>()?),
            CacheOption::Setting(value) => assignments.insert(&value)?,
            CacheOption::Json => {}
        }
    }
    if targets.is_empty() {
        targets.insert(cap.host.to_owned());
    }
    let overrides = (
        assignments.number(launch::BUILD_ROOT)?,
        assignments.number(launch::STACK_RESERVE)?,
        assignments.number(launch::PLACE_BYTES)?,
        assignments.recording()?,
    );
    assignments.finish()?;
    let archive = crate::operator_cli::upgrade::resolve_install(false)?
        .receipt
        .map(|(_, receipt)| receipt.archive_sha256);
    let workspace = Workspace::discover_for(&directory, false)?;
    let mut builders = cap.trusted_builders.clone();
    builders.extend(cap.signer.iter().cloned());
    let mut key = None;
    if let Some(workspace) = workspace
        && !builders.is_empty()
        && let Some(lock) = Lock::capture(&workspace)?
    {
        let members: BTreeMap<_, _> = workspace
            .members
            .iter()
            .map(|(id, member)| {
                let settings = &member.package.launch;
                (
                    id.to_string(),
                    (settings.root_limit, settings.n_place, settings.recording),
                )
            })
            .collect();
        let engine = backend.unwrap_or(if release {
            Backend::Llvm
        } else {
            Backend::Cranelift
        });
        let settings = Digest::of(&serde_json::to_vec(&(engine, release, overrides, members))?);
        key = Some(
            CacheKey {
                format: cap.format,
                store_version: cap.store_version,
                builders,
                checkers: cap.trusted_checkers.clone(),
                compiler: &cap.compiler,
                host: cap.host,
                archive,
                targets,
                settings,
                lock: Digest::of(&lock.bytes),
            }
            .digest()?,
        );
    }
    let mut result = serde_json::to_value(&cap)?;
    result["host_archive_sha256"] = serde_json::to_value(archive)?;
    result["cache_key"] = serde_json::to_value(key)?;
    Ok(result)
}

pub(crate) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: Request<CacheOption>,
) -> Result<i32, Error> {
    let config = hirsel_pkg::user_config::load()?.and_then(|c| c.cache);
    let capabilities = remote::info(compiler, config)?;
    println!("{}", info(capabilities, request.options)?);
    Ok(0)
}
