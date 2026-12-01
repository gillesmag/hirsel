//! Exec startup checks and run-owned grants.
use hirsel_core_net::exec::ExecRules;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use hirsel_core_net::exec::{PinnedProfile, Policy};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::collections::BTreeMap;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::io;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::sync::Arc;

#[path = "exec_launch.rs"]
mod launch;
#[path = "../exec/narrow.rs"]
pub mod narrow;
pub(crate) use launch::Launch;
pub use launch::{Binding, Operations};
pub(crate) use narrow::NarrowedGrant;

pub enum Grant {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Native {
        custody: crate::host::exec_helper::Custody,
        profiles: Arc<BTreeMap<String, PinnedProfile>>,
        rules: ExecRules,
    },
    Served {
        rules: ExecRules,
    },
}

fn served_exec() -> &'static Grant {
    static GRANT: std::sync::OnceLock<Grant> = std::sync::OnceLock::new();
    GRANT.get_or_init(|| Grant::Served {
        rules: ExecRules::universal(),
    })
}

impl Grant {
    /// A served generation names the universal root. A narrowed or native
    /// grant points to the immutable grant pinned by its run.
    pub unsafe fn from_handle<'a>(handle: u64) -> &'a Self {
        if handle & crate::provider::PORT_ROOT != 0 {
            served_exec()
        } else {
            unsafe { &*(handle as *const Self) }
        }
    }

    pub(crate) fn rules(&self) -> &ExecRules {
        match self {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Native { rules, .. } => rules,
            Self::Served { rules } => rules,
        }
    }

    fn with_rules(&self, rules: ExecRules) -> Self {
        match self {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Native {
                custody, profiles, ..
            } => Self::Native {
                custody: custody.clone(),
                profiles: profiles.clone(),
                rules,
            },
            Self::Served { .. } => Self::Served { rules },
        }
    }

    /// A native grant whose children `custody` holds, and its approval lines.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn prepare(
        policy: Policy,
        custody: crate::host::exec_helper::Custody,
    ) -> Result<(Self, Vec<String>), String> {
        let rules = policy.rules();
        let (profiles, lines) = policy.pin_images()?;
        Ok((
            Self::Native {
                custody,
                profiles: Arc::new(profiles),
                rules,
            },
            lines,
        ))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn unprivileged(uids: [libc::uid_t; 3], effective: [u32; 2], permitted: [u32; 2]) -> bool {
    !uids.contains(&0) && effective == [0; 2] && permitted == [0; 2]
}

/// Exec's startup checks: an unprivileged run on a host that can confine
/// opens, start children and pin their images.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn probe() -> io::Result<()> {
    crate::host::exec::probe()
}
