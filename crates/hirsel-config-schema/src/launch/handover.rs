use super::{Assignments, TIME_MS_MAX, merge};
use crate::host_v1::HandoverSettings;

/// Broker limits, checked before the launcher accepts a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandoverLimits {
    pub max_sockets: u32,
    pub max_socket_state_bytes: u32,
    pub max_total_state_bytes: u64,
    pub fence_timeout_ms: u64,
    pub old_exit_timeout_ms: u64,
    pub escrow_ttl_ms: u64,
}

impl Default for HandoverLimits {
    fn default() -> Self {
        Self {
            max_sockets: 4096,
            max_socket_state_bytes: 65536,
            max_total_state_bytes: 16777216,
            fence_timeout_ms: 500,
            old_exit_timeout_ms: 2000,
            escrow_ttl_ms: 30000,
        }
    }
}

impl HandoverLimits {
    pub fn resolve(cli: &mut Assignments, file: Option<&HandoverSettings>) -> Result<Self, String> {
        let defaults = Self::default();
        let mut read = |field: &str, from_file, default, max| -> Result<u64, String> {
            let key = format!("host.handover.{field}");
            let assigned = cli
                .take(&key)
                .map(|s| s.parse::<u64>())
                .transpose()
                .map_err(|_| format!("{key} requires a u64"))?;
            let n = merge(&key, assigned, from_file)?.unwrap_or(default);
            if !(1..=max).contains(&n) {
                return Err(format!("{key}: {n} is outside 1 through {max}"));
            }
            Ok(n)
        };
        Ok(Self {
            max_sockets: u32::try_from(read(
                "max_sockets",
                file.and_then(|s| s.max_sockets),
                u64::from(defaults.max_sockets),
                u64::from(defaults.max_sockets),
            )?)
            .map_err(|e| e.to_string())?,
            max_socket_state_bytes: u32::try_from(read(
                "max_socket_state_bytes",
                file.and_then(|s| s.max_socket_state_bytes),
                u64::from(defaults.max_socket_state_bytes),
                u64::from(defaults.max_socket_state_bytes),
            )?)
            .map_err(|e| e.to_string())?,
            max_total_state_bytes: read(
                "max_total_state_bytes",
                file.and_then(|s| s.max_total_state_bytes),
                defaults.max_total_state_bytes,
                defaults.max_total_state_bytes,
            )?,
            fence_timeout_ms: read(
                "fence_timeout_ms",
                file.and_then(|s| s.fence_timeout_ms),
                defaults.fence_timeout_ms,
                TIME_MS_MAX,
            )?,
            old_exit_timeout_ms: read(
                "old_exit_timeout_ms",
                file.and_then(|s| s.old_exit_timeout_ms),
                defaults.old_exit_timeout_ms,
                TIME_MS_MAX,
            )?,
            escrow_ttl_ms: read(
                "escrow_ttl_ms",
                file.and_then(|s| s.escrow_ttl_ms),
                defaults.escrow_ttl_ms,
                TIME_MS_MAX,
            )?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Limits, host_v1::Host};

    #[test]
    fn handover_limits_check_both_sources_and_reject_duplicates() {
        let host = Host::read(b"host_v1.Host(handover: Some(HandoverSettings(max_sockets: Some(12), fence_timeout_ms: Some(31))))", Limits::default()).unwrap();
        let mut args = Assignments::default();
        args.insert("host.handover.old_exit_timeout_ms=7").unwrap();
        let limits = HandoverLimits::resolve(&mut args, host.handover.as_ref()).unwrap();
        assert_eq!(
            limits,
            HandoverLimits {
                max_sockets: 12,
                fence_timeout_ms: 31,
                old_exit_timeout_ms: 7,
                ..Default::default()
            }
        );
        args.finish().unwrap();
        let mut args = Assignments::default();
        args.insert("host.handover.max_sockets=12").unwrap();
        assert!(HandoverLimits::resolve(&mut args, host.handover.as_ref()).is_err());
        for (field, max) in [
            ("max_sockets", 4096u64),
            ("max_socket_state_bytes", 65536u64),
            ("max_total_state_bytes", 16777216u64),
            ("fence_timeout_ms", 18446744073709u64),
            ("old_exit_timeout_ms", 18446744073709u64),
            ("escrow_ttl_ms", 18446744073709u64),
        ] {
            for n in [0, max, max + 1] {
                let mut args = Assignments::default();
                args.insert(&format!("host.handover.{field}={n}")).unwrap();
                assert_eq!(HandoverLimits::resolve(&mut args, None).is_ok(), n == max);
                let text =
                    format!("host_v1.Host(handover: Some(HandoverSettings({field}: Some({n}))))");
                let doc = Host::read(text.as_bytes(), Limits::default()).unwrap();
                assert_eq!(
                    HandoverLimits::resolve(&mut Assignments::default(), doc.handover.as_ref())
                        .is_ok(),
                    n == max
                );
            }
        }
    }
}
