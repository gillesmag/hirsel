//! Grant-gated startup operation tables for embedded Places.
//!
//! The native archive emitter populates each pointer in [`EmbedGrantOps`] only
//! when the Place's entry parameters declare that grant, so embedded Places
//! without `Net`/`Secret`/`Exec`/`Compiler` dead-strip the unused host/crypto/
//! evaluator closures at link time.
use super::grants::{ParsedSecret, check_target_net_rule_full};
use hirsel_rt_kernel::{installed::Installed, run_stop::Execution};
use std::sync::Arc;

/// Grant-gated `Net` startup operations for embedded Places.
pub struct EmbedNetOps {
    pub(crate) check_target_rule: fn(hirsel_core_layout::Target, &str) -> Result<(), String>,
    pub(crate) build_rules:
        fn(&[String]) -> Result<Installed<hirsel_rt_host::net::RulesStorage>, String>,
}

#[unsafe(no_mangle)]
pub static hirsel_embed_net_ops: EmbedNetOps = EmbedNetOps {
    check_target_rule: check_target_net_rule_full,
    build_rules: |rules| {
        let storage = if rules.is_empty() {
            hirsel_rt_host::net::RulesStorage::default()
        } else {
            let parsed = hirsel_core_net::NetGrant::parse(rules)?;
            hirsel_rt_host::net::RulesStorage::new(parsed.rules)
        };
        Ok(Installed::new(storage))
    },
};

/// Grant-gated `Secret` startup operations for embedded Places.
pub struct EmbedSecretOps {
    pub(crate) valid_policy: fn(&str) -> bool,
    pub(crate) read_all:
        fn(&[ParsedSecret]) -> Result<Installed<Vec<hirsel_rt_host::secret::Granted>>, String>,
}

#[unsafe(no_mangle)]
pub static hirsel_embed_secret_ops: EmbedSecretOps = EmbedSecretOps {
    valid_policy: |policy| hirsel_core_net::SecretPolicy::parse(policy).is_some(),
    read_all: |parsed| {
        let mut secrets = Vec::with_capacity(parsed.len());
        for (idx, s) in parsed.iter().enumerate() {
            let src = format!("file:{}", s.path.display());
            let granted = hirsel_rt_host::secret::read_grant(
                [s.param.as_bytes(), src.as_bytes(), s.policy.as_bytes()],
                idx as u64,
            )
            .map_err(|detail| format!("Secret grant `{}` {detail}", s.param))?;
            secrets.push(granted);
        }
        Ok(Installed::new(secrets))
    },
};

/// Grant-gated `Exec` startup operations for embedded Places.
pub struct EmbedExecOps {
    pub(crate) parse_request: fn(&str) -> Result<hirsel_core_net::exec::Request, String>,
    pub(crate) start: fn(
        &[hirsel_core_net::exec::Request],
        &[u8],
        u32,
        &Arc<Execution>,
    ) -> Result<Installed<Box<[hirsel_rt_host::exec::Grant]>>, String>,
}

#[unsafe(no_mangle)]
pub static hirsel_embed_exec_ops: EmbedExecOps = EmbedExecOps {
    parse_request: |raw| hirsel_core_net::exec::Request::parse(raw).map_err(String::from),
    start: |requests, helper, timeout, execution| {
        let exec = hirsel_rt_host::host::embed_exec(requests, helper, timeout, execution)?;
        Ok(Installed::new(exec))
    },
};

/// Grant-gated startup operations supplied by the native archive emitter.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EmbedGrantOps {
    pub net: *const EmbedNetOps,
    pub secret: *const EmbedSecretOps,
    pub exec: *const EmbedExecOps,
    pub compiler: *const hirsel_rt_host::entry::CompilerOperations,
}

// SAFETY: `EmbedGrantOps` holds immutable pointers to static operation tables.
unsafe impl Send for EmbedGrantOps {}
unsafe impl Sync for EmbedGrantOps {}

impl EmbedGrantOps {
    pub const fn all() -> Self {
        Self {
            net: &hirsel_embed_net_ops,
            secret: &hirsel_embed_secret_ops,
            exec: &hirsel_embed_exec_ops,
            compiler: &hirsel_rt_host::host::compiler::hirsel_core_os_compiler_ops,
        }
    }
}
