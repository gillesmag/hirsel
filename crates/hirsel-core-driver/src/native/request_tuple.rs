use super::*;
use crate::native_debug::detached::NativeImage;
use crate::remote::{Remote, verdict::Tier};
use crate::remote_access::{Basis, RecordRemote, RecordedImage};
use crate::request_record::{LoadExecutable, Request};

impl Request {
    /// `command` with its check variant; `native`, the options of a build,
    /// whose toolchain this observes once for the whole request (the build
    /// links with what the key names).
    pub fn new(
        command: &str,
        variant: (bool, bool, bool),
        native: Option<&mut NativeOptions>,
    ) -> io::Result<Self> {
        let workers = native.as_ref().and_then(|options| options.workers);
        let native = match native {
            Some(options) => {
                let no_link = matches!(&options.link, Link::Driver(cc) if cc.as_os_str().is_empty())
                    && options.runtime.as_os_str().is_empty();
                let observed = if options.output_kind == OutputKind::Module || no_link {
                    crate::tool_inputs::module_toolchain(&options.target)
                } else {
                    crate::tool_inputs::native_toolchain(options)?
                };
                options.observed = Some(Arc::new(observed));
                Some((
                    options.cas.clone(),
                    native_tuple(options)?,
                    (options.remote.clone()).map(|remote| remote as Arc<dyn RecordRemote>),
                ))
            }
            None => None,
        };
        let (cas, tuple, remote) = match native {
            Some((cas, tuple, remote)) => (Some(cas), Some(tuple), remote),
            None => (None, None, None),
        };
        Ok(Self {
            tuple: encode(&(command, variant, tuple.as_ref()))?,
            native: cas.is_some().then_some(load_executable as LoadExecutable),
            workers,
            cas: cas.map_or_else(crate::store::collect::user, Ok)?,
            remote,
        })
    }
}

/// Every native option, by name: those that change the executable enter the
/// key, and those that do not say why.
pub(crate) fn native_tuple(options: &NativeOptions) -> io::Result<Vec<u8>> {
    let NativeOptions {
        compiler,
        recording,
        store_teardown,
        capture,
        law_timing,
        manifest_test_grants: _,
        // Whether the image is kept in a link slot does not change it.
        keep_image: _,
        coverage,
        replay,
        backend,
        codegen,
        debug_lines,
        target,
        // The runtime archive and the link enter by the toolchain's
        // identities, which name their bytes.
        runtime: _,
        registered_runtime_digest: _,
        link: _,
        // The output is rendered per request.
        output: _,
        output_kind,
        require_entry_grants,
        standalone,
        module_exports,
        // An object is a function of its key alone, so where the content
        // store is does not change the executable; the store holds the record.
        cas: _,
        root_limit,
        sizing,
        default_place_root,
        stack_reserve,
        workers,
        place_allowance,
        // The reached closure decides it, and the key covers the closure.
        accepts_place_links: _,
        instance_limit,
        directories,
        grant_mask,
        cores,
        net_rules,
        unix_roots,
        delegated_places,
        hub_entries,
        child_calls,
        secret_grants,
        cred_grants,
        foreign_grants,
        exec_grants,
        loader_pools,
        env_patterns,
        sim_providers,
        // An observation build writes a report besides its answer; it is
        // never recorded (`Request` is not made for one).
        logical_charge_report: _,
        // Test requests never enter the request record.
        test_sweep: _,
        sim_config: _,
        entry_providers: _,
        observed,
        // The link key incorporates any remote builders whose objects it
        // used, and the value records them: `lookup` serves it only while the
        // request's session still trusts each one.
        platform,
        remote: _,
        verdict_epochs: _,
    } = options;
    // The toolchain image holds the link recipe's identity and the runtime
    // archive's bytes, so it alone names what the link reads.
    let (toolchain, _) = observed.as_deref().expect("observed above");
    let mut tuple = encode(&(
        backend,
        codegen,
        debug_lines,
        (compiler.0, target, output_kind, module_exports),
        (root_limit, default_place_root),
        instance_limit,
        directories,
        grant_mask,
        (net_rules, unix_roots),
        (secret_grants, cred_grants),
        (foreign_grants, exec_grants, loader_pools),
        env_patterns,
        recording,
        replay,
        toolchain.image,
        toolchain.environment,
    ))?;
    if !child_calls.is_empty() {
        tuple.extend(encode(&("hirsel.child-calls.v1", child_calls))?);
    }
    if !hub_entries.is_empty() {
        tuple.extend(encode(&("hirsel.hub-entries.v1", hub_entries))?);
    }
    if !delegated_places.is_empty() {
        tuple.extend(encode(&("hirsel.delegated-places.v1", delegated_places))?);
    }
    if let Some(entry) = sizing {
        tuple.extend(encode(&("hirsel.sizing-entry.v1", entry))?);
    }
    // Appended only when on, so a plain request's key is the key it had.
    if let Some(bytes) = place_allowance {
        tuple.extend(encode(&("hirsel.place-allowance.v1", bytes))?);
    }
    if let Some(cores) = cores {
        tuple.extend(encode(&("hirsel.cores.v1", cores))?);
    }
    if *stack_reserve != hirsel_core_layout::stack::RESERVATION {
        tuple.extend(encode(&("hirsel.stack-reserve.v1", stack_reserve))?);
    }
    if let Some(workers) = workers {
        tuple.extend(encode(&("hirsel.build-workers.v1", workers))?);
    }
    if let Some(scope) = coverage {
        tuple.extend(encode(&(hirsel_core_ir::coverage::KEY_TAG, scope))?);
    }
    if *store_teardown {
        tuple.extend(encode(&"hirsel.store-teardown.v1")?);
    }
    if *capture {
        tuple.extend(encode(&hirsel_core_ir::capture::KEY_TAG)?);
    }
    if let Some(pack) = platform {
        tuple.extend(encode(&("hirsel.fixed-library.v1", pack.root))?);
    }
    if *law_timing {
        tuple.extend(encode(&"hirsel.law-timing.v1")?);
    }
    if *require_entry_grants {
        tuple.extend(encode(&"hirsel.require-entry-grants.v1")?);
    }
    if *standalone {
        tuple.extend(encode(&"hirsel.standalone.v1")?);
    }
    if !sim_providers.is_empty() {
        tuple.extend(encode(&("hirsel.sim-providers.v1", sim_providers))?);
    }
    Ok(tuple)
}

fn load_executable(
    cas: &Path,
    identity: ContentHash,
    workers: Option<u32>,
) -> io::Result<Option<Box<dyn RecordedImage>>> {
    let slot_key = image_slot_key(identity, workers)?;
    Ok(crate::native_debug::detached::slots::load(cas, slot_key)?
        .map(|image| Box::new(image) as Box<dyn RecordedImage>))
}

impl RecordedImage for NativeImage {
    fn deliver(&self, output: &Path) -> io::Result<Option<PathBuf>> {
        self.deliver(output)
    }
}

impl RecordRemote for Remote {
    fn basis(&self) -> Basis {
        self.basis()
    }
    fn trusts_local(&self, basis: &Basis) -> bool {
        crate::remote::trusts(Some(self), basis, Tier::Local)
    }
}
