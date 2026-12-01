//! The grants of one Execution that shares its process with others, built from
//! its launch plan. Nothing is read from the process: no argv, environment,
//! working directory, inherited descriptor or signal.
use super::{
    COMPILER, CRED, ENV, EXEC, FOREIGN, LOADER, Metadata, NET, OsConfig, OsProcess, OsProvider,
    PLACES, SECRET, SEED, STDIN, Scope, ServingStartup, StopRequest, report_startup,
};
use hirsel_core_ids::launch::READ_ONLY_DIR_PREFIX;
use hirsel_core_net::{LaunchPlan, RuleView};
use hirsel_rt_kernel::{
    entry::Requirement,
    process::{Config, View},
};
use std::{
    io,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::PathBuf,
    sync::Arc,
};

/// What the host gives one Execution in place of a process's surroundings.
pub struct ExecutionScope {
    /// A relative Dir designation resolves in this directory.
    pub workdir: OwnedFd,
    pub args: Vec<Vec<u8>>,
    pub launch: Metadata,
    pub stdout: Option<OwnedFd>,
    /// This Execution's own diagnostic stream.
    pub stderr: Option<OwnedFd>,
    pub serving: Option<ServingScope>,
}

/// A served Place's streams and scratch directory.
pub struct ServingScope {
    pub front: UnixStream,
    pub control: UnixStream,
    /// The `places` stream of a Place with a `Places` or `places.Seed` parameter.
    pub places: Option<UnixStream>,
    /// An absolute path.
    pub scratch: PathBuf,
}

#[derive(Debug)]
pub enum ExecutionRefusal {
    /// The plan grants a kind that only a dedicated process holds.
    Kind(u8),
    /// A Dir designation resolved from a process's environment or descriptors.
    Designation(String),
    /// The grants could not be opened. The scope's Stderr has the lines.
    Startup(io::Error),
}

/// The launch record a plan describes, in the layout the linker emits.
struct Record {
    directories: Vec<View>,
    parameters: Vec<Requirement>,
    names: Vec<View>,
    rules: Vec<RuleView>,
    _rule_text: Vec<Option<String>>,
}

/// Owns the provider, the capability table, the directories and the streams.
/// Keep it until the Execution's last Unit has retired.
pub struct ExecutionGrants {
    process: Box<OsProcess>,
    _record: Box<Record>,
}

// SAFETY: the pointers designate storage this owner pins. Startup is done, and
// the provider's tables are shared across slot threads behind their own locks.
unsafe impl Send for ExecutionGrants {}

fn view(text: &str) -> View {
    View {
        data: text.as_ptr(),
        len: text.len(),
    }
}

impl ExecutionGrants {
    pub fn open(plan: &LaunchPlan, scope: ExecutionScope) -> Result<Self, ExecutionRefusal> {
        const DEDICATED: [u8; 8] = [STDIN, ENV, SECRET, FOREIGN, EXEC, CRED, COMPILER, LOADER];
        let granted = |kind: u8| {
            plan.grant_mask & (1 << kind) != 0 || plan.parameters.iter().any(|p| p.kind == kind)
        };
        if let Some(kind) = DEDICATED.into_iter().find(|kind| granted(*kind)) {
            return Err(ExecutionRefusal::Kind(kind));
        }
        // As for a dedicated child, a `places` stream comes only with a grant that uses it.
        let places = scope.serving.as_ref().is_some_and(|s| s.places.is_some());
        if places && !granted(PLACES) && !granted(SEED) {
            return Err(ExecutionRefusal::Startup(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a places stream, but no grant that uses it",
            )));
        }
        for slot in &plan.directories {
            let path = slot.strip_prefix(READ_ONLY_DIR_PREFIX).unwrap_or(slot);
            if path.starts_with('\0') {
                return Err(ExecutionRefusal::Designation(slot.clone()));
            }
        }
        let (rules, rule_text): (Vec<_>, Vec<_>) =
            hirsel_core_net::launch_rule_rows(&plan.net_rules, &plan.unix_roots)
                .into_iter()
                .unzip();
        let record = Box::new(Record {
            directories: plan.directories.iter().map(|slot| view(slot)).collect(),
            parameters: plan
                .parameters
                .iter()
                .map(|parameter| Requirement {
                    kind: parameter.kind,
                    index: parameter.index as usize,
                })
                .collect(),
            names: plan.parameters.iter().map(|p| view(&p.name)).collect(),
            rules,
            _rule_text: rule_text,
        });
        let input = OsConfig {
            root_limit: plan.root_limit,
            directories: record.directories.as_ptr(),
            directories_len: record.directories.len(),
            grant_mask: plan.grant_mask,
            stdout_fd: -1,
            stderr_fd: -1,
            parameters: record.parameters.as_ptr(),
            parameters_len: record.parameters.len(),
            net_rules: record.rules.as_ptr(),
            net_rules_len: record.rules.len(),
            target: view(&plan.target),
            directory_ops: &crate::os::hirsel_core_os_directory_ops,
            process_ops: &crate::stop_signals::EXECUTION_PROCESS_OPS,
            socket_activation: if granted(NET) {
                &crate::os_net::hirsel_core_os_socket_activation
            } else {
                std::ptr::null()
            },
            places_ops: if places {
                &super::startup::hirsel_core_os_places_ops
            } else {
                std::ptr::null()
            },
            ..OsConfig::default()
        };
        let startup = |error: io::Error| ExecutionRefusal::Startup(error);
        let report = scope
            .stderr
            .as_ref()
            .map(OwnedFd::try_clone)
            .transpose()
            .map_err(startup)?;
        let (control, places, scratch) = match scope.serving {
            Some(serving) => {
                for stream in [&serving.front, &serving.control] {
                    stream.peer_addr().map_err(startup)?;
                    stream.set_nonblocking(true).map_err(startup)?;
                }
                if let Some(stream) = &serving.places {
                    stream.peer_addr().map_err(startup)?;
                }
                (
                    Some((serving.control.into(), serving.front.into())),
                    serving.places.map(OwnedFd::from),
                    Some(serving.scratch),
                )
            }
            None => (None, None, None),
        };
        let scope = Scope {
            args: scope.args,
            skip: 0,
            describe: false,
            install: false,
            isolated_store: None,
            inherited_store: None,
            env: None,
            launch: Box::new(scope.launch),
            listener: None,
            operator: None,
            resolver: Default::default(),
            control,
            scratch,
            exec: None,
            terminal: [false; 3],
            stdin: None,
            stdout: scope.stdout,
            stderr: scope.stderr,
            describe_out: None,
            compiler: None,
            places,
            workdir: Some(scope.workdir),
        };
        // SAFETY: `record` and the plan pin every table the launch record names.
        match unsafe { OsProcess::open(&input, scope, OsProvider::probe_directory) } {
            Ok(process) => Ok(Self {
                process,
                _record: record,
            }),
            Err(error) => {
                let kind = error.kind();
                if let Some(report) = report {
                    // SAFETY: one name per parameter, pinned by the plan.
                    unsafe { report_startup(error, report.as_raw_fd(), record.names.as_ptr()) };
                }
                Err(ExecutionRefusal::Startup(kind.into()))
            }
        }
    }

    /// The root's configuration. Its pointers live as long as this owner.
    pub fn config(&self) -> Config {
        self.process.config
    }

    /// The startup resources to install on the Execution before its root runs.
    pub fn serving_startup(&self) -> Option<Arc<ServingStartup>> {
        self.process
            .host
            .as_ref()
            .map(|(startup, _)| startup.clone())
    }

    /// Present when the entry takes a Process grant.
    pub fn stop_request(&self) -> Option<StopRequest> {
        self.process._stop.as_ref()?.request()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_net::LaunchParameter;

    fn open(workdir: &std::path::Path, plan: &LaunchPlan) -> Result<(), io::ErrorKind> {
        let scope = ExecutionScope {
            workdir: std::fs::File::open(workdir).unwrap().into(),
            args: Vec::new(),
            launch: Metadata::source("test", 1, false),
            stdout: None,
            stderr: None,
            serving: None,
        };
        match ExecutionGrants::open(plan, scope) {
            Ok(_) => Ok(()),
            Err(ExecutionRefusal::Startup(error)) => Err(error.kind()),
            Err(other) => panic!("{other:?}"),
        }
    }

    /// A relative designation resolves in the Execution's workdir, never in
    /// the process's working directory.
    #[test]
    fn relative_directories_resolve_in_each_workdir() {
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir(first.path().join("seen")).unwrap();
        let plan = LaunchPlan {
            parameters: (0..2)
                .map(|index| LaunchParameter {
                    kind: super::super::DIR,
                    index,
                    name: format!("dir{index}"),
                })
                .collect(),
            directories: vec![format!("{READ_ONLY_DIR_PREFIX}seen"), "made".into()],
            grant_mask: 0,
            net_rules: Vec::new(),
            unix_roots: Default::default(),
            env_patterns: None,
            secret_grants: Vec::new(),
            cred_grants: Vec::new(),
            loader_pools: Vec::new(),
            root_limit: 1 << 20,
            place_allowance: None,
            target: "test".into(),
        };
        assert_eq!(open(first.path(), &plan), Ok(()));
        assert!(first.path().join("made").is_dir());
        // The read-only directory exists only in the first workdir.
        assert_eq!(open(second.path(), &plan), Err(io::ErrorKind::NotFound));
        assert!(!second.path().join("made").exists());
        std::fs::create_dir(second.path().join("seen")).unwrap();
        assert_eq!(open(second.path(), &plan), Ok(()));
        assert!(second.path().join("made").is_dir());
    }

    fn serve(plan: &LaunchPlan, places: bool) -> Result<(), ExecutionRefusal> {
        let dir = tempfile::tempdir().unwrap();
        let ((front, _f), (control, _c)) =
            (UnixStream::pair().unwrap(), UnixStream::pair().unwrap());
        let (stream, _p) = UnixStream::pair().unwrap();
        let scope = ExecutionScope {
            workdir: std::fs::File::open(dir.path()).unwrap().into(),
            args: Vec::new(),
            launch: Metadata::source("test", 1, false),
            stdout: None,
            stderr: None,
            serving: Some(ServingScope {
                front,
                control,
                places: places.then_some(stream),
                scratch: dir.path().into(),
            }),
        };
        ExecutionGrants::open(plan, scope).map(drop)
    }

    /// A packed Hub's `Places` grant is served from the `places` stream its start
    /// carries, as a dedicated child's is from `HIRSEL_PLACES`: without the stream the
    /// grant has no service, and a stream with no grant that uses it is refused.
    #[test]
    fn a_packed_places_grant_takes_the_stream_of_its_start() {
        let plan = |kind| LaunchPlan {
            parameters: vec![LaunchParameter {
                kind,
                index: 0,
                name: "rooms".into(),
            }],
            directories: Vec::new(),
            grant_mask: 0,
            net_rules: Vec::new(),
            unix_roots: Default::default(),
            env_patterns: None,
            secret_grants: Vec::new(),
            cred_grants: Vec::new(),
            loader_pools: Vec::new(),
            root_limit: 1 << 20,
            place_allowance: None,
            target: "test".into(),
        };
        assert!(serve(&plan(PLACES), true).is_ok());
        assert!(serve(&plan(PLACES), false).is_err());
        assert!(serve(&plan(super::super::RANDOM), true).is_err());
    }
}
