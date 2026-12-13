"""Wasmtime 48.0.10, Apache-2.0 WITH LLVM-exception. Patch a private build copy."""

from hashlib import sha256
from pathlib import Path
import sys


def edit(name, digest, replacements):
    path = Path(sys.argv[1]) / 'src/runtime' / name
    data = path.read_bytes()
    if sha256(data).hexdigest() != digest:
        raise SystemExit(f'Review the new Wasmtime checkpoint implementation in {name}')
    text = data.decode()
    for before, after in replacements:
        if text.count(before) != 1:
            raise SystemExit(f'Ambiguous checkpoint patch in {name}')
        text = text.replace(before, after)
    path.unlink()
    path.write_text(text)


field = '    pub(crate) fuel_yield_interval: Option<NonZeroU64>,'
init = '            fuel_yield_interval: None,'
method = '        self.inner.fuel_async_yield_interval(interval)\n    }'
edit('store.rs', '678c0cface82efbecfdc269a48c0f5d7a79860896426a756702f0f293a72e56f', [
    (field, field + """
    #[cfg(feature = "async")]
    pub(crate) fuel_checkpoint: Option<Box<dyn Fn(u64) -> Poll<Result<u64>> + Send + Sync>>,"""),
    (init, init + """
            #[cfg(feature = "async")]
            fuel_checkpoint: None,"""),
    (method, method + """
    /// Poll after a successful refill, before returning to guest code.
    /// The hook sees the post-debit balance and returns the next grant.
    #[cfg(feature = "async")]
    pub fn fuel_checkpoint(
        &mut self,
        hook: impl Fn(u64) -> Poll<Result<u64>> + Send + Sync + 'static,
    ) {
        self.inner.fuel_checkpoint = Some(Box::new(hook));
    }"""),
])
edit('vm/libcalls.rs', 'c9bf1bc200ff9a468cb49127a2e325044df597c3fc1e87abff808bca3a7f5752', [
    ("""        if store.fuel_yield_interval.is_some() {
            store.yield_now().await;
        }""", """        if store.fuel_yield_interval.is_some() {
            if let Some(hook) = &store.fuel_checkpoint {
                let left = store.get_fuel()?;
                let grant = core::future::poll_fn(|_| hook(left)).await?;
                if grant == 0 {
                    return Err(Trap::OutOfFuel.into());
                }
                store.set_fuel(grant)?;
            } else {
                store.yield_now().await;
            }
        }"""),
])
caller = "impl<T> Caller<'_, T> {"
edit('func.rs', '3304f62918f051cbe16f0d85ee8cd518df6ddb9fa745c386ba5d0847b91836af', [
    (caller, caller + """
    /// Park an inline typed import while retaining the exclusive memory borrow.
    ///
    /// # Safety
    /// Call only from an async Wasm entry. All live host frames on this
    /// fiber must be safe to migrate. Propagate cancellation immediately.
    #[cfg(feature = "async")]
    pub unsafe fn poll_memory<R>(
        &mut self,
        memory: crate::Memory,
        mut poll: impl FnMut(&mut [u8]) -> core::task::Poll<R> + Send,
    ) -> Result<R> where T: Send + 'static {
        self.store.as_context_mut().with_blocking(|mut store, cx| {
            let bytes = memory.data_mut(&mut store);
            cx.block_on(core::future::poll_fn(|_| poll(bytes)))
        })
    }
"""),
])
