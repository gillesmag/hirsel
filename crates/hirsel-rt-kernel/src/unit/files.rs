//! A Unit's host files as its scheduler holds them: the socket registry at
//! the front of the files the host owner keeps for it. The host owner defines
//! each operation and binds it at link time.
use super::sockets::CrossingSockets;
use crate::{
    Context,
    funding::{Payer, charge::HandedOver},
};
use hirsel_core_net::Sockets;

/// The grants a helper inherits from the Unit that spawns it.
pub struct Grants(pub Box<dyn std::any::Any + Send>);

unsafe extern "Rust" {
    /// # Safety
    /// `context` is the spawning Unit's live context.
    #[link_name = "hirsel_rt_unit_files_grants"]
    pub unsafe fn grants(context: *const Context) -> Grants;
    /// The files of a helper that inherits `grants`, made on its own thread.
    #[link_name = "hirsel_rt_unit_files_open"]
    pub safe fn open(grants: Grants) -> *mut Sockets;
    /// The charges `payer` still holds through these files (CONC-15).
    /// # Safety
    /// `files` came from `open` and is not closed.
    #[link_name = "hirsel_rt_unit_files_hand_over"]
    pub unsafe fn hand_over(files: *mut Sockets, payer: Payer) -> HandedOver;
    /// Close every resource the files hold and free them.
    /// # Safety
    /// `files` came from `open`; `context` is its Unit's, and neither is used again.
    #[link_name = "hirsel_rt_unit_files_close"]
    pub unsafe fn close(files: *mut Sockets, context: *mut Context);
    /// Detach the sockets `keys` name so they can cross in a value. Stops the
    /// run when a key names a socket that cannot leave its Unit.
    /// # Safety
    /// `files` is the running Unit's, which exclusively owns each socket.
    #[link_name = "hirsel_rt_unit_files_detach"]
    pub unsafe fn detach(files: *mut Sockets, keys: &[u64]) -> Option<CrossingSockets>;
}
