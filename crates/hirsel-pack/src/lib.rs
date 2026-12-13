use hirsel_code::Config;
use hirsel_core_ids::ContentHash;
use hirsel_mod::Mask;
use hirsel_rt_kernel::run_stop::Execution;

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
pub mod rows;
pub mod runtime;

#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod tests;

pub use pools::{Refused, loader_handle, start};
use pools::{loader_of, pool};
mod pools;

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

pub fn start_serving(config: Config) -> Result<&'static hirsel_code::ServingInstaller, Refused> {
    let installer = Box::leak(Box::new(
        hirsel_code::ServingInstaller::new(config).map_err(Refused::Loader)?,
    ));
    pools::register(installer.loader(), true)?;
    Ok(installer)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Report {
    pub pc: usize,
    pub hit: Option<([u8; 16], u32)>,
    pub quarantined: Option<ContentHash>,
}

impl Report {
    pub fn span<'a>(&self, module: &hirsel_mod::Module<'a>) -> Option<&'a str> {
        let (_, offset) = self.hit?;
        module
            .spans()
            .find(|(span, _)| span.start <= offset && offset - span.start < span.length)
            .map(|(_, name)| name)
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
