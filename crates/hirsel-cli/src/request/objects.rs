//! A development object build walks its reach with the native inputs the build then reads.
use hirsel_core_driver::native::{NativeInputs, ReachedObjects};
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{
    BuildProduct, CheckProduct, NativeStop, Reachable, native::NativeOptions,
};
use hirsel_core_ids::DefPath;

pub(super) fn reach<'p>(
    product: &'p CheckProduct,
    entry: &DefPath,
    options: &NativeOptions,
    native: &mut Option<NativeInputs>,
) -> std::io::Result<Reachable<'p>> {
    let objects = product.reachable_objects(entry, options)?;
    *native = Some(objects.native);
    Ok(objects.reached)
}

pub(super) fn build<'p>(
    product: &'p CheckProduct,
    entry: &DefPath,
    reach: &mut Option<Reachable<'p>>,
    native: Option<NativeInputs>,
    options: &NativeOptions,
) -> Result<BuildProduct, NativeStop> {
    let mut objects = ReachedObjects {
        reached: reach.take().expect("an object build holds its reach"),
        native: native.expect("an object build reads its native inputs"),
    };
    let built = product.build_objects(entry, &mut objects, options);
    *reach = Some(objects.reached);
    built
}
