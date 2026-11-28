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
mod quiescence;
pub(crate) use quiescence::{Decision, Member, Quiet, RunView, run_tag};
mod timers;
#[cfg(test)]
pub(crate) use timers::with_sample;
pub(crate) use timers::{HostDeadline, TimerSample};
mod dispatch;
pub(in crate::tasks) use dispatch::TestChooser;
mod poll;
pub(in crate::tasks) use poll::wait_alone;
mod secret_sink;
#[cfg(feature = "record")]
pub(crate) use secret_sink::MacTape;
pub(crate) use secret_sink::{drive_key, drive_secret_sink};
#[cfg(feature = "record")]
pub(crate) mod capture;
mod root;
pub(crate) use root::enter_root;
mod send;
pub(crate) use send::{ConnectionSend, SendAdmission, withdraw_send};
