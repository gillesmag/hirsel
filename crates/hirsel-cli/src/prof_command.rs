use std::cell::Cell;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

use hirsel_prof::{CaptureOptions, Launch, MemMode, ObservationOptions};

use hirsel_cli_args::{
    AttachOption, CompilerOption, ProfileExportOption, ProfileQueryOption, Request,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

use crate::launch_settings::{Assignments, merge};
use hirsel_core_ids::prof_settings as prof;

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
        let config = hirsel_pkg::user_config::load()?;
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
            !replay && hirsel_prof::CONFIGURABLE_STACK_BYTES,
        )?
        .map(|n| n as u32);
        if self.stack_bytes.is_some_and(|n| !n.is_multiple_of(8)) {
            return Err("host.prof.stack_bytes must be a multiple of eight".into());
        }
        let live = !replay && mem == Some(MemMode::Sampled) && hirsel_prof::LIVE_RSS_SAMPLING;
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

    fn options(&self) -> CaptureOptions<'_> {
        CaptureOptions {
            out: &self.out,
            freq: self.freq,
            pmu: self.pmu.as_deref(),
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
        stdio: Option<&[std::fs::File; 2]>,
    ) -> Result<ExitStatus> {
        let raw = (self.tasks || self.mem.is_some())
            .then(tempfile::NamedTempFile::new)
            .transpose()?;
        let mut sources = source_roots(&self.source_root, Some(self.source_root.clone()));
        sources.foreign = Some(self.source_root.clone());
        let launch = Launch {
            executable,
            arguments,
            record: record.map(OsStr::new),
            compiler_worker: hirsel_core_driver::native_entry::launch_config::services(executable)?
                .compiler_worker()?,
            observation: raw.as_ref().map(|file| ObservationOptions {
                path: file.path(),
                tasks: self.tasks,
                mem: self.mem,
                memory: self.sampling.memory,
            }),
            source_roots: &sources,
            stdio,
        };
        let resolve = |path: &Path, image: &[u8]| symbol_source(path, image, None);
        let status = if self.replay {
            hirsel_prof::replay(&launch, &self.sampling.out, resolve)?
        } else {
            hirsel_prof::run(&launch, &self.sampling.options(), resolve)?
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
    let sources = source_roots(&std::env::current_dir()?, source_root);
    hirsel_prof::attach(
        pid,
        duration,
        &sampling.options(),
        sources,
        |path, image| symbol_source(path, image, debug.as_deref()),
    )?;
    eprintln!("hirsel: wrote {}", sampling.out.display());
    Ok(())
}

fn source_roots(directory: &Path, explicit: Option<PathBuf>) -> hirsel_prof::SourceRoots {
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
                        workspace.directory.join(member.directory),
                    )
                })
                .collect()
        });
    hirsel_prof::SourceRoots {
        explicit,
        workspace,
        std: hirsel_bundled::STD_SOURCES,
        foreign: None,
    }
}

use hirsel_core_driver::native_debug::symbol_source;

pub(crate) fn symbolize(trace: Option<&str>, arguments: &[String]) -> Result<()> {
    use std::io::Write as _;

    let trace = trace.ok_or("prof symbolize requires a panic log file")?;
    let path = Path::new(
        arguments
            .first()
            .ok_or("prof symbolize requires an executable")?,
    );
    let trace = std::fs::read_to_string(trace)?;
    let image = std::fs::read(path)?;
    let frames =
        hirsel_prof::symbolize_panic(&trace, &image, || symbol_source(path, &image, None))?;
    let mut out = io::stdout().lock();
    for frame in frames {
        writeln!(out, "{frame}")?;
    }
    Ok(())
}

pub(crate) fn query(invocation: Request<ProfileQueryOption>) -> Result<()> {
    use hirsel_prof::{By, Group, Query};

    let command = invocation.command.name;
    let path = invocation
        .positional
        .as_deref()
        .ok_or("prof query requires a profile file")?;
    let operand = || {
        invocation
            .arguments
            .first()
            .map(String::as_str)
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
            event: event.as_deref(),
            group,
            filter: filter.as_deref(),
        },
        "prof annotate" => Query::Annotate { target: operand()? },
        "prof peak-mem" => Query::PeakMem,
        "prof callers" => Query::Callers {
            target: operand()?,
            depth,
        },
        "prof callees" => Query::Callees {
            target: operand()?,
            depth,
        },
        "prof diff" => Query::Diff {
            head: Path::new(operand()?),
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
    let report = hirsel_prof::query(Path::new(path), request, limit)?;
    if json {
        println!(
            "{}",
            serde_json::json!({"quality": report.quality, "result": report.result})
        );
    } else {
        for (key, value) in report.quality.as_object().expect("quality object") {
            println!("{key} = {value}");
        }
        println!();
        println!("{:#}", report.result);
    }
    Ok(())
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
    let out = out.as_deref().ok_or("prof export requires --out PATH")?;
    hirsel_prof::export_pprof(Path::new(input), Path::new(out))
}
