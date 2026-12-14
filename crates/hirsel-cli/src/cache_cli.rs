use hirsel_cli_args::{CacheOption, Request};
use hirsel_core_driver::native::Backend;
use hirsel_core_driver::remote::{self, Capabilities};
use hirsel_core_layout::BuildTarget;
use hirsel_distribution::Digest;
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::package_lock::Lock;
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
    pub testers: BTreeSet<String>,
    pub namespace: Option<String>,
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
    let mut goal = None;
    let mut backend = None;
    for option in options {
        match option {
            CacheOption::WorkingDirectory(dir) => directory = dir.into(),
            CacheOption::Target(target) => {
                let target = BuildTarget::from_cli(&target)
                    .ok_or_else(|| format!("unknown target {target}"))?;
                targets.insert(target.triple().to_owned());
            }
            CacheOption::OptGoal(value) => goal = Some(value.parse()?),
            CacheOption::Release => release = true,
            CacheOption::Backend(engine) => backend = Some(engine.parse::<Backend>()?),
            CacheOption::Setting(value) => assignments.insert(&value)?,
            CacheOption::Json => {}
            _ => unreachable!("cache info options"),
        }
    }
    if targets.is_empty() {
        targets.insert(cap.host.to_owned());
    }
    let mut profiles = BTreeMap::new();
    for target in &targets {
        let selection = if target == BuildTarget::Wasm32.triple() {
            if release {
                return Err("--release is unavailable for compute: omit for the default speed goal or use --opt-goal size".into());
            }
            if backend == Some(Backend::Cranelift) {
                return Err("compute requires LLVM".into());
            }
            (
                Backend::Llvm,
                goal.unwrap_or(hirsel_core_ids::CodegenProfile::Speed),
            )
        } else {
            Backend::resolve(backend, release, goal)
        };
        profiles.insert(target.clone(), selection);
    }
    let overrides = (
        assignments.number(launch::BUILD_ROOT)?,
        assignments.number(launch::STACK_RESERVE)?,
        assignments.number(launch::PLACE_BYTES)?,
        assignments.recording()?,
        launch::native_instance_limit(&mut assignments)?,
    );
    assignments.finish()?;
    let archive = crate::operator_cli::upgrade::resolve_install(false)?
        .receipt
        .map(|(_, receipt)| receipt.archive_sha256);
    let workspace = Workspace::discover_for(&directory, false)?;
    let mut builders = cap.trusted_builders.clone();
    if let Some(signer) = &cap.signer
        && !(cap.trusted_testers.iter()).any(|tester| tester.split(':').next() == Some(signer))
        && !cap.trusted_checkers.contains(signer)
    {
        builders.insert(signer.clone());
    }
    let mut key = None;
    if let Some(workspace) = workspace
        && !(builders.is_empty()
            && cap.trusted_checkers.is_empty()
            && cap.trusted_testers.is_empty())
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
        let settings = Digest::of(&serde_json::to_vec(&(
            "codegen.v1",
            &profiles,
            release && overrides.0.is_none() && members.values().any(|(root, _, _)| root.is_none()),
            overrides,
            members,
        ))?);
        key = Some(
            CacheKey {
                format: cap.format,
                store_version: cap.store_version,
                builders,
                checkers: cap.trusted_checkers.clone(),
                testers: cap.trusted_testers.clone(),
                namespace: cap.namespace.clone(),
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
    result["codegen"] = serde_json::to_value(profiles)?;
    result["host_archive_sha256"] = serde_json::to_value(archive)?;
    let prefix = format!(
        "hirsel-{}-{}-{}-",
        cap.format, cap.store_version, cap.compiler
    );
    result["export_key"] = serde_json::to_value(key.map(|key| format!("{prefix}{key}")))?;
    result["restore_prefix"] = prefix.into();
    result["store"] = serde_json::to_value(hirsel_config_schema::user_config::compiler_store()?)?;
    result["capacity"] =
        hirsel_store::collect::capacity(&hirsel_config_schema::user_config::compiler_store()?)?
            .into();
    result["cache_key"] = serde_json::to_value(key)?;
    Ok(result)
}

pub(crate) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: Request<CacheOption>,
) -> Result<i32, Error> {
    use hirsel_config_schema::user_config::CacheDir;
    use hirsel_store::collect;
    use std::{path::Path, time::Duration};
    if request.command.name == "cache gc" {
        let explicit = request
            .options
            .iter()
            .any(|o| matches!(o, CacheOption::GcTestReports));
        let test_cache = request.options.iter().find_map(|o| match o {
            CacheOption::TestCache(path) => Some(Path::new(path)),
            _ => None,
        });
        if explicit {
            if request
                .options
                .iter()
                .any(|o| matches!(o, CacheOption::GcMaxBytes(_) | CacheOption::GcCapacity(_)))
            {
                return Err(
                    "--test-reports cannot be combined with --max-bytes or --capacity".into(),
                );
            }
            let default;
            let root = match test_cache {
                Some(path) => path,
                None => {
                    default = collect::user()?;
                    &default
                }
            };
            let reports = collect::gc_test_reports(root)?;
            println!(
                "{} test reports removed ({} bytes); {} active reports skipped ({} bytes)",
                reports.removed.entries,
                reports.removed.bytes,
                reports.active.entries,
                reports.active.bytes
            );
            return Ok(0);
        }
        if test_cache.is_some() {
            return Err("cache gc --test-cache requires --test-reports".into());
        }
    }
    let root = collect::user()?;
    let json = request
        .options
        .iter()
        .any(|o| matches!(o, CacheOption::Json));
    let max = request
        .options
        .iter()
        .find_map(|o| match o {
            CacheOption::MaxBytes(value) | CacheOption::GcMaxBytes(value) => {
                Some(value.parse::<u64>())
            }
            _ => None,
        })
        .transpose()?;
    let resize = request
        .options
        .iter()
        .find_map(|o| match o {
            CacheOption::GcCapacity(value) => Some(value.parse::<u64>()),
            _ => None,
        })
        .transpose()?;
    if resize.is_some() && max.is_some() {
        return Err("--capacity cannot be combined with --max-bytes".into());
    }
    if let Some(capacity) = resize {
        hirsel_store::Store::cas(&root)?.set_capacity(capacity)?;
    }
    match request.command.name {
        "cache stats" => {
            let mut stats = serde_json::Map::new();
            for class in CacheDir::ALL {
                let value = match class {
                    CacheDir::Store => serde_json::to_value(collect::stats(&root)?)?,
                    CacheDir::Packages | CacheDir::GuestArchives => {
                        serde_json::to_value(collect::usage(&class.path()?)?)?
                    }
                };
                stats.insert(class.name().into(), value);
            }
            if json {
                let mut env = hirsel_cli_output::Envelope::read("cache stats");
                env.set_result(serde_json::Value::Object(stats));
                env.render(true);
            } else {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            }
        }
        "cache gc" => {
            let images = max.unwrap_or(collect::image_capacity()?);
            let mut freed = 0;
            for class in CacheDir::ALL {
                freed += match class {
                    CacheDir::Store => {
                        let store =
                            collect::gc(&root, max.unwrap_or(collect::capacity(&root)?), images)?;
                        if store.dead.entries > 0 {
                            println!(
                                "{} dead store root entries removed ({} bytes)",
                                store.dead.entries, store.dead.bytes
                            );
                        }
                        let passes = &store.passes;
                        if passes.locks + passes.expired + passes.disputes > 0 {
                            println!(
                                "{} stale test locks swept, {} disputes expired, {} held",
                                passes.locks, passes.expired, passes.disputes
                            );
                        }
                        if store.protected_reports != 0 || store.over_capacity != 0 {
                            println!(
                                "{} protected test report bytes kept; {} store bytes remain over capacity",
                                store.protected_reports, store.over_capacity
                            );
                        }
                        store.freed
                    }
                    // A lockfile may pin any fetched package: none is collected.
                    CacheDir::Packages => 0,
                    CacheDir::GuestArchives => collect::gc_archives(&class.path()?, images)?,
                };
            }
            println!("{freed} bytes freed");
        }
        "cache clean" => collect::clean_cache()?,
        "cache export" => {
            let dest = request.positional.ok_or("cache export requires DIR")?;
            let age = request
                .options
                .iter()
                .find_map(|o| match o {
                    CacheOption::OlderThan(age) => Some(age.as_str()),
                    _ => None,
                })
                .map(|age| -> Result<Duration, Error> {
                    if let Some(days) = age.strip_suffix('d') {
                        return Ok(Duration::from_secs(
                            days.parse::<u64>()?
                                .checked_mul(86400)
                                .ok_or("age too large")?,
                        ));
                    }
                    hirsel_cli_args::wait_duration(age)
                        .map_err(|_| "invalid --older-than duration".into())
                })
                .transpose()?;
            let config = hirsel_config_schema::user_config::load()?
                .and_then(|c| c.cache)
                .ok_or("cache export requires a file depot")?;
            remote::export(
                compiler,
                config,
                Path::new(&dest),
                max.unwrap_or(u64::MAX),
                age,
            )?;
        }
        "cache info" => {
            let config = hirsel_config_schema::user_config::load()?.and_then(|c| c.cache);
            let value = info(remote::info(compiler, config)?, request.options)?;
            if json {
                let mut env = hirsel_cli_output::Envelope::read("cache info");
                env.set_result(value);
                env.render(true);
            } else {
                println!("{value:#}");
            }
        }
        "cache verdict get" | "cache verdict put" => return crate::verdict_cli::run(request),
        _ => unreachable!("cache command"),
    }
    Ok(0)
}
