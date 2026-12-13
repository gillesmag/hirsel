use crate::launcher::spawn::layout::Catalog;
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use super::ready::{Readiness, WRITE, Watch};
use super::session::Wire;
use super::telemetry::{self, Kind, Lease, Sinks};
use super::{above_launch_slots, spawn, wait_pid};
use hirsel_rt_reactor::ready::Event;

pub(super) const OPERATOR_FD: i32 = 3;

pub(crate) const OPERATOR_ENV: &str = "HIRSEL_OPERATOR_LISTEN";

/// The operator listener the host adopts, with the device and inode of its socket file.
pub(crate) struct Operator {
    listener: UnixListener,
    bound: (u64, u64),
}

impl Operator {
    /// Call while the listener's own address still resolves: a socket bound through
    /// `/proc/self/fd` names a directory descriptor the host never receives.
    pub(crate) fn new(listener: UnixListener) -> io::Result<Self> {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let address = listener.local_addr()?;
        let path = address.as_pathname().ok_or(io::ErrorKind::InvalidInput)?;
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.file_type().is_socket() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self {
            listener,
            bound: (meta.dev(), meta.ino()),
        })
    }
}

const LINK_SOCKET: &str = "fleet-link.sock";

use crate::launch_settings::HostPolicy;

pub(super) fn configure_host(
    args: &mut Vec<OsString>,
    policy: HostPolicy,
    compiler: hirsel_core_ids::CompilerIdentity,
    bounds: crate::operator::Bounds,
    fleet_listen: Option<&str>,
    bucket: Option<String>,
) {
    args.extend(
        policy
            .bootstrap_arguments()
            .map(|n| OsString::from(n.to_string())),
    );
    args.push(OsString::from(fleet_listen.unwrap_or("-")));
    args.extend([
        OsString::from(policy.place_publish_slots.to_string()),
        OsString::from(policy.place_image_bytes.to_string()),
        OsString::from(compiler.0.to_string()),
        OsString::from(crate::operator::operator_uid().to_string()),
        OsString::from(bucket.as_deref().unwrap_or("-")),
    ]);
    args.extend(
        [
            bounds.recipe_bytes,
            bounds.closure_objects,
            bounds.object_bytes,
            bounds.decoded_bytes,
            bounds.members,
            bounds.edges,
        ]
        .map(|n| OsString::from(n.to_string())),
    );
    args.extend([OsString::from(bounds.state), OsString::from(bounds.target)]);
    args.extend(
        [
            policy.evolve_pause_rows,
            policy.evolve_rounds,
            policy.place_pack_processes,
        ]
        .map(|n| OsString::from(n.to_string())),
    );
}

#[derive(Clone, Copy)]
pub(super) enum CatalogMode {
    Service,
    Development,
    PackageDev,
}

pub(super) struct CatalogSettings<'a> {
    pub(super) compiler: hirsel_core_ids::CompilerIdentity,
    pub(super) bounds: crate::operator::Bounds,
    pub(super) max_places: u64,
    pub(super) idle_ms: u64,
    pub(super) fleet_listen: Option<&'a str>,
    pub(super) fleet_region: Option<&'a str>,
    pub(super) streamed: bool,
    pub(super) mode: CatalogMode,
}

impl<I: super::Images> super::Launcher<I> {
    pub(super) fn supervise_catalog(
        &mut self,
        program: PathBuf,
        state: PathBuf,
        control_name: OsString,
        (operator_name, operator): (OsString, Option<Operator>),
        policy: HostPolicy,
        settings: CatalogSettings<'_>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut args = vec![
            OsString::from("ctl"),
            control_name,
            OsString::from(settings.max_places.to_string()),
            OsString::from(settings.idle_ms.to_string()),
            operator_name,
        ];
        configure_host(
            &mut args,
            policy,
            settings.compiler,
            settings.bounds,
            settings.fleet_listen,
            self.supervisor
                .bucket
                .as_ref()
                .map(|bucket| bucket.preview()),
        );
        args.push(OsString::from(if settings.streamed {
            "streamed"
        } else {
            "-"
        }));
        args.push(OsString::from(policy.fleet_background.to_string()));
        let score_window_s = crate::operator_cli::fleet_settings::score_window_s()?;
        args.push(OsString::from(score_window_s.to_string()));
        args.push(OsString::from(
            crate::host::host_memory_capacity_bytes().to_string(),
        ));
        match settings.mode {
            CatalogMode::Service => args.push(OsString::from("-")),
            CatalogMode::Development => args.push(OsString::from("development")),
            CatalogMode::PackageDev => args.push(OsString::from("package-dev")),
        }
        args.extend([
            OsString::from(policy.dedicated_total.to_string()),
            OsString::from(hirsel_rt_reactor::tcp_settings()?.kernel_bytes.to_string()),
            OsString::from(hirsel_rt_reactor::udp_settings()?.kernel_bytes.to_string()),
            OsString::from(hirsel_rt_reactor::busy_poll_us()?.to_string()),
            OsString::from(if hirsel_rt_reactor::timestamp_settings()?.hw_timestamps {
                "1"
            } else {
                "0"
            }),
            OsString::from(settings.fleet_region.unwrap_or("-")),
        ]);
        crate::host::wsl_storage::create_store_dir_all(&state.join("catalog"))?;
        self.supervisor.broker.limits = policy.handover;
        self.bootstrap = Some(Bootstrap::new(
            program,
            args,
            state,
            operator,
            policy,
            self.sinks(),
            settings.mode,
        ));
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Next {
    After(Duration),
    Stop(i32),
}

pub(super) struct Schedule {
    policy: HostPolicy,
    next_delay: Duration,
}

impl Schedule {
    pub(super) fn ended(&mut self, code: Option<i32>, ran: Duration) -> Next {
        if let Some(code @ (64 | 74)) = code {
            return Next::Stop(code);
        }
        if ran >= Duration::from_secs(self.policy.healthy_reset) {
            self.next_delay = Duration::ZERO;
        }
        let delay = self.next_delay;
        self.next_delay = if delay.is_zero() {
            Duration::from_secs(self.policy.backoff_first)
        } else {
            delay
                .saturating_mul(2)
                .min(Duration::from_secs(self.policy.max))
        };
        Next::After(delay)
    }
}

struct Running {
    process: spawn::Spawned,
    watch: Watch,
    since: Instant,
    _telemetry: Option<Lease>,
}

pub(super) struct Bootstrap {
    program: PathBuf,
    args: Vec<OsString>,
    cwd: PathBuf,
    operator: Option<Operator>,
    uid: u32,
    mode: CatalogMode,
    sinks: Option<Sinks>,
    schedule: Schedule,
    running: Option<Running>,
    due: Option<Instant>,
    stopped: Option<i32>,
}

pub(super) fn command(
    program: &std::path::Path,
    operator: Option<(u32, (u64, u64))>,
    mode: CatalogMode,
) -> Command {
    let mut command =
        crate::child_env::platform_command(program, matches!(mode, CatalogMode::PackageDev));
    if let Some((uid, (dev, ino))) = operator {
        // SAFETY: getpid has no failure.
        let parent = unsafe { libc::getpid() };
        command.env(
            OPERATOR_ENV,
            format!("{parent}:{OPERATOR_FD}:{uid}:{dev}:{ino}"),
        );
    }
    command
}

impl Bootstrap {
    pub(super) fn new(
        program: PathBuf,
        args: Vec<OsString>,
        cwd: PathBuf,
        operator: Option<Operator>,
        policy: HostPolicy,
        sinks: Option<Sinks>,
        mode: CatalogMode,
    ) -> Self {
        // SAFETY: geteuid has no failure.
        let uid = unsafe { libc::geteuid() };
        Self {
            program,
            args,
            cwd,
            operator,
            uid,
            mode,
            sinks,
            schedule: Schedule {
                policy,
                next_delay: Duration::ZERO,
            },
            running: None,
            due: Some(Instant::now()),
            stopped: None,
        }
    }

    pub(super) fn pid(&self) -> Option<libc::pid_t> {
        self.running.as_ref().map(|r| r.process.pid())
    }

    pub(super) fn stopped(&self) -> Option<i32> {
        self.stopped
    }

    pub(super) fn timeout(&self) -> Option<Duration> {
        self.due
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    fn start(&mut self, poll: &Readiness) -> io::Result<()> {
        use std::os::unix::fs::FileTypeExt;
        let own_operator = self
            .operator
            .is_none()
            .then_some(hirsel_bundled::OPERATOR_SOCKET);
        for name in [
            Some(LINK_SOCKET),
            Some(super::journal::SOCKET),
            own_operator,
        ]
        .into_iter()
        .flatten()
        {
            let path = self.cwd.join(name);
            if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_socket()) {
                std::fs::remove_file(path)?;
            }
        }
        let mut command = command(
            &self.program,
            self.operator.as_ref().map(|o| (self.uid, o.bound)),
            self.mode,
        );
        command.args(&self.args);
        let null = File::options().read(true).open("/dev/null")?;
        let mut slots = vec![
            (above_launch_slots(null.as_raw_fd())?, Catalog::Stdin),
            (above_launch_slots(libc::STDOUT_FILENO)?, Catalog::Stdout),
            (above_launch_slots(libc::STDERR_FILENO)?, Catalog::Stderr),
        ];
        if let Some(operator) = &self.operator {
            slots.push((
                above_launch_slots(operator.listener.as_raw_fd())?,
                Catalog::Operator,
            ));
        }
        let lease = telemetry::inherit(
            self.sinks.as_ref(),
            Kind::CatalogHost,
            Catalog::Telemetry,
            "",
            &mut command,
            &mut slots,
        )?;
        let process = spawn::start(&command, &self.cwd, slots, None, false)?;
        let watch = match poll.watch_exit(&process) {
            Ok(watch) => watch,
            Err(error) => {
                let _ = process.signal(libc::SIGKILL);
                let _ = wait_pid(process.pid());
                return Err(error);
            }
        };
        self.running = Some(Running {
            process,
            watch,
            since: Instant::now(),
            _telemetry: lease,
        });
        Ok(())
    }

    pub(super) fn turn(&mut self, poll: &Readiness, events: &[Event]) -> io::Result<()> {
        if let Some(running) = &self.running
            && running.watch.fired(events)
        {
            let running = self.running.take().expect("checked above");
            drop(running.watch);
            let code = wait_pid(running.process.pid())?.code();
            drop(running.process);
            match self.schedule.ended(code, running.since.elapsed()) {
                Next::After(delay) => self.due = Some(Instant::now() + delay),
                Next::Stop(code) => {
                    self.due = None;
                    self.stopped = Some(code);
                }
            }
        }
        if self.running.is_none()
            && self.stopped.is_none()
            && self.due.is_some_and(|at| at <= Instant::now())
        {
            self.due = None;
            if let Err(error) = self.start(poll) {
                eprintln!("hirsel launcher: cannot start the platform host: {error}");
                let delay = match self.schedule.ended(None, Duration::ZERO) {
                    Next::After(delay) => delay,
                    Next::Stop(_) => unreachable!("a failed spawn has no exit code"),
                };
                self.due = Some(Instant::now() + delay);
            }
        }
        Ok(())
    }
}

impl Drop for Bootstrap {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            let _ = running.process.signal(libc::SIGKILL);
            let _ = wait_pid(running.process.pid());
        }
    }
}

pub(super) use hirsel_host_tools::peer_pid;

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn host_restart_backoff() {
        use crate::launch_settings::{self as settings, Assignments};
        let resolve = |rows: &[&str]| {
            let mut cli = Assignments::default();
            for row in rows {
                cli.insert(row)?;
            }
            let policy = HostPolicy::resolve(&mut cli, None)?;
            cli.finish()?;
            Ok::<_, String>(policy)
        };
        for field in settings::NUMERIC.iter().filter(|f| {
            ["host.operator.", "host.restart.", "host.gc."]
                .iter()
                .any(|prefix| f.key.starts_with(prefix))
        }) {
            assert!(
                resolve(&[&format!("{}=0", field.key)])
                    .unwrap_err()
                    .contains(field.key)
            );
        }
        for rows in [
            vec!["host.restart.backoff_first=4", "host.restart.max=3"],
            vec![
                "host.operator.source_bytes=16777216",
                "host.operator.manifest_bytes=1",
            ],
            vec!["host.operator.reply_bytes=4294967296"],
            vec!["host.operator.event_retention=4294967296"],
            vec!["host.operator.event_page=4294967296"],
            vec!["host.operator.workload_page=4294967296"],
            vec!["host.operator.diagnostics_bytes=16777189"],
            vec!["host.gc.interval=18446744073709551615"],
            vec!["host.operator.frame_bytes=1"],
            vec![
                "host.operator.frame_bytes=1",
                "host.operator.reply_bytes=100",
            ],
        ] {
            assert!(resolve(&rows).is_err(), "{rows:?}");
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        let document = "host_v1.Host(fleet:Some(FleetSettings(region:Some(\"eu-west\"))),max_places:Some(2),operator:Some(OperatorSettings(reply_bytes:Some(127))))";
        std::fs::write(file.path(), document).unwrap();
        let host =
            hirsel_config_schema::read_file::<hirsel_config_schema::host_v1::Host>(file.path())
                .unwrap();
        assert_eq!(host.max_places, Some(2));
        assert_eq!(
            host.fleet.as_ref().unwrap().region.as_deref(),
            Some("eu-west")
        );
        assert_eq!(
            HostPolicy::resolve(&mut Assignments::default(), Some(&host))
                .unwrap()
                .reply_bytes,
            127
        );
        let mut repeated = Assignments::default();
        repeated.insert("host.operator.reply_bytes=127").unwrap();
        assert!(
            HostPolicy::resolve(&mut repeated, Some(&host))
                .unwrap_err()
                .contains("host.operator.reply_bytes")
        );
        std::fs::write(
            file.path(),
            "host_v1.Host(evolve: Some(EvolveSettings(pause_rows: Some(0), rounds: Some(3))))",
        )
        .unwrap();
        let host =
            hirsel_config_schema::read_file::<hirsel_config_schema::host_v1::Host>(file.path())
                .unwrap();
        let from_file = HostPolicy::resolve(&mut Assignments::default(), Some(&host)).unwrap();
        let from_cli = resolve(&["evolve.pause_rows=0", "evolve.rounds=3"]).unwrap();
        for policy in [from_file, from_cli] {
            assert_eq!((policy.evolve_pause_rows, policy.evolve_rounds), (0, 3));
        }
        assert!(
            resolve(&["evolve.rounds=0"])
                .unwrap_err()
                .contains("evolve.rounds")
        );
        assert_eq!(HostPolicy::default().fleet_background, 1);
        assert_eq!(
            resolve(&["host.fleet.background=8"])
                .unwrap()
                .fleet_background,
            8
        );
        assert!(
            resolve(&["host.fleet.background=0"])
                .unwrap_err()
                .contains("host.fleet.background")
        );
        assert!(
            resolve(&["host.fleet.background=65"])
                .unwrap_err()
                .contains("host.fleet.background")
        );
        let custom = resolve(&[
            "host.restart.backoff_first=2",
            "host.restart.max=3",
            "host.restart.healthy_reset=5",
        ])
        .unwrap();
        let mut changed = Schedule {
            policy: custom,
            next_delay: Duration::ZERO,
        };
        for secs in [0, 2, 3, 3] {
            assert_eq!(
                changed.ended(Some(75), Duration::ZERO),
                Next::After(Duration::from_secs(secs))
            );
        }
        assert_eq!(
            changed.ended(None, Duration::from_secs(5)),
            Next::After(Duration::ZERO)
        );
        let mut s = Schedule {
            policy: HostPolicy::default(),
            next_delay: Duration::ZERO,
        };
        let quick = Duration::from_millis(10);
        let mut delays = Vec::new();
        for _ in 0..12 {
            match s.ended(Some(75), quick) {
                Next::After(d) => delays.push(d.as_secs()),
                Next::Stop(_) => panic!("75 stopped the host"),
            }
        }
        assert_eq!(delays, [0, 1, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300]);
        assert_eq!(s.ended(None, quick), Next::After(Duration::from_secs(300)));
        assert_eq!(s.ended(Some(75), 5 * MIN), Next::After(Duration::ZERO));
        assert_eq!(
            s.ended(Some(75), quick),
            Next::After(Duration::from_secs(1))
        );
        assert_eq!(
            s.ended(Some(75), 4 * MIN),
            Next::After(Duration::from_secs(2))
        );
        assert_eq!(s.ended(Some(64), quick), Next::Stop(64));
        assert_eq!(
            Schedule {
                policy: HostPolicy::default(),
                next_delay: Duration::ZERO
            }
            .ended(Some(74), 10 * MIN),
            Next::Stop(74)
        );
    }
}
