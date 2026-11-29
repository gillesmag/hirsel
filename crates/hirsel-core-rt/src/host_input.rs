//! Outside inputs consumed at their semantic position in the running domain.
mod secret_import;
pub(crate) use secret_import::{ImportMark, SecretImport};
mod udp;
pub(crate) use udp::UdpHandles;
mod deadline;
pub(crate) use deadline::{DeadlineSite, Due, retire_deadline};
mod provider;
pub(crate) use provider::ProviderPort;
mod unit;
pub(crate) use unit::{UnitArrival, pump_unit, unit_pending};
mod refunds;
#[cfg(feature = "record")]
pub(crate) use refunds::{receive_credit, replaying_refund_owner};
mod schedule;
#[cfg(feature = "record")]
pub(crate) use schedule::WakePhase;
mod receive_deadline;
pub(crate) use receive_deadline::ReceiveDeadline;
mod readiness;
pub(crate) use readiness::PostedReadiness;
