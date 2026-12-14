use hirsel_cli_args::CompilerOption as Opt;
use hirsel_core_ids::sim_token::{SimRunConfig, SimScheduleToken};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub(crate) struct SimCliFlags {
    pub(crate) skew: Option<String>,
    pub(crate) strategy: Option<String>,
    pub(crate) minimize: Option<bool>,
    pub(crate) replay: Option<SimScheduleToken>,
    pub(crate) allow_build_drift: bool,
    pub(crate) allow_host_grants: bool,
}

impl SimCliFlags {
    pub(crate) fn any_explicit(&self) -> bool {
        self.skew.is_some()
            || self.strategy.is_some()
            || self.minimize.is_some()
            || self.replay.is_some()
            || self.allow_build_drift
            || self.allow_host_grants
    }

    pub(crate) fn parse_skew(&mut self, value: String) -> Result<(), String> {
        if !matches!(value.as_str(), "off" | "bounded" | "adversarial") {
            return Err(format!(
                "--sim-skew expects off, bounded, or adversarial (got `{value}`)"
            ));
        }
        self.skew = Some(value);
        Ok(())
    }

    pub(crate) fn parse_strategy(&mut self, value: String) -> Result<(), String> {
        if !matches!(
            value.as_str(),
            "pct" | "pct2" | "pct3" | "pct4" | "uniform" | "adversarial"
        ) {
            return Err(format!(
                "--sim-strategy expects pct, pct2, pct3, pct4, uniform, or adversarial (got `{value}`)"
            ));
        }
        self.strategy = Some(value);
        Ok(())
    }

    pub(crate) fn set_minimize(&mut self, value: bool) -> Result<(), String> {
        if let Some(prev) = self.minimize
            && prev != value
        {
            return Err("choose one of --sim-minimize and --no-sim-minimize".into());
        }
        self.minimize = Some(value);
        Ok(())
    }

    pub(crate) fn parse_replay(&mut self, value: &str) -> Result<(), String> {
        self.replay = Some(SimScheduleToken::parse(value)?);
        Ok(())
    }

    pub(crate) fn handle(&mut self, option: Opt) -> Result<(), String> {
        match option {
            Opt::SimSkew(v) => self.parse_skew(v),
            Opt::SimStrategy(v) => self.parse_strategy(v),
            Opt::SimMinimize => self.set_minimize(true),
            Opt::NoSimMinimize => self.set_minimize(false),
            Opt::SimReplay(v) => self.parse_replay(&v),
            Opt::AllowBuildDrift => {
                self.allow_build_drift = true;
                Ok(())
            }
            Opt::AllowHostGrants => {
                self.allow_host_grants = true;
                Ok(())
            }
            _ => unreachable!("only sim options are routed to SimCliFlags::handle"),
        }
    }

    pub(crate) fn validate(
        &self,
        test_sim: bool,
        test_seed: &mut Option<u64>,
        test_seeds: Option<u64>,
        seed_base: Option<u64>,
    ) -> Result<bool, String> {
        let mut test_sim = test_sim;
        if let Some(token) = &self.replay {
            if test_seed.is_some() || test_seeds.is_some() || seed_base.is_some() {
                return Err(
                    "--sim-replay supplies its own seed and conflicts with --seed, --seeds, and --seed-base"
                        .into(),
                );
            }
            test_sim = true;
            *test_seed = Some(token.root_seed);
        }
        if self.allow_build_drift && self.replay.is_none() {
            return Err("--allow-build-drift requires --sim-replay TOKEN".into());
        }
        if !test_sim && self.any_explicit() {
            return Err(
                "--sim-skew, --sim-strategy, --sim-minimize, --no-sim-minimize, and --allow-host-grants require --sim"
                    .into(),
            );
        }
        Ok(test_sim)
    }

    pub(crate) fn into_run_config(self) -> SimRunConfig {
        let skew = self
            .skew
            .or_else(|| self.replay.as_ref().map(|t| t.skew_mode.clone()));
        SimRunConfig {
            sim_world: true,
            skew,
            strategy: self.strategy,
            minimize: self.minimize.unwrap_or(true),
            replay: self.replay,
            allow_build_drift: self.allow_build_drift,
            allow_host_grants: self.allow_host_grants,
        }
    }
}

pub(crate) fn archive_has_sim_world(path: &Path) -> bool {
    const MARKER: &[u8] = b"hirsel_core_sim_world_runtime";
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    bytes.windows(MARKER.len()).any(|w| w == MARKER)
}

pub(crate) fn discover_sim_world_runtime(current: Option<&Path>) -> Option<PathBuf> {
    if let Some(env_path) = std::env::var_os("HIRSEL_CORE_RT_SIM_ARCHIVE")
        && !env_path.is_empty()
    {
        let path = PathBuf::from(env_path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(dir) = current.and_then(Path::parent) {
        for name in [
            "libhirsel_core_rt_sim_world.a",
            "core-driver-sim-world-runtime-pic.a",
        ] {
            let candidate = dir.join(name);
            if candidate.is_file() && archive_has_sim_world(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

pub(crate) fn resolve_sim_world(
    sim_flags: &SimCliFlags,
    sim_providers: &hirsel_pkg::grant::SimProviders,
    eligible: bool,
    explicit_runtime: bool,
    runtime: &mut Option<PathBuf>,
) -> Result<(bool, bool), String> {
    let required =
        sim_flags.any_explicit() || sim_providers.net.is_some() || sim_providers.fs.is_some();
    if !eligible {
        if required {
            return Err(
                "cross-Unit --sim options cannot be combined with recording, charge observation, --fail-each, or --property-corpus"
                    .into(),
            );
        }
        return Ok((false, false));
    }
    if explicit_runtime {
        let has_sim = runtime.as_deref().is_some_and(archive_has_sim_world);
        if required && !has_sim {
            return Err(
                "--sim-skew, --sim-strategy, --sim-minimize, --sim-replay, --allow-host-grants, and SimNet/SimFs require a sim-world runtime archive"
                    .into(),
            );
        }
        return Ok((has_sim, false));
    }
    if let Some(sim_rt) = discover_sim_world_runtime(runtime.as_deref()) {
        *runtime = Some(sim_rt);
        return Ok((true, true));
    }
    if required {
        return Err(
            "no sim-world runtime archive available (set HIRSEL_CORE_RT_SIM_ARCHIVE or pass --runtime with a sim-world archive)"
                .into(),
        );
    }
    Ok((false, false))
}

pub(crate) fn apply_sim_world(
    options: &mut hirsel_core_driver::native::NativeOptions,
    sim_world: bool,
    sim_flags: &SimCliFlags,
) {
    if sim_world {
        options.sim_providers.sim_world = true;
        options.standalone = true;
        options.sim_config = Some(sim_flags.clone().into_run_config());
    }
}
