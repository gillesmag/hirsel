//! Outside inputs consumed at their semantic position in the running domain.
mod udp;
pub(crate) use udp::UdpHandles;
mod unit;
pub(crate) use unit::{UnitArrival, pump_unit, unit_pending};
mod schedule;
#[cfg(feature = "record")]
pub(crate) use schedule::WakePhase;
mod receive_deadline;
pub(crate) use receive_deadline::ReceiveDeadline;
mod dispatch;
mod poll;
pub(in crate::tasks) use poll::wait_alone;
mod root;
pub(crate) use root::enter_root;
mod send;
pub(crate) use send::{ConnectionSend, SendAdmission, withdraw_send};
