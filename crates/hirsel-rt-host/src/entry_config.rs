//! The process launch ABI emitted by the native linker.
use super::{
    CompilerOperations, EnvOperations, LaunchChannels, ProcessOperations, Requirement,
    SecretOperations, StartupError, hirsel_core_os_env_ops,
};
use crate::{
    os::{DirectoryOperations, OsProvider, hirsel_core_os_directory_ops},
    os_net::hirsel_core_os_socket_activation,
    stop_signals::hirsel_core_os_process_ops,
};
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_kernel::{
    entry::Grant,
    installed::Installed,
    process::{Config, View},
    provider::Provider,
    units::{self, DedicatedConfig},
    units_lang::cores::CoresRoot,
};
use std::{io, os::fd::OwnedFd};

/// Starts an OS Net grant and receives a launcher-owned listener.
pub struct SocketActivation {
    pub(crate) receive: unsafe fn() -> io::Result<Option<OwnedFd>>,
    pub(crate) rules: unsafe fn(
        &[hirsel_core_net::RuleView],
    ) -> Option<
        hirsel_rt_kernel::installed::Installed<crate::net::RulesStorage>,
    >,
    pub(crate) empty_rules:
        fn() -> hirsel_rt_kernel::installed::Installed<crate::net::RulesStorage>,
    pub(crate) unix_probe: fn() -> io::Result<()>,
    pub(crate) unix_roots: unsafe fn(
        &mut OsProvider,
        &[hirsel_core_net::RuleView],
        Option<std::os::fd::BorrowedFd<'_>>,
    ) -> Result<(), StartupError>,
    pub(crate) operator: unsafe fn() -> io::Result<Option<crate::os::InheritedOperator>>,
    pub(crate) receive_launch: fn(bool) -> Result<LaunchChannels, StartupError>,
    pub(crate) receive_rights: crate::secret::rights::Receive,
    /// Answers the launcher's ingress challenge, whose rights are Net sockets.
    pub(crate) ingress: unsafe fn() -> io::Result<()>,
}

/// The launcher's pool designations, in Loader parameter order.
#[repr(C)]
pub struct LoaderGrants {
    pub names: *const View,
    pub len: usize,
    /// Returns the pool's host-issued handle, or zero when the pool is unavailable.
    pub resolve: unsafe extern "C" fn(View) -> u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct OsConfig {
    pub root_limit: u64,
    pub args: *const View,
    pub args_len: usize,
    pub directories: *const View,
    pub directories_len: usize,
    /// Bit k grants kind k (1..9); Dirs use explicit paths, Args always exists.
    pub grant_mask: u64,
    pub stdout_fd: i32,
    pub stderr_fd: i32,
    /// Main's declaration order. Constructor refuses a missing requirement.
    pub parameters: *const Requirement,
    pub parameters_len: usize,
    pub net_rules: *const hirsel_core_net::RuleView,
    pub net_rules_len: usize,
    /// Executable target, emitted by the linker for either native backend.
    pub target: View,
    /// Installed by the native linker for a launch with directory grants.
    pub directory_ops: *const DirectoryOperations,
    /// Installed by the native linker for a launch with a live Process grant.
    pub process_ops: *const ProcessOperations,
    /// Installed by the native linker for a launch with a Net grant.
    pub socket_activation: *const SocketActivation,
    pub secret_grants: *const [View; 3],
    pub secret_grants_len: usize,
    /// Installed by the native linker for a launch with Secret grants.
    pub secret_ops: *const SecretOperations,
    pub env_patterns: View,
    /// Installed by the native linker for a launch with an Env grant.
    pub env_ops: *const EnvOperations,
    pub exec_bindings: *const crate::exec::Binding,
    pub exec_bindings_len: usize,
    pub exec_ops: *const crate::exec::Operations,
    /// One `[parameter, source, policy]` record per Cred parameter (TLS-7).
    pub cred_grants: *const [View; 3],
    pub cred_grants_len: usize,
    /// The entry revision, or null for an embedder without one.
    pub revision: *const [u8; 32],
    /// Zero for an ordinary program. One selects the default Place allowance.
    /// Other values carry the resolved allowance plus one.
    pub place: u64,
    pub compiler_ops: *const CompilerOperations,
    pub stdin_secret_ops: *const crate::stdin_secret::Operations,
    pub cred_ops: *const crate::cred::GrantOperations,
    pub loaders: *const LoaderGrants,
    /// Installed by the native linker for a launch with a Places or Seed grant.
    pub places_ops: *const super::startup::PlacesOperations,
    /// Installed by the native linker exactly when `place` is nonzero.
    pub place_ops: *const super::launch_options::PlaceOperations,
    /// Configured `build.workers` count, or 0 when omitted to derive `max(1, C - P)`.
    pub workers: u64,
    /// Reached native foreign interfaces' thread declarations (`0 = Any`, `1 = Own`, `2 = Initial`),
    /// in ascending foreign-leaf order (FFI-2, FFI-7). Empty when no native interface is reached.
    pub foreign_pins: *const u8,
    pub foreign_pins_len: usize,
    /// Zero if ungranted, otherwise the `Cores` count plus one.
    pub cores: u64,
}
// Launcher wire: spin duration, dedicated CPUs ("-" for an unpinned
// Darwin shard), and pool CPUs. Topology is checked against the child cpuset.
fn parse_cores(text: &str) -> Option<(u32, units::CorePlan)> {
    let mut lines = text.lines();
    let spin = lines.next()?.parse().ok()?;
    let dedicated_cpus = lines
        .next()?
        .split_ascii_whitespace()
        .map(|cpu| {
            if cpu == "-" {
                Some(None)
            } else {
                cpu.parse().ok().map(Some)
            }
        })
        .collect::<Option<_>>()?;
    let pool_cpus = lines
        .next()?
        .split_ascii_whitespace()
        .map(|cpu| cpu.parse().ok())
        .collect::<Option<_>>()?;
    lines.next().is_none().then_some((
        spin,
        units::CorePlan {
            dedicated_cpus,
            pool_cpus,
        },
    ))
}

impl OsConfig {
    pub fn cores_grant(&self) -> Option<u32> {
        u32::try_from(self.cores.checked_sub(1)?).ok()
    }

    pub(super) fn bind_cores(
        &self,
        requirements: &[Requirement],
        describe: bool,
        provider: *const Provider,
        grants: &mut Vec<Grant>,
    ) -> Option<Installed<CoresRoot>> {
        let count = if describe {
            Some(0)
        } else {
            self.cores_grant()
        }?;
        if !requirements.iter().any(|r| r.is(GrantKind::Cores)) {
            return None;
        }
        let root = CoresRoot::new(count);
        grants.push(Grant {
            kind: GrantKind::Cores as u8,
            provider,
            handle: root.word(),
            terminal: false,
        });
        Some(Installed::new(root))
    }

    pub fn dedicated_config(&self) -> DedicatedConfig {
        DedicatedConfig {
            cores: self.cores_grant().unwrap_or(0) as usize,
            ..DedicatedConfig::default()
        }
    }

    /// Replay supplies zero shards. Host placement never enters launch metadata.
    pub fn core_placement(
        &self,
        dedicated: &mut DedicatedConfig,
    ) -> Result<Option<units::CorePlan>, u8> {
        if dedicated.cores == 0 {
            return Ok(None);
        }
        let Some(path) = std::env::var_os("HIRSEL_CORES_SETTINGS") else {
            return Ok(None);
        };
        let parsed = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| parse_cores(&s));
        let Some((spin, plan)) = parsed else {
            hirsel_rt_kernel::process::diagnostic(
                self.stderr_fd,
                b"not started: invalid HIRSEL_CORES_SETTINGS\n",
            );
            return Err(hirsel_rt_kernel::process::NOT_STARTED);
        };
        dedicated.spin_us = spin;
        Ok(Some(plan))
    }

    pub fn launch_units(
        &self,
        mut dedicated: DedicatedConfig,
        run: &(dyn Fn() -> u8 + Sync),
    ) -> u8 {
        let placement = match self.core_placement(&mut dedicated) {
            Ok(plan) => plan,
            Err(status) => return status,
        };
        units::launch_with_dedicated(
            1,
            self.workers,
            dedicated,
            placement,
            self.root_limit,
            self.stderr_fd,
            run,
        )
    }

    pub(crate) fn with_default_operations(&self) -> Self {
        Self {
            directory_ops: &hirsel_core_os_directory_ops,
            process_ops: &hirsel_core_os_process_ops,
            socket_activation: &hirsel_core_os_socket_activation,
            secret_ops: &crate::secret::hirsel_core_os_secret_ops,
            env_ops: &hirsel_core_os_env_ops,
            compiler_ops: &crate::host::compiler::hirsel_core_os_compiler_ops,
            stdin_secret_ops: &crate::stdin_secret::hirsel_core_os_stdin_secret_ops,
            cred_ops: &crate::cred::hirsel_core_os_cred_ops,
            places_ops: &super::startup::hirsel_core_os_places_ops,
            place_ops: if self.place != 0 {
                &super::launch_options::hirsel_core_os_place_ops
            } else {
                std::ptr::null()
            },
            ..*self
        }
    }

    pub(super) unsafe fn init_wake_phases(&self) {
        // SAFETY: `place_ops` is non-null only for Place programs; `self` is pinned by the launcher.
        if let Some(ops) = unsafe { self.place_ops.as_ref() } {
            unsafe { (ops.init_wake_phases)(self) };
        }
    }

    pub(super) fn note_image_slot(&self, launch: &hirsel_core_ids::launch::Metadata) {
        // SAFETY: `place_ops` is non-null only for Place programs.
        if let Some(ops) = unsafe { self.place_ops.as_ref() } {
            (ops.note_image_slot)(launch);
        }
    }
}

/// Look up an explicitly configured kind/ordinal before entry. Zero is missing.
/// # Safety
/// Config and its immutable metadata table remain pinned by the process owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_entry_grant(
    config: *const Config,
    kind: u8,
    mut index: usize,
) -> u64 {
    // SAFETY: only in-range metadata entries are read.
    unsafe {
        let config = &*config;
        for n in 0..config.capabilities_len {
            let grant = &*config.capabilities.add(n);
            if grant.kind == kind {
                if index == 0 {
                    // Loader and Cores take the handle itself as an entry operand.
                    return if grant.is(GrantKind::Loader) || grant.is(GrantKind::Cores) {
                        grant.handle
                    } else if kind == GrantKind::Dir as u8 {
                        (n as u64 + 1) | (grant.handle & hirsel_core_ids::host_op::DIR_READ_ONLY)
                    } else {
                        n as u64 + 1
                    };
                }
                index -= 1;
            }
        }
        0
    }
}
/// Check the external configuration before task startup, including repeated Dirs.
/// # Safety
/// Requirements and config are live borrowed tables with exact extents.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_entry_grants_present(
    config: *const Config,
    requirements: *const Requirement,
    len: usize,
) -> bool {
    // SAFETY: table extents are the driver's borrowed configuration inputs.
    unsafe {
        (0..len).all(|n| {
            let r = &*requirements.add(n);
            (!r.is(GrantKind::Hub) || r.bound_hub())
                && (!r.is(GrantKind::ChildCall) || r.bound_child_call())
                && hirsel_core_entry_grant(config, r.kind, r.ordinal()) != 0
        })
    }
}
