//! `hirsel dev` driven by `hirsel_core_driver::app::CheckedPlan` (APP-4, APP-6).
//!
//! [`start`] revalidates the reviewed inputs before any effect, derives the session from the
//! plan alone, keys every local member by its exact `CheckedPlan::local_group` member key
//! in the package dev Catalog, passes typed endpoint service arguments in declaration
//! order, and starts declared development tools behind the [`ready`] channel.
pub mod attach;
mod places;
mod plan;
pub mod proxy;
pub mod ready;
mod session;
mod supervise;
mod wire;

pub use places::{PlaceCatalog, Places};
pub use plan::{EnvValue, Export, Member, Predicate, Runtime, SessionPlan, Tool};
pub use proxy::Front;
pub use session::{DevSession, Error, Local, Options, ProgramLaunch, Reload, Review, resolve};
pub use supervise::{
    Build, Built, Event, Processes, ReadyChannel, Reservations, Restarts, Shared, TOOL_STARTS,
    command, turn,
};
pub use wire::{Catalog, DevReply, EndpointArg, ServiceArg};

use hirsel_core_driver::app::{CheckedPlan, Protocol};

/// `CheckedPlan` to a live dev session. See [`DevSession::start`].
pub fn start<C: Catalog, R: Review>(
    review: &R,
    checked: &CheckedPlan,
    assemble: &mut impl FnMut(&R::Capture, &str) -> std::io::Result<[u8; 32]>,
    local: &mut impl Local,
    catalog: C,
    options: Options<C::Mode>,
    channel: std::net::SocketAddr,
) -> Result<(DevSession<C>, Option<ProgramLaunch>), Error> {
    let mut id = [0u8; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut id)
        .map_err(|_| std::io::Error::other("no session randomness"))?;
    let session = id.iter().map(|b| format!("{b:02x}")).collect();
    let gate = ready::ReadyGate::new(session, channel.to_string());
    DevSession::start(review, checked, assemble, local, catalog, gate, options)
}

/// Reserve a loopback address for an export: the author's fixed address when one is set,
/// otherwise a port the OS assigns now, so peers learn it before anything starts.
pub fn reserve_loopback(protocol: Protocol, fixed: &str) -> std::io::Result<String> {
    let at = if fixed.is_empty() {
        "127.0.0.1:0"
    } else {
        fixed
    };
    let address = if protocol == Protocol::Datagram {
        std::net::UdpSocket::bind(at)?.local_addr()?
    } else {
        std::net::TcpListener::bind(at)?.local_addr()?
    };
    Ok(address.to_string())
}

#[cfg(test)]
mod tests;
