use std::cell::Cell;
use std::ffi::OsString;
use std::fs::File;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::Duration;

use hirsel_cli_args::{
    AttachOption, CompilerOption, ProfileExportOption, ProfileQueryOption, Request,
};
use hirsel_core_ids::prof_job::{self, By, Group, Job, Outcome, Query};
use hirsel_core_ids::prof_settings::{self as prof, MemMode};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

use crate::launch_settings::{Assignments, merge};

const LINUX_SAMPLER: bool = match hirsel_core_driver::host::HOST_TARGET.os() {
    hirsel_core_layout::Os::Linux => true,
    hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => false,
};

struct Sampling {
    memory: prof::Memory,
    out: PathBuf,
    freq: u64,
    pmu: Option<String>,
    kernel: bool,
    stack_bytes: Option<u32>,
}

impl Default for Sampling {
    fn default() -> Self {
        Self {
            out: "profile.hprof".into(),
            freq: prof::CPU_HZ.default,
            memory: Default::default(),
            pmu: None,
            kernel: false,
            stack_bytes: None,
        }
    }
}

impl Sampling {
    fn bind(&mut self, mut cli: Assignments, replay: bool, mem: Option<MemMode>) -> Result<()> {
        if std::env::var_os("HIRSEL_PROFILE_MEM_ENTRIES").is_some() {
            return Err("unknown observation setting HIRSEL_PROFILE_MEM_ENTRIES".into());
        }
        let config = hirsel_config_schema::user_config::load()?;
        let file = config
            .as_ref()
            .and_then(|c| c.host.as_ref())
            .and_then(|h| h.prof.as_ref());
        let mut read = |field: hirsel_core_ids::setting::Field,
                        file: Option<u64>,
                        applies: bool|
         -> Result<Option<u64>> {
            let value = cli
                .take(field.key)
                .map(|text| {
                    text.parse::<u64>()
                        .map_err(|_| format!("{} requires a u64", field.key))
                })
                .transpose()?;
            let value = merge(field.key, value, file)?;
            if value.is_some() && !applies {
                return Err(format!("{} is unavailable for this observer", field.key).into());
            }
            Ok(value.map(|n| field.check(n)).transpose()?)
        };
        self.freq = read(prof::CPU_HZ, file.and_then(|f| f.cpu_hz), !replay)?
            .unwrap_or(prof::CPU_HZ.default);
        self.stack_bytes = read(
            prof::STACK_BYTES,
            file.and_then(|f| f.stack_bytes),
            !replay && LINUX_SAMPLER,
        )?
        .map(|n| n as u32);
        if self.stack_bytes.is_some_and(|n| !n.is_multiple_of(8)) {
            return Err("host.prof.stack_bytes must be a multiple of eight".into());
        }
        let live = !replay && mem == Some(MemMode::Sampled) && LINUX_SAMPLER;
        let budgets = replay && mem.is_some();
        let rss_ms =
            read(prof::RSS_MS, file.and_then(|f| f.rss_ms), live)?.unwrap_or(prof::RSS_MS.default);
        let entries = read(
            prof::MEM_ENTRIES,
            file.and_then(|f| f.mem_entries),
            mem.is_some(),
        )?
        .unwrap_or(prof::MEM_ENTRIES.default);
        let near = read(prof::NEAR_MISSES, file.and_then(|f| f.near_misses), budgets)?
            .unwrap_or(prof::NEAR_MISSES.default.min(entries));
        let threshold = read(prof::THRESHOLD, file.and_then(|f| f.threshold), budgets)?
            .unwrap_or(prof::THRESHOLD.default);
        self.memory = prof::Memory {
            rss_ms,
            near_misses: near,
            threshold,
            mem_entries: entries,
        }
        .check()?;
        cli.finish()?;
        Ok(())
    }

    fn job(&self) -> prof_job::Sampling {
        prof_job::Sampling {
            out: self.out.clone().into_os_string(),
            freq: self.freq,
            pmu: self.pmu.clone(),
            kernel: self.kernel,
            stack_bytes: self.stack_bytes,
        }
    }
}

pub(crate) struct Run {
    sampling: Sampling,
    source_root: PathBuf,
    tasks: bool,
    mem: Option<MemMode>,
    replay: bool,
    replay_executable: Cell<Option<tempfile::TempDir>>,
}

impl Run {
    pub(crate) fn read(invocation: &mut Request<CompilerOption>) -> Result<Self> {
        let mut run = Self {
            sampling: Sampling::default(),
            source_root: invocation.positional.as_deref().unwrap_or(".").into(),
            tasks: false,
            mem: None,
            replay: invocation.command.name == "prof replay",
            replay_executable: Cell::new(None),
        };
        let mut settings = Assignments::default();
        use CompilerOption::*;
        for option in invocation.options.extract_if(.., |option| {
            matches!(option, Setting(s) if s.starts_with("host.prof."))
                || matches!(
                    option,
                    ProfTasks | ProfMem(_) | ProfOut(_) | ProfPmu(_) | ProfKernel
                )
        }) {
            match option {
                ProfTasks => run.tasks = true,
                ProfMem(mode) => run.mem = Some(mode),
                ProfOut(value) => run.sampling.out = value.into(),
                Setting(value) => settings.insert(&value)?,
                ProfPmu(value) => run.sampling.pmu = Some(value),
                ProfKernel => run.sampling.kernel = true,
                _ => unreachable!("only profiling options are extracted"),
            }
        }
        run.sampling.bind(settings, run.replay, run.mem)?;
        if run.replay {
            invocation.positional.get_or_insert_with(|| ".".into());
            if !invocation
                .options
                .iter()
                .any(|option| matches!(option, Output(_)))
            {
                let scratch = tempfile::tempdir()?;
                let executable = scratch.path().join("program");
                let executable = executable
                    .to_str()
                    .ok_or("temporary executable path is not UTF-8")?;
                invocation.options.push(Output(executable.to_owned()));
                run.replay_executable.set(Some(scratch));
            }
            invocation.command = hirsel_cli_args::named("tape replay")?;
        } else {
            invocation.command = hirsel_cli_args::named("run")?;
        }
        Ok(run)
    }

    pub(crate) fn cleanup(&self) {
        drop(self.replay_executable.take());
    }

    pub(crate) fn observes(&self) -> bool {
        self.tasks || self.replay || self.mem.is_some()
    }

    pub(crate) fn capture(
        &self,
        executable: &Path,
        arguments: &[String],
        record: Option<&str>,
        stdio: Option<&[File; 2]>,
    ) -> Result<ExitStatus> {
        let raw = (self.tasks || self.mem.is_some())
            .then(tempfile::NamedTempFile::new)
            .transpose()?;
        let mut sources = source_roots(&self.source_root, Some(self.source_root.clone()));
        sources.foreign = Some(self.source_root.clone().into_os_string());
        let outcome = tempfile::NamedTempFile::new()?;
        let job = Job::Capture {
            launch: prof_job::Launch {
                executable: executable.as_os_str().to_owned(),
                arguments: arguments.to_vec(),
                record: record.map(OsString::from),
                observation: raw.as_ref().map(|file| prof_job::Observation {
                    path: file.path().as_os_str().to_owned(),
                    tasks: self.tasks,
                    mem: self.mem,
                    memory: self.sampling.memory,
                }),
                sources,
            },
            replay: self
                .replay
                .then(|| self.sampling.out.clone().into_os_string()),
            sampling: self.sampling.job(),
            outcome: outcome.path().as_os_str().to_owned(),
        };
        let mut profiler = profiler(&job)?;
        // The profiler passes its environment and inherited descriptors to the
        // program, so the program gets the services its image declares, as under
        // `hirsel run`.
        hirsel_launch::services(executable)?.direct(&mut profiler)?;
        if let Some([stdout, stderr]) = stdio {
            profiler
                .stdout(Stdio::from(stdout.try_clone()?))
                .stderr(Stdio::from(stderr.try_clone()?));
        }
        let ended = profiler.status()?;
        let status = match serde_json::from_slice(&std::fs::read(outcome.path())?) {
            Ok(Outcome::Exited(status)) => ExitStatus::from_raw(status),
            Ok(Outcome::Failed(error)) => return Err(error.into()),
            Err(_) => {
                return Err(format!(
                    "the profiler ended without an outcome ({})",
                    hirsel_launch::outcome_text(ended)
                )
                .into());
            }
        };
        if !self.replay || status.success() {
            eprintln!("hirsel: wrote {}", self.sampling.out.display());
        }
        Ok(status)
    }
}

pub(crate) fn attach(invocation: Request<AttachOption>) -> Result<()> {
    let pid = invocation
        .positional
        .as_deref()
        .ok_or("prof attach requires a PID")?
        .parse()?;
    let mut sampling = Sampling::default();
    let mut settings = Assignments::default();
    let mut debug: Option<PathBuf> = None;
    let mut source_root = None;
    let mut duration = None;
    for option in invocation.options {
        match option {
            AttachOption::ProfDuration(value) => {
                let parsed = Duration::try_from_secs_f64(value.parse()?)?;
                if parsed.is_zero() {
                    return Err("--duration must be positive".into());
                }
                duration = Some(parsed);
            }
            AttachOption::ProfDebug(value) => debug = Some(value.into()),
            AttachOption::ProfSourceRoot(value) => source_root = Some(value.into()),
            AttachOption::ProfOut(value) => sampling.out = value.into(),
            AttachOption::Setting(value) => settings.insert(&value)?,
            AttachOption::ProfPmu(value) => sampling.pmu = Some(value),
            AttachOption::ProfKernel => sampling.kernel = true,
        }
    }
    sampling.bind(settings, false, None)?;
    hand_off(&Job::Attach {
        pid,
        duration,
        sampling: sampling.job(),
        debug: debug.map(PathBuf::into_os_string),
        sources: source_roots(&std::env::current_dir()?, source_root),
    })
}

fn profiler(job: &Job) -> Result<Command> {
    // The request test harness is no installation; its parent passes the
    // built profiler.
    #[cfg(test)]
    let path = PathBuf::from(std::env::var_os("HIRSEL_PROF_HELPER").expect("the profiler helper"));
    #[cfg(not(test))]
    let path = crate::toolchain::installed_input(
        hirsel_cli_launcher::operator_cli::installed("prof")?,
        "profiler",
    )?;
    #[expect(
        clippy::disallowed_methods,
        reason = "the installed profiler runs in the operator's own session"
    )]
    let mut command = Command::new(path);
    command.arg(serde_json::to_string(job)?);
    Ok(command)
}

fn hand_off(job: &Job) -> Result<()> {
    let error = profiler(job)?.exec();
    Err(format!("cannot start the profiler: {error}").into())
}

fn source_roots(directory: &Path, explicit: Option<PathBuf>) -> prof_job::Sources {
    use hirsel_pkg::package_workspace::Workspace;
    let workspace = Workspace::discover_for(directory, false)
        .ok()
        .flatten()
        .map_or_else(Default::default, |workspace| {
            workspace
                .members
                .into_iter()
                .map(|(id, member)| {
                    let id = id.compiler_id();
                    (
                        format!("{}@{}", id.name, id.version),
                        workspace.directory.join(member.directory).into_os_string(),
                    )
                })
                .collect()
        });
    prof_job::Sources {
        explicit: explicit.map(PathBuf::into_os_string),
        workspace,
        foreign: None,
    }
}

pub(crate) fn symbolize(trace: Option<&str>, arguments: &[String]) -> Result<()> {
    let trace = trace.ok_or("prof symbolize requires a panic log file")?;
    let executable = arguments
        .first()
        .ok_or("prof symbolize requires an executable")?;
    hand_off(&Job::Symbolize {
        trace: trace.into(),
        executable: executable.into(),
    })
}

pub(crate) fn query(invocation: Request<ProfileQueryOption>) -> Result<()> {
    let command = invocation.command.name;
    let path = invocation
        .positional
        .as_deref()
        .ok_or("prof query requires a profile file")?;
    let operand = || {
        invocation
            .arguments
            .first()
            .cloned()
            .ok_or("prof query is missing its second argument")
    };
    let mut by = By::SelfCost;
    let mut group = Group::DefPath;
    let mut event = None;
    let mut filter = None;
    let mut limit = if command == "prof sql" { 500 } else { 20 };
    let mut depth = 5;
    let mut min_delta_pct = 1.0;
    let mut timeout = Duration::from_millis(5000);
    let mut json = false;
    for option in invocation.options {
        match option {
            ProfileQueryOption::Json => json = true,
            ProfileQueryOption::ProfBy(value) => {
                by = match value.as_str() {
                    "self" => By::SelfCost,
                    "inclusive" => By::Inclusive,
                    _ => return Err("--by requires self or inclusive".into()),
                }
            }
            ProfileQueryOption::ProfGroup(value) => {
                group = match value.as_str() {
                    "def_path" => Group::DefPath,
                    "instance" => Group::Instance,
                    _ => return Err("--group requires def_path or instance".into()),
                }
            }
            ProfileQueryOption::ProfEvent(value) => event = Some(value),
            ProfileQueryOption::ProfFilter(value) => filter = Some(value),
            ProfileQueryOption::ProfRows(value) => limit = value.as_str().parse()?,
            ProfileQueryOption::ProfDepth(value) => depth = value.as_str().parse()?,
            ProfileQueryOption::ProfMinDeltaPct(value) => min_delta_pct = value.as_str().parse()?,
            ProfileQueryOption::ProfTimeout(value) => {
                timeout = Duration::from_millis(value.as_str().parse()?)
            }
        }
    }
    let request = match command {
        "prof summary" => Query::Summary,
        "prof tail" => Query::Tail,
        "prof schema" => Query::Schema,
        "prof top" => Query::Top {
            by,
            event,
            group,
            filter,
        },
        "prof annotate" => Query::Annotate { target: operand()? },
        "prof peak-mem" => Query::PeakMem,
        "prof stages" => Query::Stages,
        "prof units" => Query::Units,
        "prof losses" => Query::Losses,
        "prof callers" => Query::Callers {
            target: operand()?,
            depth,
        },
        "prof callees" => Query::Callees {
            target: operand()?,
            depth,
        },
        "prof diff" => Query::Diff {
            head: operand()?.into(),
            by,
            group,
            min_delta_pct,
        },
        "prof sql" => Query::Sql {
            statement: operand()?,
            timeout,
        },
        _ => unreachable!("profile command catalog"),
    };
    hand_off(&Job::Query {
        profile: path.into(),
        query: request,
        limit,
        json,
    })
}

pub(crate) fn export(invocation: Request<ProfileExportOption>) -> Result<()> {
    let input = invocation
        .positional
        .as_deref()
        .ok_or("prof export requires a .hprof file")?;
    let mut format = None;
    let mut out = None;
    for option in invocation.options {
        match option {
            ProfileExportOption::ProfFormat(value) => format = Some(value),
            ProfileExportOption::ProfOut(value) => out = Some(value),
        }
    }
    if format.as_deref() != Some("pprof") {
        return Err("prof export requires --format pprof".into());
    }
    let out = out.ok_or("prof export requires --out PATH")?;
    hand_off(&Job::ExportPprof {
        input: input.into(),
        out: out.into(),
    })
}

#[cfg(test)]
mod tests {
    use hirsel_cli_args::{Action, Invocation, ProfileQueryOption, parse};

    #[test]
    fn prof_v7_query_subcommands_parse_limit_and_json() {
        for subcommand in ["stages", "units", "losses"] {
            let args = vec![
                "prof".to_owned(),
                subcommand.to_owned(),
                "run.hprof".to_owned(),
                "--limit".to_owned(),
                "42".to_owned(),
                "--json".to_owned(),
            ];
            let Action::Invoke(Invocation::ProfileQuery(req)) =
                parse(args).expect("parse prof subcommand")
            else {
                panic!("expected ProfileQuery for prof {subcommand}");
            };
            assert_eq!(req.command.name, format!("prof {subcommand}"));
            assert_eq!(req.positional.as_deref(), Some("run.hprof"));
            assert!(req.options.contains(&ProfileQueryOption::Json));
            assert!(
                req.options
                    .contains(&ProfileQueryOption::ProfRows("42".to_owned()))
            );
        }
    }
}
