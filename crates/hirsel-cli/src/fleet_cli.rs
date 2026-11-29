//! Run the installed simulator or build an explicitly selected Fleet package.
use crate::request::Launch;
use hirsel_cli_args::{CompilerOption as Opt, Request};
use hirsel_core_driver::installation::Installed;
use hirsel_host_tools::compiler_executable;

pub(crate) fn prepare(
    invocation: &mut Request<Opt>,
) -> Result<Option<Launch>, Box<dyn std::error::Error>> {
    let mut forwarded = Vec::new();
    let mut kept = Vec::new();
    let mut has_limit = false;
    for opt in std::mem::take(&mut invocation.options) {
        match opt {
            Opt::FleetHosts(v) => {
                let n: u64 = v.parse().map_err(|_| "--hosts expects a positive u64")?;
                if n == 0 {
                    return Err("--hosts must be positive".into());
                }
                forwarded.push("--hosts".to_owned());
                forwarded.push(v);
            }
            Opt::SimSeed(v) => {
                v.parse::<u64>().map_err(|_| "--seed expects a u64")?;
                forwarded.push("--seed".to_owned());
                forwarded.push(v);
            }
            Opt::FleetRounds(v) => {
                let n: u64 = v.parse().map_err(|_| "--rounds expects a positive u64")?;
                if n == 0 {
                    return Err("--rounds must be positive".into());
                }
                forwarded.push("--rounds".to_owned());
                forwarded.push(v);
            }
            Opt::FleetPlaces(v) => {
                let n: u64 = v.parse().map_err(|_| "--places expects a positive u64")?;
                if n == 0 {
                    return Err("--places must be positive".into());
                }
                forwarded.push("--places".to_owned());
                forwarded.push(v);
            }
            Opt::FleetPartitions(v) => {
                let n: u64 = v
                    .parse()
                    .map_err(|_| "--partitions expects a positive u64")?;
                if n == 0 {
                    return Err("--partitions must be positive".into());
                }
                forwarded.push("--partitions".to_owned());
                forwarded.push(v);
            }
            Opt::FleetPlacement => {
                forwarded.push("--placement".to_owned());
            }
            Opt::Json => {
                forwarded.push("--json".to_owned());
            }
            Opt::Setting(ref setting) if setting.starts_with("build.root_limit=") => {
                has_limit = true;
                kept.push(opt);
            }
            other => kept.push(other),
        }
    }
    invocation.arguments.extend(forwarded);
    if invocation.positional.is_none() {
        let installed = Installed::discover(&compiler_executable()?)?
            .ok_or("fleet sim requires an installed toolchain or an explicit package directory")?;
        if !kept.is_empty() {
            return Err("fleet sim build options require an explicit package directory".into());
        }
        let helper = installed.libexec("fleet_sim");
        if !helper.is_file() {
            return Err(format!(
                "fleet sim: installed simulator is missing at {}",
                helper.display()
            )
            .into());
        }
        return Ok(Some(Launch {
            image: helper.clone(),
            argv: std::iter::once(helper.into_os_string())
                .chain(invocation.arguments.drain(..).map(Into::into))
                .collect(),
            env: Vec::new(),
            mode: crate::tape_cli::outputs::Mode::Run,
            keep: None,
        }));
    }
    if !has_limit {
        kept.push(Opt::Setting("build.root_limit=536870912".to_owned()));
    }
    kept.push(Opt::Entry("hirsel.ai/fleet@1/fleet_sim/main".to_owned()));
    for grant in ["Clock", "Tasks", "Stdout", "Stderr"] {
        kept.push(Opt::Grant(grant.to_owned()));
    }
    invocation.options = kept;
    Ok(None)
}
