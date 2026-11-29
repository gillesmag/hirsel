//! The pack host's join of the runtime and the loader (PACK-9).
//!
//! The runtime does not link the loader and the loader does not link the runtime. A
//! pack host links both through this crate: it makes each pool's loader with the
//! runtime's real row addresses, gives the runtime the loader's bands and lookups, and
//! reports a fault in loaded code after the pool has stopped.

use hirsel_code::Config;
use hirsel_core_ids::ContentHash;
use hirsel_core_rt::run_stop::Execution;
use hirsel_mod::Mask;

mod binding;
mod bound_worker;
pub mod packed_place;
pub use bound_worker::RunError;
mod place;
mod publication;
mod runner_call;
pub use binding::{ActivationError, BoundRow, BoundTable, RegisterRefusal};
pub use place::{DispatchError, Place, PlaceError, PlaceSlot};
pub use publication::{PublicationRefusal, invoke_publication};
mod row_address;
pub mod rows;
pub mod runtime;

#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod tests;

pub use pools::{Refused, loader_handle, start};
use pools::{loader_of, pool};
mod pools;

/// Make a pack host loader with this image's full runtime row table.
pub fn config(
    policy: u64,
    mask: Mask,
    band_bytes: usize,
    installed_bytes: u64,
    retired_bytes: u64,
) -> Config {
    pools::config(
        rows::address,
        policy,
        mask,
        band_bytes,
        installed_bytes,
        retired_bytes,
    )
}

/// Start a launcher-owned pool with authority to install admitted serving images.
pub fn start_serving(config: Config) -> Result<&'static hirsel_code::ServingInstaller, Refused> {
    let installer = Box::leak(Box::new(
        hirsel_code::ServingInstaller::new(config).map_err(Refused::Loader)?,
    ));
    pools::register(installer.loader())?;
    Ok(installer)
}

/// A fault in loaded code, as the host reports it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Report {
    pub pc: usize,
    /// The first 16 bytes of the faulting module's digest and the fault's offset in its
    /// text. `None` when the PC was in the text of an image that had already died.
    pub hit: Option<([u8; 16], u32)>,
    /// The module digest this host now refuses to load. `None` when no image owned the
    /// PC.
    pub quarantined: Option<ContentHash>,
}

impl Report {
    /// The name of the span the fault is in, read from the faulting module's bytes.
    pub fn span<'a>(&self, module: &hirsel_mod::Module<'a>) -> Option<&'a str> {
        let (_, offset) = self.hit?;
        let index = module
            .spans()
            .position(|span| span.start <= offset && offset - span.start < span.length)?;
        Some(module.name(index))
    }
}

/// The fault in loaded code that stopped `execution` with `Code`, if one did. The image
/// that faulted is quarantined. Call it after the execution's pool has stopped.
pub fn report(execution: &Execution) -> Option<Report> {
    let fault = execution.code_fault()?;
    // By the image the handler recorded: the address may be another image's by now.
    let quarantined = fault.hit.and_then(|hit| {
        let (_, band) = hirsel_rt_kernel::code::pools()
            .find(|(_, band)| (band.low..band.high).contains(&fault.pc))?;
        // SAFETY: a registered band is one of `start`'s.
        unsafe { loader_of(band) }.fault(hirsel_code::Hit {
            digest: hit.digest,
            offset: hit.offset,
        })
    });
    Some(Report {
        pc: fault.pc,
        hit: fault.hit.map(|hit| (hit.digest, hit.offset)),
        quarantined,
    })
}
