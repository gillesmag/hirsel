//! The process launch ABI emitted by the native linker.
use super::{
    CompilerOperations, EnvOperations, ProcessOperations, Requirement, SecretOperations,
    SocketActivation, hirsel_core_os_env_ops,
};
use crate::{
    os::{DirectoryOperations, hirsel_core_os_directory_ops},
    os_net::hirsel_core_os_socket_activation,
    stop_signals::hirsel_core_os_process_ops,
};
use hirsel_rt_kernel::process::View;

#[repr(C)]
#[derive(Clone, Copy)]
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
}
impl OsConfig {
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
            ..*self
        }
    }
}
