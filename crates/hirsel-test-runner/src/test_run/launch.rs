//! A test launch as data: what the driver that built a test hands the
//! process that runs it (`docs/spec/cli.md`, "The resident compiler"). The
//! runner starts the executable in a private working directory under its own
//! environment, captures and limits it, reads its law and coverage files and
//! returns the observations to the driver, which holds the execution lock.
use super::laws::{LawCapture, Sites};
use super::{CoverageCapture, InheritedSlots, LawReport, RunCoverage, TestOutcome};
use hirsel_core_ids::{DefPath, launch::TestSweep};
use hirsel_core_ir::coverage::Fragment;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[path = "launch_drive.rs"]
mod drive;
use drive::admitted_sweep_jobs;
pub use drive::{Plan, Steps, UNIT_STACK, drive};
#[path = "sweep.rs"]
pub(super) mod sweep;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct SealedCred {
    pub index: u32,
    pub policy: String,
    pub path: PathBuf,
}

pub(super) fn resolve_sealed_creds(
    product: &hirsel_core_driver::CheckProduct,
    test: &DefPath,
    options: &hirsel_core_driver::NativeOptions,
    entries: &std::collections::BTreeMap<String, PathBuf>,
) -> Result<Vec<SealedCred>, hirsel_core_driver::NativeStop> {
    let Some(Ok(decl)) = product.test_entry(test) else {
        return Ok(Vec::new());
    };
    let cred_kind = hirsel_pkg::grant::kind("Cred").unwrap();
    let cred_params: Vec<&str> = decl
        .parameters
        .iter()
        .filter(|p| hirsel_pkg::grant::kind_of_type(&p.ty) == Some(cred_kind))
        .map(|p| p.name.as_str())
        .collect();
    let mut resolved = Vec::with_capacity(entries.len());
    for (name, path) in entries {
        let Some(index) = cred_params.iter().position(|param| *param == name.as_str()) else {
            return Err(hirsel_core_driver::NativeStop::Entry(format!(
                "sealed_creds names {name:?}, which is not a Cred parameter of {test}"
            )));
        };
        let Some(grant) = options.cred_grants.iter().find(|g| g.parameter() == name) else {
            return Err(hirsel_core_driver::NativeStop::Entry(format!(
                "sealed_creds names {name:?}, which has no Cred grant on {test}"
            )));
        };
        if !matches!(grant.source(), hirsel_core_net::CredSource::Sealed(_)) {
            return Err(hirsel_core_driver::NativeStop::Entry(format!(
                "sealed_creds names {name:?}, whose Cred grant is not sealed: {:?}",
                grant.source().text()
            )));
        }
        resolved.push(SealedCred {
            index: index as u32,
            policy: grant.policy().text(),
            path: path.clone(),
        });
    }
    resolved.sort_by_key(|cred| cred.index);
    Ok(resolved)
}

#[derive(Debug, Deserialize, Serialize)]
pub struct LaunchSpec {
    #[serde(skip)]
    pub(super) collection: Option<super::candidate::Collection>,
    pub(super) place_seed: Option<hirsel_pkg::package_dir::PlaceSeed>,
    #[serde(default)]
    pub(super) open_places: Vec<String>,
    #[serde(default)]
    pub(super) sealed_creds: Vec<SealedCred>,
    pub(super) test_sweep: Option<TestSweep>,
    pub(super) sweep_jobs: usize,
    #[serde(default)]
    pub(super) memory_budget: u64,
    program: OsString,
    args: Vec<OsString>,
    /// Set (Some) or removed (None) over the runner's own environment.
    env: Vec<(OsString, Option<OsString>)>,
    slots: InheritedSlots,
    image: Option<PathBuf>,
    /// The law sites the run's summary is read against, when it is observed.
    laws: Option<Sites>,
    /// The site map of a coverage build (the inner None: the build has none).
    coverage: Option<Option<Fragment>>,
    /// A run reaching foreign code reports no law rows (FFI-8).
    foreign: bool,
    timeout: Option<Duration>,
}

/// A test run as its runner collected it.
#[derive(Debug, Deserialize, Serialize)]
pub struct Ran {
    /// The raw wait status.
    status: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    timed_out: bool,
    wall_time: Duration,
    laws: LawReport,
    coverage: RunCoverage,
    sweep_failure: Option<sweep::Failure>,
    #[serde(default)]
    outcome_record: Option<Vec<u8>>,
}

impl Ran {
    pub(super) fn outcome(self, test: &DefPath) -> TestOutcome {
        use std::os::unix::process::ExitStatusExt;
        TestOutcome {
            definition: test.clone(),
            output: Output {
                status: std::process::ExitStatus::from_raw(self.status),
                stdout: self.stdout,
                stderr: self.stderr,
            },
            timed_out: self.timed_out,
            wall_time: self.wall_time,
            corpus: None,
            laws: self.laws,
            coverage: self.coverage,
            recorded: None,
            tape: None,
            sweep_failure: self.sweep_failure,
            outcome_record: self.outcome_record,
        }
    }
}

pub(super) struct Observe {
    pub laws: Option<Sites>,
    pub coverage: Option<Option<Fragment>>,
    pub foreign: bool,
}

impl LaunchSpec {
    /// `command` as data: its program, arguments and environment changes. A
    /// working directory or descriptor setup of its own is not carried.
    pub(super) fn new(
        command: &Command,
        slots: InheritedSlots,
        observe: Observe,
        timeout: Option<Duration>,
    ) -> Self {
        Self {
            collection: None,
            place_seed: None,
            open_places: Vec::new(),
            sealed_creds: Vec::new(),
            test_sweep: None,
            sweep_jobs: 1,
            memory_budget: 0,
            image: None,
            program: command.get_program().to_owned(),
            args: command.get_args().map(ToOwned::to_owned).collect(),
            env: command
                .get_envs()
                .map(|(name, value)| (name.to_owned(), value.map(ToOwned::to_owned)))
                .collect(),
            slots,
            laws: observe.laws,
            coverage: observe.coverage,
            foreign: observe.foreign,
            timeout,
        }
    }

    pub(super) fn with_image(mut self, image: PathBuf) -> Self {
        self.image = Some(image);
        self
    }

    pub(super) fn set_env(&mut self, name: &str, value: &str) {
        self.env.push((name.into(), Some(value.into())));
    }

    pub(super) fn remove_env(&mut self, name: &str) {
        self.env.push((name.into(), None));
    }

    /// Run the launch here: in a fresh private working directory, under this
    /// process's environment with the launch's changes, within its deadline.
    pub fn run(self) -> io::Result<Ran> {
        if let Some(mode) = self.test_sweep {
            sweep::run(&self, mode)
        } else {
            self.run_once(None)
        }
    }

    fn run_once(&self, sweep: Option<(TestSweep, &Path, usize)>) -> io::Result<Ran> {
        self.run_once_with(sweep, None)
    }

    pub(super) fn run_bounded(self, budget: &OutputBudget) -> io::Result<Ran> {
        self.run_once_with(None, Some(budget))
    }

    fn run_once_with(
        &self,
        sweep: Option<(TestSweep, &Path, usize)>,
        budget: Option<&OutputBudget>,
    ) -> io::Result<Ran> {
        let setup = hirsel_meter::law_report::span("worker_preparation");
        #[expect(
            clippy::disallowed_methods,
            reason = "a test runs in the caller's own session, less the names test_command drops"
        )]
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        for (name, value) in &self.env {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        command.env_remove(hirsel_core_ids::launch::PLACES_ENV);
        command.env_remove(hirsel_core_net::secret_rights::SECRET_RIGHTS_ENV);
        if let Some((mode, path, ordinal)) = sweep {
            let [report_key, ordinal_key] = mode.environment();
            command.env(report_key, path);
            command.env(ordinal_key, ordinal.to_string());
        }
        if let Some(collection) = &self.collection {
            collection.omit_from_guest(&mut command);
        }
        // The run's own `places` harness, which ends with the run.
        let mut places = None;
        if let Some(path) = &self.image {
            let services = hirsel_launch::services(path)?;
            services.direct(&mut command)?;
            if let Some(grants) = &services.places {
                let mut open_params = Vec::with_capacity(self.open_places.len());
                let declared = &grants.params;
                for name in &self.open_places {
                    let Some((position, _)) = declared.iter().find(|(_, param)| param == name)
                    else {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!(
                                "open_places names {name:?}, which is not a Places parameter of this test"
                            ),
                        ));
                    };
                    open_params.push(*position);
                }
                let fallback = hirsel_pkg::package_dir::PlaceSeed::default();
                let seed = self.place_seed.as_ref().unwrap_or(&fallback);
                let harness = hirsel_launch::places::Harness::start(
                    &places_harness()?,
                    &seed.key,
                    &seed.body,
                    &open_params,
                )?;
                places = Some((harness, grants.seed));
            } else if let Some(name) = self.open_places.first() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "open_places names {name:?}, which is not a Places parameter of this test"
                    ),
                ));
            }
        } else {
            command.env_remove(hirsel_core_net::resolver::INSTANCE_ENV);
        }
        let (sealed_writer, outcome_file) = attach_child_fds(
            &mut command,
            &self.slots,
            &self.sealed_creds,
            places.as_ref().map(|(h, seed)| (h, *seed)),
        )?;
        let _places = places;
        let directory = private_directory(&mut command)?;
        let laws = self
            .laws
            .as_ref()
            .map(|sites| LawCapture::attach(&mut command, sites))
            .transpose()?;
        let coverage = self
            .coverage
            .as_ref()
            .map(|map| CoverageCapture::attach(&mut command, map.as_ref()));
        drop(setup);
        let process = hirsel_meter::law_report::span("worker_process");
        if let Some(process) = &process {
            process.worker(&mut command);
        }
        let (output, timed_out, wall_time) = execute(&mut command, self.timeout, budget)?;
        let outcome_record = read_outcome_fd(outcome_file);
        if let Some(writer) = sealed_writer {
            #[expect(
                clippy::disallowed_methods,
                reason = "the credential writer only feeds the child; the run's outcome comes from the child"
            )]
            let _ = writer.join();
        }
        drop(process);
        let _timing = hirsel_meter::law_report::span("worker_cleanup");
        let laws = if self.foreign {
            LawReport::Foreign
        } else {
            laws.as_ref()
                .map_or_else(LawReport::default, LawCapture::report)
        };
        let coverage_report = coverage
            .as_ref()
            .map_or_else(RunCoverage::default, CoverageCapture::report);
        drop(directory);
        use std::os::unix::process::ExitStatusExt;
        Ok(Ran {
            status: output.status.into_raw(),
            stdout: output.stdout,
            stderr: output.stderr,
            timed_out,
            wall_time,
            laws,
            coverage: coverage_report,
            sweep_failure: None,
            outcome_record,
        })
    }
}

fn attach_child_fds(
    command: &mut Command,
    slots: &InheritedSlots,
    sealed_creds: &[SealedCred],
    places: Option<(&hirsel_launch::places::Harness, bool)>,
) -> io::Result<(Option<std::thread::JoinHandle<()>>, std::fs::File)> {
    slots.pass(command)?;
    let mut next_slot = slots.above();
    let sealed_writer = attach_sealed_creds(sealed_creds, next_slot, command)?;
    if !sealed_creds.is_empty() {
        next_slot += 1;
    }
    let outcome_file = attach_outcome_fd(next_slot, command)?;
    next_slot += 1;
    // `Harness::connect` allocates with `F_DUPFD_CLOEXEC` at or above `floor`,
    // so every fixed `dup2` target slot must be reserved and attached first.
    if let Some((harness, seed)) = places {
        harness.connect(command, next_slot, seed)?;
    }
    Ok((sealed_writer, outcome_file))
}

fn attach_outcome_fd(slot: i32, command: &mut Command) -> io::Result<std::fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;

    let file = tempfile::tempfile()?;
    // SAFETY: fcntl duplicates the temp file descriptor at or above slot+1 with CLOEXEC.
    let raw = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, slot + 1) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: F_DUPFD_CLOEXEC returned a fresh descriptor owned by this scope.
    let child_fd = unsafe { OwnedFd::from_raw_fd(raw) };
    command.env(
        hirsel_observation_format::outcome::OUTCOME_FD_ENV,
        slot.to_string(),
    );
    // SAFETY: dup2 is async-signal-safe and `child_fd` stays owned by the closure until drop.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(child_fd.as_raw_fd(), slot) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(file)
}

fn read_outcome_fd(mut file: std::fs::File) -> Option<Vec<u8>> {
    use std::io::Seek;
    file.seek(io::SeekFrom::Start(0)).ok()?;
    let mut bytes = Vec::new();
    let limit = hirsel_observation_format::outcome::MAX_OUTCOME_BYTES as u64;
    file.take(limit).read_to_end(&mut bytes).ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

fn attach_sealed_creds(
    creds: &[SealedCred],
    slot: i32,
    command: &mut Command,
) -> io::Result<Option<std::thread::JoinHandle<()>>> {
    use hirsel_core_net::secret_rights::{self, ENTRY_CRED, SECRET_RIGHTS_ENV, SecretRight};
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;

    if creds.is_empty() {
        return Ok(None);
    }
    let mut rights = Vec::with_capacity(creds.len());
    for cred in creds {
        let material = std::fs::read(&cred.path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("sealed_creds fixture {}: {error}", cred.path.display()),
            )
        })?;
        rights.push(SecretRight {
            label: secret_rights::label(ENTRY_CRED, cred.index),
            policy: cred.policy.clone(),
            material: material.into(),
        });
    }
    let bytes = secret_rights::encode(&rights)?;
    let (read_end, mut write_end) = io::pipe()?;
    // SAFETY: fcntl duplicates an open descriptor at or above slot+1 with CLOEXEC.
    let raw = unsafe { libc::fcntl(read_end.as_raw_fd(), libc::F_DUPFD_CLOEXEC, slot + 1) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: F_DUPFD_CLOEXEC returned a fresh descriptor owned by this scope.
    let read = unsafe { OwnedFd::from_raw_fd(raw) };
    drop(read_end);
    command.env(
        SECRET_RIGHTS_ENV,
        secret_rights::designation(std::process::id() as i32, slot),
    );
    // SAFETY: dup2 is async-signal-safe and `read` stays owned by the closure until drop.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(read.as_raw_fd(), slot) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    if bytes.len() <= 4096 {
        write_end.write_all(&bytes)?;
        drop(write_end);
        Ok(None)
    } else {
        Ok(Some(std::thread::spawn(move || {
            let _ = write_end.write_all(&bytes);
        })))
    }
}

/// The installation's `places` harness helper (launch.md "Launcher services").
fn places_harness() -> io::Result<PathBuf> {
    let executable = hirsel_host_tools::compiler_executable()?;
    hirsel_core_driver::installation::Installed::discover(&executable)?
        .map(|installed| installed.libexec("places_harness"))
        .filter(|helper| helper.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "the test needs the places harness, which this hirsel installation does not ship",
            )
        })
}

/// PROG-4: each test run starts in a working directory of its own, empty
/// when it starts; a relative directory grant resolves against it.
fn private_directory(command: &mut Command) -> io::Result<tempfile::TempDir> {
    let directory = tempfile::Builder::new().prefix("hirsel-test-").tempdir()?;
    command.current_dir(directory.path());
    Ok(directory)
}

fn execute(
    command: &mut Command,
    timeout: Option<Duration>,
    budget: Option<&OutputBudget>,
) -> io::Result<(Output, bool, Duration)> {
    let start = Instant::now();
    let (output, timed_out) = capture_with(command, timeout, budget)?;
    Ok((output, timed_out, start.elapsed()))
}

pub fn capture(command: &mut Command, timeout: Option<Duration>) -> io::Result<(Output, bool)> {
    capture_with(command, timeout, None)
}

pub(super) struct OutputBudget {
    per_stream: usize,
    remaining: AtomicUsize,
}

impl OutputBudget {
    pub(super) fn new(per_stream: usize, total: usize) -> Self {
        Self {
            per_stream,
            remaining: AtomicUsize::new(total),
        }
    }

    fn read(&self, stream: &mut dyn Read, bytes: &mut Vec<u8>) -> io::Result<()> {
        let mut chunk = [0; 8192];
        loop {
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                return Ok(());
            }
            if bytes.len() + n > self.per_stream
                || self
                    .remaining
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                        left.checked_sub(n)
                    })
                    .is_err()
            {
                return Err(io::Error::other(
                    "remote test output exceeded its byte allowance",
                ));
            }
            bytes.extend_from_slice(&chunk[..n]);
        }
    }
}

fn capture_with(
    command: &mut Command,
    timeout: Option<Duration>,
    budget: Option<&OutputBudget>,
) -> io::Result<(Output, bool)> {
    if timeout.is_none() && budget.is_none() {
        return command.output().map(|output| (output, false));
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let started = Instant::now();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let output_error = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let read = |stream: &mut dyn Read| {
            let mut bytes = Vec::new();
            if let Some(budget) = budget {
                if let Err(error) = budget.read(stream, &mut bytes) {
                    output_error.store(true, Ordering::Relaxed);
                    return Err(error);
                }
            } else {
                stream.read_to_end(&mut bytes)?;
            }
            Ok::<_, io::Error>(bytes)
        };
        let out = scope.spawn(move || read(&mut stdout));
        let err = scope.spawn(move || read(&mut stderr));
        let (status, timed_out) = loop {
            if let Some(status) = child.try_wait()? {
                break (status, false);
            }
            let expired = timeout.is_some_and(|timeout| started.elapsed() >= timeout);
            if expired || output_error.load(Ordering::Relaxed) {
                // Only the process this test runner spawned is terminated.
                child.kill()?;
                break (child.wait()?, expired);
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        Ok((
            Output {
                status,
                stdout: out
                    .join()
                    .map_err(|_| io::Error::other("test stdout reader panicked"))??,
                stderr: err
                    .join()
                    .map_err(|_| io::Error::other("test stderr reader panicked"))??,
            },
            timed_out,
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_test_report_sweeps_keep_the_lowest_failure_with_private_launches() {
        let test = DefPath::from_full("app@1/main/sweep").unwrap();
        for sweep in [TestSweep::Admission, TestSweep::Io] {
            for jobs in [2, 1] {
                let fixture = tempfile::tempdir().unwrap();
                let release = fixture.path().join("release");
                assert!(
                    Command::new("mkfifo")
                        .arg(&release)
                        .status()
                        .unwrap()
                        .success()
                );
                let report = |ordinal: u64| {
                    let mut words = vec![16u64, 0, 0, u64::from(ordinal > 0)];
                    for site in 1..=if ordinal == 0 { 3 } else { ordinal } {
                        words.extend([1, site]);
                        if sweep == TestSweep::Admission {
                            words.extend([8, 24]);
                        }
                    }
                    words
                        .into_iter()
                        .flat_map(u64::to_le_bytes)
                        .collect::<Vec<_>>()
                };
                for ordinal in 0..=3 {
                    std::fs::write(
                        fixture.path().join(format!("report-{ordinal}")),
                        report(ordinal),
                    )
                    .unwrap();
                }
                let [report_key, ordinal_key] = sweep.environment();
                let mut command = Command::new("sh");
                command
                    .args([
                        "-c",
                        r#"
eval "report=\$$1 ordinal=\$$2"
mkdir guest-local || exit 92
printf '%s\n%s\n' "$PWD" "$report" > "$FIXTURE/started-$ordinal"
cat "$FIXTURE/report-$ordinal" > "$report" || exit 93
case "$ordinal" in
    0) exit 0 ;;
    1) if [ "$JOBS" = 2 ]; then
           if read -r item < "$FIXTURE/release"; then exit 94; fi
       fi ;;
    2) exec 3> "$FIXTURE/release" ;;
esac
printf 'stdout from %s\n' "$ordinal"
printf 'Fail("ordinal %s") at main.hirsel:4:5\n' "$ordinal" >&2
exit 101
"#,
                        "sweep-fixture",
                        report_key,
                        ordinal_key,
                    ])
                    .env("FIXTURE", fixture.path())
                    .env("JOBS", jobs.to_string());
                let mut spec = LaunchSpec::new(
                    &command,
                    Default::default(),
                    Observe {
                        laws: None,
                        coverage: None,
                        foreign: false,
                    },
                    Some(Duration::from_secs(5)),
                );
                spec.test_sweep = Some(sweep);
                spec.sweep_jobs = jobs;
                let outcome = spec.run().unwrap().outcome(&test);
                assert!(
                    !outcome.timed_out,
                    "{sweep:?} at -j{jobs} never released ordinal 1"
                );
                assert_eq!(outcome.sweep_failure(), Some((sweep, Some(1), None)));
                assert_eq!(outcome.output.stdout, b"stdout from 1\n");
                assert_eq!(
                    outcome.output.stderr,
                    b"Fail(\"ordinal 1\") at main.hirsel:4:5\n"
                );

                let mut cwds = std::collections::BTreeSet::new();
                let mut reports = std::collections::BTreeSet::new();
                for ordinal in 0..=jobs {
                    let paths =
                        std::fs::read_to_string(fixture.path().join(format!("started-{ordinal}")))
                            .unwrap();
                    let (cwd, report) = paths.trim_end().split_once('\n').unwrap();
                    assert!(cwds.insert(cwd.to_owned()), "reused cwd {cwd}");
                    assert!(reports.insert(report.to_owned()), "reused report {report}");
                }
                for unstarted in jobs + 1..=3 {
                    assert!(!fixture.path().join(format!("started-{unstarted}")).exists());
                }
            }
        }
    }

    #[test]
    fn execution_deadline_retains_output_and_does_not_stop_the_next_run() {
        let deadline = Duration::from_millis(50);
        let (output, timed_out, wall_time) = execute(
            Command::new("sh").args(["-c", "printf before; exec sleep 60"]),
            Some(deadline),
            None,
        )
        .unwrap();
        assert!(timed_out);
        assert!(wall_time >= deadline);
        assert!(!output.status.success());
        assert_eq!(output.stdout, b"before");
        let (output, timed_out, _) = execute(
            Command::new("sh").args(["-c", "printf after"]),
            Some(Duration::from_secs(5)),
            None,
        )
        .unwrap();
        assert!(!timed_out);
        assert!(output.status.success());
        assert_eq!(output.stdout, b"after");
    }

    #[test]
    fn a_delayed_success_cannot_replace_a_disputed_pass() {
        use super::super::TestCache;
        use hirsel_core_ids::ContentHash;
        let directory = tempfile::tempdir().unwrap();
        let cache = TestCache::open(&directory.path().join("passes")).unwrap();
        let key = ContentHash::of_bytes(b"same configured execution");
        let success = Command::new("sh")
            .args(["-c", "printf pass"])
            .output()
            .unwrap();
        let failure = Command::new("sh")
            .args(["-c", "printf fail; exit 1"])
            .output()
            .unwrap();
        let laws = LawReport::default();
        let coverage = RunCoverage::default();
        assert!(success.status.success());
        assert_eq!(failure.status.code(), Some(1));
        assert!(
            cache
                .begin(key, super::super::cache::Claim::of_law())
                .unwrap()
                .finish(&success, false, &laws, &coverage, true, Duration::ZERO)
                .unwrap()
                .is_none()
        );

        let audit = cache
            .begin(key, super::super::cache::Claim::of_law())
            .unwrap();
        let ready = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                ready.wait();
                let writer = cache
                    .begin(key, super::super::cache::Claim::of_law())
                    .unwrap();
                assert!(
                    writer
                        .finish(&success, false, &laws, &coverage, true, Duration::ZERO)
                        .unwrap()
                        .is_none()
                );
            });
            ready.wait();
            let (prior, ..) = cache
                .get(key, &super::super::cache::Claim::of_law(), false, false)
                .unwrap();
            assert_eq!(prior.stdout, b"pass");
            assert!(
                audit
                    .finish(&failure, false, &laws, &coverage, true, Duration::ZERO)
                    .unwrap()
                    .is_some()
            );
            drop(audit);
        });
        assert!(cache.disputed(key));
        assert!(
            cache
                .get(key, &super::super::cache::Claim::of_law(), false, false)
                .is_none()
        );
    }

    /// `--no-cache-write` (cli.md): a run records no pass, takes no lock and
    /// leaves no dispute, yet still reports what it contradicted.
    #[test]
    fn a_run_without_cache_writes_records_no_pass_and_no_dispute() {
        use super::super::TestCache;
        use super::super::cache::Claim;
        use hirsel_core_ids::ContentHash;
        let directory = tempfile::tempdir().unwrap();
        let passes = directory.path().join("passes");
        let cache = TestCache::open(&passes).unwrap();
        let reader = cache.clone().without_writes();
        let key = ContentHash::of_bytes(b"same configured execution");
        let run = |script: &str| Command::new("sh").args(["-c", script]).output().unwrap();
        let (success, failure) = (run("printf pass"), run("printf fail; exit 1"));
        let (laws, coverage) = (LawReport::default(), RunCoverage::default());
        let finish = |cache: &TestCache, output: &std::process::Output| {
            let execution = cache.begin(key, Claim::of_law()).unwrap();
            (execution.finish(output, false, &laws, &coverage, true, Duration::ZERO)).unwrap()
        };
        assert!(finish(&reader, &success).is_none());
        assert!(cache.get(key, &Claim::of_law(), false, false).is_none());
        assert!(!passes.join("locks").exists());
        assert!(finish(&cache, &success).is_none());
        assert!(finish(&reader, &failure).is_some());
        assert!(!cache.disputed(key));
        assert_eq!(
            cache
                .get(key, &Claim::of_law(), false, false)
                .unwrap()
                .0
                .stdout,
            b"pass"
        );
    }

    /// A run that asked for law rows and wrote an observation the runner
    /// cannot read does not pass.
    #[test]
    fn a_laws_run_whose_observation_cannot_be_parsed_fails() {
        let mut command = Command::new("sh");
        command.args([
            "-c",
            r#"printf 'hirsel-laws-observation 99\nend\n' > "$HIRSEL_LAWS""#,
        ]);
        let observe = Observe {
            laws: Some(Sites::default()),
            coverage: None,
            foreign: false,
        };
        let test = DefPath::from_full("app@1/main/unparseable").unwrap();
        let outcome = LaunchSpec::new(&command, Default::default(), observe, None)
            .run()
            .unwrap()
            .outcome(&test);
        assert!(outcome.output.status.success());
        assert!(!outcome.passed(), "{outcome:?}");
        let cause = outcome.unobserved_laws().unwrap();
        assert!(cause.contains("hirsel-laws-observation 99"), "{cause}");
    }

    /// The `places` stream uses `F_DUPFD_CLOEXEC` with a floor above every `dup2`
    /// target slot (inherited dirs, sealed credentials, and `HIRSEL_OUTCOME_FD`).
    /// When the parent already holds low descriptors open, attaching `outcome_fd`
    /// or `sealed_creds` after `harness.connect` would clobber `HIRSEL_PLACES`.
    #[test]
    fn places_harness_and_outcome_fd_do_not_collide() {
        use std::os::unix::fs::PermissionsExt as _;

        const LAW: &str = "test_run::launch::tests::places_harness_and_outcome_fd_do_not_collide";
        const MODE_ENV: &str = "HIRSEL_TEST_PLACES_OUTCOME_MODE";

        match std::env::var(MODE_ENV).ok().as_deref() {
            Some("child") => {
                let places_fd: i32 = std::env::var(hirsel_core_ids::launch::PLACES_ENV)
                    .expect("HIRSEL_PLACES set")
                    .parse()
                    .expect("HIRSEL_PLACES integer");
                let outcome_fd: i32 =
                    std::env::var(hirsel_observation_format::outcome::OUTCOME_FD_ENV)
                        .expect("HIRSEL_OUTCOME_FD set")
                        .parse()
                        .expect("HIRSEL_OUTCOME_FD integer");
                assert_ne!(
                    places_fd, outcome_fd,
                    "HIRSEL_PLACES ({places_fd}) collided with HIRSEL_OUTCOME_FD ({outcome_fd})"
                );
                let mut sock_type: libc::c_int = 0;
                let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
                // SAFETY: valid getsockopt query on inherited descriptor.
                let rc = unsafe {
                    libc::getsockopt(
                        places_fd,
                        libc::SOL_SOCKET,
                        libc::SO_TYPE,
                        (&raw mut sock_type).cast(),
                        &raw mut len,
                    )
                };
                assert_eq!(
                    rc,
                    0,
                    "HIRSEL_PLACES ({places_fd}) is not a socket: {}",
                    io::Error::last_os_error()
                );
                assert_eq!(sock_type, libc::SOCK_STREAM);
                let payload = b"places-outcome-ok";
                // SAFETY: write to inherited HIRSEL_OUTCOME_FD.
                let written =
                    unsafe { libc::write(outcome_fd, payload.as_ptr().cast(), payload.len()) };
                assert_eq!(written, payload.len() as isize);
                return;
            }
            Some("driver") => {}
            _ => {
                let output = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", LAW, "--nocapture"])
                    .env(MODE_ENV, "driver")
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "driver failed: {}\n{}\n{}",
                    output.status,
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                return;
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let exe = std::env::current_exe().unwrap();
        let helper = dir.path().join("fake-places-harness.py");
        std::fs::write(
            &helper,
            "#!/usr/bin/env python3\n\
             import socket, sys, time\n\
             sys.stdin.buffer.read()\n\
             s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)\n\
             s.bind('places.sock')\n\
             s.listen(4)\n\
             sys.stdout.write('ready\\n')\n\
             sys.stdout.flush()\n\
             time.sleep(30)\n",
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();

        let harness = hirsel_launch::places::Harness::start(&helper, b"", b"", &[]).unwrap();
        let slots = InheritedSlots::default();
        let cred_path = dir.path().join("cred.bin");
        std::fs::write(&cred_path, b"secret-bytes").unwrap();
        let sealed_creds = vec![SealedCred {
            index: 0,
            policy: "allow".to_owned(),
            path: cred_path,
        }];

        // Occupy `slots.above()` (and low descriptors up to it) so `F_DUPFD_CLOEXEC`
        // at `slots.above()` lands on `slots.above() + 1` or `+ 2`, where `sealed_creds`
        // or `outcome_fd` would clobber it if attached afterwards.
        let mut guards = Vec::new();
        let floor = slots.above();
        loop {
            let file = std::fs::File::open("/dev/null").unwrap();
            let fd = std::os::fd::AsRawFd::as_raw_fd(&file);
            guards.push(file);
            if fd >= floor {
                break;
            }
        }
        // Keep `floor` occupied while ensuring `floor + 1` and `floor + 2` are free.
        guards.retain(|f| std::os::fd::AsRawFd::as_raw_fd(f) <= floor);

        let mut command = Command::new(&exe);
        command
            .args(["--exact", LAW, "--nocapture"])
            .env(MODE_ENV, "child");
        let (sealed_writer, outcome_file) =
            attach_child_fds(&mut command, &slots, &sealed_creds, Some((&harness, false))).unwrap();
        let output = command.output().unwrap();
        if let Some(writer) = sealed_writer {
            let _ = writer.join();
        }
        drop(guards);
        assert!(
            output.status.success(),
            "child failed: {}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            read_outcome_fd(outcome_file).as_deref(),
            Some(&b"places-outcome-ok"[..])
        );
    }
}
