//! Loaded code as the runtime sees it (PACK-9).
//!
//! The runtime does not link the loader. A pack host registers each pool's bands and
//! its loader's lookups here. The fault handler, the profile sampler and the handle
//! rows ask this module which pool and which image own an address.

#[path = "held.rs"]
pub(crate) mod held;
#[path = "code_ops.rs"]
mod ops;
pub(crate) use ops::promote_worker_borrows;
pub use ops::{
    hirsel_core_code_activate, hirsel_core_code_bind, hirsel_core_code_dispatch_begin,
    hirsel_core_code_dispatch_end, hirsel_core_code_drop, hirsel_core_code_identity,
    hirsel_core_code_load, hirsel_core_code_revision, hirsel_core_code_share,
    hirsel_core_code_slot_drop, hirsel_core_code_slot_new, worker_park,
};
