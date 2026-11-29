//! Registration shared by the pack host and native workshop entries.
use crate::runtime;
use hirsel_code::{CauseDataHandle, CauseDataOps, Config, Loader, Refusal};
use hirsel_mod::Mask;
use hirsel_rt_kernel::cause_data::{CauseData, CauseDataRef};
use hirsel_rt_kernel::fiber::ArmError;

fn create_cause_data(literals: &[u8], sites: &[u8]) -> Option<CauseDataHandle> {
    let data = CauseData::new(literals, sites)?;
    let slot_addr = data.slot_addr();
    let (ro_ptr, ro_len) = data.literals();
    let owner = CauseDataRef::into_raw(data).addr();
    Some(CauseDataHandle {
        owner,
        slot_addr,
        ro_literals_base: ro_ptr.addr(),
        ro_literals_len: ro_len,
    })
}

unsafe fn retain_cause_data(owner: usize) {
    // SAFETY: `hirsel-code` calls this under hazard protection while the owner is live.
    unsafe { CauseData::retain(std::ptr::with_exposed_provenance(owner)) };
}

unsafe fn release_cause_data(owner: usize) {
    // SAFETY: `hirsel-code` transfers the image's owned count after hazard drain.
    unsafe { CauseData::release(std::ptr::with_exposed_provenance(owner)) };
}

/// A loader configuration for this host image: this build's runtime ABI, its row
/// addresses, no prelinked images, independent R/NX cause data owners (PACK-9.7),
/// and the default batch interval. `policy` is the pool's policy bits
/// (PACK-2): a module loads only when its own are equal.
pub(crate) fn config(
    row: fn(u32) -> Option<usize>,
    policy: u64,
    mask: Mask,
    band_bytes: usize,
    installed_bytes: u64,
    retired_bytes: u64,
) -> Config {
    Config {
        abi: hirsel_mod::abi(),
        policy,
        mask,
        band_bytes,
        installed_bytes,
        retired_bytes,
        batch: Config::BATCH,
        row: Box::new(row),
        instance: Box::new(|_| None),
        prelinked: &[],
        cause_data: Some(CauseDataOps {
            create: create_cause_data,
            retain: retain_cause_data,
            release: release_cause_data,
        }),
    }
}

/// Why [`start`] gave no loader.
#[derive(Debug)]
pub enum Refused {
    Loader(Refusal),
    /// The fault handler could not be installed for the signals a trap in loaded code
    /// raises.
    Signals(ArmError),
}

/// The loader a band was registered with.
///
/// # Safety
/// `band` is one [`start`] registered. The runtime has no others: this crate is the
/// join, and a host that links it registers bands through `start` alone.
pub(crate) unsafe fn loader_of(band: &hirsel_rt_kernel::code::Band) -> &'static Loader {
    // SAFETY: `start` leaked the loader it registered.
    unsafe { &*band.loader.cast::<Loader>() }
}

/// The pool a `Loader` capability handle names.
pub(crate) fn pool(handle: u64) -> Option<&'static Loader> {
    hirsel_rt_kernel::code::pools()
        .find(|(issued, _)| *issued == handle)
        // SAFETY: a registered band is one of `start`'s.
        .map(|(_, band)| unsafe { loader_of(band) })
}

/// The host-issued `Loader` capability handle of `loader`'s pool for Hirsel code: the
/// same handle however often it is asked, and `None` for a loader [`start`] did not
/// make.
pub fn loader_handle(loader: &Loader) -> Option<u64> {
    hirsel_rt_kernel::code::pools()
        // SAFETY: a registered band is one of `start`'s.
        .find(|(_, band)| unsafe { loader_of(band) }.same_pool(loader))
        .map(|(handle, _)| handle)
}

/// Make a pool's loader and register its text and data bands with the runtime, so that
/// the fault handler, profile sampler, cause recorder and handle rows resolve
/// addresses through it. The loader lives as long as the process.
pub fn start(config: Config) -> Result<&'static Loader, Refused> {
    let loader: &'static Loader =
        Box::leak(Box::new(Loader::new(config).map_err(Refused::Loader)?));
    register(loader)?;
    Ok(loader)
}

pub(super) fn register(loader: &'static Loader) -> Result<(), Refused> {
    let (low, high) = loader.text_band();
    let (data_low, data_high) = loader.data_band();
    runtime::install_ops();
    hirsel_rt_kernel::code::register(
        Box::leak(Box::new(hirsel_rt_kernel::code::Band {
            low,
            high,
            data_low,
            data_high,
            loader: std::ptr::from_ref(loader).cast(),
            resolve,
            resolve_literal,
            pin: runtime::pin,
            bind: runtime::bind,
            prelinked_bind: runtime::prelinked_bind,
        })),
        hirsel_rt_kernel::fiber::arm_code,
    )
    .map_err(Refused::Signals)?;
    Ok(())
}

/// The loader's PC lookup in the shape the runtime calls.
///
/// # Safety
/// `loader` is the loader of the band this was registered with.
unsafe fn resolve(loader: *const (), pc: usize) -> Option<hirsel_rt_kernel::code::Hit> {
    // SAFETY: the caller passes the loader `start` registered, which is never dropped.
    let hit = unsafe { &*loader.cast::<Loader>() }.resolve(pc)?;
    Some(hirsel_rt_kernel::code::Hit {
        digest: hit.digest,
        offset: hit.offset,
    })
}

/// The loader's lock-free data-band literal lookup in the shape the runtime calls.
///
/// # Safety
/// `loader` is the loader of the band this was registered with.
unsafe fn resolve_literal(
    loader: *const (),
    ptr: usize,
    len: usize,
) -> Option<hirsel_rt_kernel::code::LiteralOwner> {
    // SAFETY: the caller passes the loader `start` registered, which is never dropped.
    let (owner, relocated) = unsafe { &*loader.cast::<Loader>() }.resolve_literal(ptr, len)?;
    Some(hirsel_rt_kernel::code::LiteralOwner {
        owner: std::ptr::with_exposed_provenance(owner),
        relocated: std::ptr::with_exposed_provenance(relocated),
    })
}
