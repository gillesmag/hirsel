use hirsel_code::{Code, Loader, Signature};
use hirsel_compiler::{PublishRequest, Service};
use hirsel_core_ids::ContentHash;

#[derive(Debug)]
pub enum PublicationRefusal<E> {
    Unauthorized,
    Store(E),
    Compiler(hirsel_compiler::Refusal),
    Loader(hirsel_code::Refusal),
}

/// Invoke an owner-authorized Publish export through the locally configured Compiler.
/// The resolution callback acquires the whole requested closure under the live hold.
/// Each invocation resolves the hold anew, including when the image is already loaded.
pub fn invoke_publication<F: Signature, T, E>(
    compiler: &Service,
    loader: &Loader,
    request: &PublishRequest,
    authorized: impl FnOnce(&PublishRequest) -> bool,
    resolve: impl FnOnce(ContentHash) -> Result<Vec<u8>, E>,
    call: impl FnOnce(&Code<F>) -> T,
) -> Result<T, PublicationRefusal<E>> {
    if !authorized(request) {
        return Err(PublicationRefusal::Unauthorized);
    }
    let bundle = resolve(request.recipe).map_err(PublicationRefusal::Store)?;
    let module = compiler
        .compile_publication(request, &bundle)
        .map_err(PublicationRefusal::Compiler)?;
    loader.admit(module.key, module.digest);
    let code = loader
        .load(&module.bytes, &request.address, true)
        .map_err(PublicationRefusal::Loader)?;
    Ok(call(&code))
}
