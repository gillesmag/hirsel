use crate::provider::Provider;

/// Host metadata. Its index + 1 is the numeric provider handle. Source code
/// cannot construct or inspect this metadata; copying a handle copies designation.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Grant {
    pub kind: u8,
    pub provider: *const Provider,
    pub handle: u64,
    pub terminal: bool,
}
impl Grant {
    /// Whether this grant is of `kind`.
    pub fn is(&self, kind: hirsel_core_ids::launch::GrantKind) -> bool {
        self.kind == kind as u8
    }
}
#[repr(C)]
pub struct Requirement {
    pub kind: u8,
    pub index: usize,
}
impl Requirement {
    pub fn called_places(&self) -> bool {
        self.is(hirsel_core_ids::launch::GrantKind::Places)
            && self.index as u64 & hirsel_core_ids::launch::CALLED_PLACES != 0
    }

    pub fn manager_places(&self) -> bool {
        self.is(hirsel_core_ids::launch::GrantKind::Places) && !self.called_places()
    }

    pub fn ordinal(&self) -> usize {
        if self.called_places() {
            self.index & !(hirsel_core_ids::launch::CALLED_PLACES as usize)
        } else {
            self.index
        }
    }

    /// The kind this requirement names, or `None` for a byte no kind holds.
    pub fn grant(&self) -> Option<hirsel_core_ids::launch::GrantKind> {
        hirsel_core_ids::launch::GrantKind::from_tag(self.kind)
    }

    /// Whether this requirement names `kind`.
    pub fn is(&self, kind: hirsel_core_ids::launch::GrantKind) -> bool {
        self.kind == kind as u8
    }
}

/// The run's capability table, read through its C symbols.
pub mod capability {
    use crate::provider::Provider;

    unsafe extern "C" {
        /// The provider of the capability `handle` designates in the run.
        /// # Safety
        /// `context` is a run's live context and `handle` one of its capabilities.
        pub fn hirsel_core_capability_provider(
            context: *const crate::Context,
            handle: u64,
        ) -> *const Provider;
        /// The provider-local designation of the capability `handle`.
        /// # Safety
        /// As `hirsel_core_capability_provider`.
        pub fn hirsel_core_capability_handle(context: *const crate::Context, handle: u64) -> u64;
    }
}
