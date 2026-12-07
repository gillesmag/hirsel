//! A Unit's host files as its scheduler holds them: the socket registry at
//! the front of the files the host owner keeps for it. The host owner defines
//! each operation and binds it at link time.
use super::sockets::CrossingSockets;
use crate::{
    Context,
    funding::{Payer, charge::HandedOver},
};
use hirsel_rt_reactor::Sockets;

/// The grants a helper inherits from the Unit that spawns it.
#[derive(Clone)]
pub struct Grants(pub std::sync::Arc<dyn std::any::Any + Send + Sync>);

/// A helper has an inherited grant and acquires its own descriptor registry
/// at its first file operation. All its local tasks borrow this same slot.
/// Until then the slot holds the launch bindings, tagged in the low bit.
pub struct UnitFiles(std::cell::Cell<*const u8>);

impl UnitFiles {
    const UNOPENED: usize = 1;

    /// # Safety
    /// The helper pins `launch` until it closes its files.
    pub unsafe fn new(launch: &crate::HelperBindings) -> Self {
        let launch: *const crate::HelperBindings = launch;
        Self(std::cell::Cell::new(
            launch.cast::<u8>().map_addr(|a| a | Self::UNOPENED),
        ))
    }

    /// The bindings an unopened slot inherits its grants from.
    pub fn launch(&self) -> Option<&crate::HelperBindings> {
        let word = self.0.get();
        // SAFETY: new pins the bindings until the slot opens or closes.
        (word.addr() & Self::UNOPENED != 0).then(|| unsafe {
            &*word
                .map_addr(|a| a & !Self::UNOPENED)
                .cast::<crate::HelperBindings>()
        })
    }

    /// The opened registry, null before the first file operation.
    pub fn opened(&self) -> *mut Sockets {
        let word = self.0.get();
        if word.addr() & Self::UNOPENED != 0 {
            std::ptr::null_mut()
        } else {
            word.cast_mut().cast()
        }
    }

    /// # Safety
    /// The helper is ending and every file operation has returned.
    pub unsafe fn close(&self, context: *mut Context) {
        let files = self.opened();
        self.0.set(std::ptr::null());
        // Provider close callbacks may resolve files from the ending context.
        unsafe {
            (*context).host_files = HostFiles::Installed(files);
            if !files.is_null() {
                close(files, context);
                (*context).host_files = HostFiles::Installed(std::ptr::null_mut());
            }
        }
    }
}

#[derive(Copy, Clone)]
pub enum HostFiles {
    Installed(*mut Sockets),
    Helper(*const UnitFiles),
}

impl From<*mut Sockets> for HostFiles {
    fn from(files: *mut Sockets) -> Self {
        Self::Installed(files)
    }
}

impl HostFiles {
    /// # Safety
    /// The owning Unit pins its registry slot and serializes file operations.
    pub unsafe fn open(self) -> *mut Sockets {
        match self {
            Self::Installed(ptr) => ptr,
            Self::Helper(slot) => {
                let slot = unsafe { &*slot };
                match slot.launch() {
                    Some(launch) => {
                        let files = open(launch.grants.as_ref());
                        slot.0.set(files.cast_const().cast());
                        files
                    }
                    None => slot.opened(),
                }
            }
        }
    }

    /// # Safety
    /// The caller owns this Unit's turn and its live registry slot.
    pub unsafe fn existing(self) -> *mut Sockets {
        match self {
            Self::Installed(ptr) => ptr,
            Self::Helper(slot) => unsafe { (*slot).opened() },
        }
    }
}

unsafe extern "Rust" {
    /// # Safety
    /// `context` is the spawning Unit's live context.
    #[link_name = "hirsel_rt_unit_files_grants"]
    pub unsafe fn grants(context: *const Context) -> Option<Grants>;
    /// The files of a helper that inherits `grants`, made on its own thread.
    #[link_name = "hirsel_rt_unit_files_open"]
    safe fn open(grants: Option<&Grants>) -> *mut Sockets;
    /// The charges `payer` still holds through these files (CONC-15).
    /// # Safety
    /// The Unit owns the grants and the live payer.
    #[link_name = "hirsel_rt_unit_files_hand_over"]
    pub unsafe fn hand_over(files: &UnitFiles, payer: Payer) -> HandedOver;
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
