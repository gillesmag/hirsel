//! FFI-10 and FFI-11: a contained module is admitted by its pin and its shape
//! before anything is compiled or linked.
use crate::code_admission::AdmissionError;
use crate::code_store::ObjectKind;
use hirsel_code_admission_host::contained::{admit_checked, precompile, supported_target};
use hirsel_core_ids::{ContentHash, Sha256Digest};
use hirsel_core_ir::address::{contained_address, foreign_address};
use hirsel_core_ir::release_recipe::{ForeignFunction, ForeignLeaf};
use hirsel_core_layout::Target;
use hirsel_core_resolve::{ForeignArchiveCapture, ForeignModuleCapture};
use std::io::{Read, Seek, SeekFrom};

mod bindings;

/// FFI-16: a contained function is addressed by its module's pin, a linked one
/// by its archive-set digest.
pub(crate) fn addresses<'a>(
    leaf: &'a ForeignLeaf,
    capture: &ForeignModuleCapture,
) -> impl Fn(&ForeignFunction) -> ContentHash + 'a {
    let code = capture.wasm().map(|module| module.pin).ok_or_else(|| {
        let mut rows = Vec::new();
        leaf.encode_archive_set(&mut rows);
        ObjectKind::ForeignArchive.hash(&rows)
    });
    let imports = leaf.imports().cloned().unwrap_or_default();
    move |function| match code {
        Ok(pin) => contained_address(function, &leaf.symbols, pin.0, &imports),
        Err(archives) => foreign_address(function, &leaf.symbols, archives),
    }
}

/// An interface that a contained module names (FFI-14 Grants).
pub(crate) fn names(product: &crate::CheckProduct, interface: &str) -> bool {
    let mut headers = product.foreign_headers.iter();
    headers.any(|(f, (i, _))| i.to_string() == interface && product.is_contained(f))
}

/// A build's link inputs: its runtime, link recipe and part cache.
pub(crate) type Link<'a> = (
    &'a std::path::Path,
    ContentHash,
    &'a crate::tool_inputs::LinkRecipe,
    &'a PartCache,
);

/// FFI-15 Caching: the build user's own part cache, and the compiler and
/// toolchain image identities (`k` and `i`) its keys hold.
pub(crate) struct PartCache {
    pub(crate) store: crate::store::Store,
    pub(crate) image: [ContentHash; 2],
}

impl PartCache {
    pub(crate) fn new(options: &crate::NativeOptions, image: ContentHash) -> std::io::Result<Self> {
        let store = crate::store::Store::cas(&options.cas)?;
        Ok(Self {
            store,
            image: [options.compiler.0, image],
        })
    }

    fn key(&self, pin: Sha256Digest, target: Target) -> ContentHash {
        let [compiler, image] = &self.image;
        let parts = [
            &pin.0[..],
            target.triple().as_bytes(),
            &compiler.0,
            &image.0,
        ];
        ContentHash::of_parts("hirsel.contained-object.v1", parts)
    }
}

/// Admit a reached contained module (FFI-11) in its sealed copy, then
/// precompile those sealed bytes, which are all the compiler is given, for
/// `target` (FFI-15). The artifact is the image's one copy of its code.
pub(crate) fn compile_module(
    leaf: &ForeignLeaf,
    row: &ForeignArchiveCapture,
    target: &str,
    cache: Option<&PartCache>,
) -> Result<Vec<u8>, AdmissionError> {
    let bytes = sealed_bytes(row)?;
    compile_bytes(leaf, row.pin, &row.path, &bytes, target, cache)
}

/// Check a test's captured module before the runner looks for a stored pass.
pub fn validate_module(
    leaf: &ForeignLeaf,
    module: &ForeignArchiveCapture,
    target: &str,
) -> Result<(), AdmissionError> {
    let bytes = sealed_bytes(module)?;
    admit_checked(leaf, module.pin.0, &module.path, &bytes)?;
    supported_target(target)?;
    Ok(())
}

/// Admit and precompile a contained module's bytes, as a recipe's admission
/// loads them from the code store, for `target`. `path` names the module
/// in refusals. The module is admitted on every build; only its artifact
/// comes from `cache` when given (FFI-15 Caching).
pub(crate) fn compile_bytes(
    leaf: &ForeignLeaf,
    pin: Sha256Digest,
    path: &str,
    bytes: &[u8],
    target: &str,
    cache: Option<&PartCache>,
) -> Result<Vec<u8>, AdmissionError> {
    let checked = admit_checked(leaf, pin.0, path, bytes)?;
    let target = supported_target(target)?;
    let key = cache.map(|cache| (cache, cache.key(pin, target)));
    if let Some((cache, key)) = key
        && let Some(artifact) = cache.store.get(key)?
    {
        return Ok(artifact);
    }
    let artifact = precompile(target, &checked)?;
    if let Some((cache, key)) = key {
        cache.store.put_keyed(key, &artifact)?;
    }
    Ok(artifact)
}

fn sealed_bytes(row: &ForeignArchiveCapture) -> Result<Vec<u8>, AdmissionError> {
    let mut sealed = crate::foreign_archive::seal(&row.bytes).map_err(|_| {
        AdmissionError::Refused("FFI-11: this host cannot seal staged modules".into())
    })?;
    let file = sealed.file_mut();
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::with_capacity(row.bytes.len());
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(feature = "native-test-fixtures")]
pub fn compile_fixture(
    leaf: &ForeignLeaf,
    row: &ForeignArchiveCapture,
    target: &str,
) -> Result<Vec<u8>, AdmissionError> {
    compile_module(leaf, row, target, None)
}
