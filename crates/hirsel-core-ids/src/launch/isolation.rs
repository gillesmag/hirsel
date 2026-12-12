//! Grant isolation, projected from core/core/launch_grant.hirsel.
use super::GrantKind;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IsolationRule {
    PositiveCores,
    Network,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Isolation {
    Shareable,
    ProcessOnly(GrantKind),
    Conditional(IsolationRule),
}

impl GrantKind {
    pub const fn isolation(self) -> Isolation {
        use {GrantKind::*, Isolation::*, IsolationRule::*};
        let kind = self;
        include!(concat!(env!("OUT_DIR"), "/isolation.rs"))
    }

    /// Entry requirements are independent of delivery. Only a bound Cores
    /// value can supply a positive count.
    pub const fn process_parameter(self, dedicated: u32) -> bool {
        self.requires_process(dedicated, false, 0, false)
    }

    pub fn process_socket(self, rule: &str) -> bool {
        self.requires_process(
            0,
            rule.starts_with("Udp") || rule.starts_with("Unix"),
            0,
            false,
        )
    }

    pub const fn process_network(self, busy_poll_us: u32, hw_timestamps: bool) -> bool {
        self.requires_process(0, false, busy_poll_us, hw_timestamps)
    }

    const fn requires_process(
        self,
        dedicated: u32,
        udp_or_unix: bool,
        busy_poll_us: u32,
        hw_timestamps: bool,
    ) -> bool {
        use {Isolation::*, IsolationRule::*};
        let policy = self.isolation();
        include!(concat!(env!("OUT_DIR"), "/requires_process.rs"))
    }
}
