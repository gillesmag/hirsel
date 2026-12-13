use super::*;
use crate::code_admission::admit_bundle;
use hirsel_compiler::{PUBLICATION_UNSUPPORTED_EXIT, PublishRequest};
use hirsel_native_link::module_link as link;
use std::io::{BufRead, Read, Write};

fn prepare_publication_call(
    compiler: hirsel_core_ids::CompilerIdentity,
    bundle: &[u8],
    request: &PublishRequest,
    limits: &AdmissionLimits,
) -> Result<Vec<u8>, NativeStop> {
    let release = admit_bundle(compiler, bundle, request.recipe, limits, &NativeSemantics)
        .map_err(|error| NativeStop::Entry(error.to_string()))?;
    let rows = &release.recipe().exports;
    let index = rows
        .binary_search_by(|export| export.name.cmp(&request.name))
        .ok()
        .filter(|&index| {
            let row = &rows[index];
            row.role == Role::Publish
                && row.address == request.address
                && row.signature == request.signature
        })
        .ok_or_else(|| NativeStop::Entry("requested hash is not a Publish export".into()))?;
    let triple = &release.recipe().launch.target;
    let target = hirsel_core_layout::Target::from_triple(triple)
        .ok_or_else(|| NativeStop::Module(format!("unsupported target {triple}")))?;
    target
        .admits(OutputKind::Module)
        .map_err(|reason| NativeStop::Module(reason.into()))?;
    let export = &rows[index];
    let identity = export.identity.clone();
    let adapter = crate::program_exports::adapter_identity(&identity);
    let mut publication = Publication::from_verified_export(release, index);
    let signature = publication.units[&identity]
        .annex
        .3
        .as_ref()
        .expect("checked export declaration")
        .adapter;
    let backend = match publication.recipe.launch.backend {
        wire::Backend::Cranelift => Backend::Cranelift,
        wire::Backend::Llvm => Backend::Llvm,
    };
    let options = module_options(compiler, backend, publication.recipe.launch.target.clone());
    let sources = bind_annexes(
        &mut publication.units,
        &BTreeMap::new(),
        &BTreeMap::new(),
        &publication.recipe.sources,
        true,
        None,
    )?
    .sources
    .finish();
    let revisions: Vec<_> = publication
        .addresses
        .iter()
        .map(|(id, &address)| {
            (
                hirsel_core_ir::revision_symbol(id.digest()),
                hirsel_core_ir::code_revision(address).0,
            )
        })
        .collect();
    let support =
        crate::native_entry::emit_module_support_with_sites(target, &sources, &[], &revisions)
            .map_err(NativeStop::Link)?;
    let mut objects = vec![support];
    let mut cleanup = crate::native::glue::Transient::default();
    let mut adapter_symbol = None;
    let mut descriptor = None;
    let contracts = crate::instances::view_results::recipe_contracts(
        publication.units.iter().map(|(id, u)| (id, u.unbound())),
    )?;
    for (id, unit) in &publication.units {
        let module = unit.module();
        let symbols = module.link_symbols();
        if *id == adapter {
            adapter_symbol = Some(symbols[0].clone());
            descriptor = module.functions[0].body.as_ref().and_then(|body| {
                body.insts.iter().any(|inst| {
                    matches!(inst, hirsel_core_ir::Inst::DescriptorRef { function, .. } if *function == FuncId(0))
                }).then(|| module.descriptor_symbol(FuncId(0), &symbols[0]))
            });
        }
        let imports = contracts.imports(module, &symbols);
        let object = emit_bound(
            std::borrow::Cow::Borrowed(module),
            (symbols, &imports),
            &options,
            publication.addresses[id],
            id,
            &mut cleanup,
            None,
        )
        .map_err(|message| NativeStop::Emit {
            definition: id.definition.clone(),
            message,
        })?;
        objects.push(object.bytes);
    }
    objects.extend(cleanup.0.into_values().flatten());
    let entry = request.address;
    let root = link::Root {
        role: hirsel_mod::EntryRole::Callable,
        identity: Some(entry),
        symbol: adapter_symbol.as_deref().expect("checked adapter"),
        descriptor: descriptor.as_deref(),
        signature,
        waits: false,
    };
    let header = hirsel_mod::Header {
        target,
        backend: match options.backend {
            Backend::Cranelift => hirsel_mod::Backend::Cranelift,
            Backend::Llvm => hirsel_mod::Backend::Llvm,
        },
        policy: 0,
        abi: hirsel_mod::abi(),
        compiler: compiler.0,
        coreir: request.module_root(),
        text_align: 64,
        data_align: 64,
        density: options.backend.density(),
    };
    let site_bytes =
        crate::native_entry::encode_module_sources(&sources).map_err(NativeStop::Link)?;
    let inputs = objects.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let image =
        link::link(header, &inputs, &[root], site_bytes, None).map_err(NativeStop::Module)?;
    Ok(image.encode())
}

pub fn run_publication_worker(compiler: hirsel_core_ids::CompilerIdentity) -> i32 {
    let run = || -> Result<i32, Box<dyn std::error::Error>> {
        let limits = crate::code_admission::limits::control_limits();
        let input = io::stdin().lock();
        let mut input =
            input.take(crate::code_admission::publication_bundle_limit(&limits)? as u64 + 1);
        let mut request = Vec::new();
        input.read_until(b'\n', &mut request)?;
        let request = serde_json::from_slice(&request)?;
        let mut bundle = Vec::new();
        input.read_to_end(&mut bundle)?;
        if input.limit() == 0 {
            return Err("publication compiler input exceeds its limit".into());
        }
        let image = match prepare_publication_call(compiler, &bundle, &request, &limits) {
            Ok(image) => image,
            Err(NativeStop::Module(reason)) => {
                eprintln!("{reason}");
                return Ok(PUBLICATION_UNSUPPORTED_EXIT);
            }
            Err(error) => return Err(error.into()),
        };
        hirsel_guard::output::stdout().lock().write_all(&image)?;
        Ok(0)
    };
    match run() {
        Ok(status) => status,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

fn module_options(
    compiler: hirsel_core_ids::CompilerIdentity,
    backend: Backend,
    target: String,
) -> NativeOptions {
    NativeOptions {
        compiler,
        backend,
        target,
        output_kind: OutputKind::Module,
        require_entry_grants: false,
        standalone: false,
        codegen: hirsel_core_ids::CodegenProfile::Dev,
        recording: false,
        store_teardown: false,
        capture: false,
        law_timing: false,
        manifest_test_grants: false,
        keep_image: false,
        coverage: None,
        replay: None,
        debug_lines: true,
        runtime: PathBuf::new(),
        registered_runtime_digest: None,
        link: super::super::Link::Driver(PathBuf::new()),
        cas: PathBuf::new(),
        platform: None,
        output: PathBuf::new(),
        module_exports: Vec::new(),
        root_limit: 0,
        default_place_root: None,
        stack_reserve: hirsel_core_layout::stack::RESERVATION,
        workers: None,
        place_allowance: None,
        accepts_place_links: false,
        instance_limit: 0,
        directories: Vec::new(),
        grant_mask: 0,
        cores: None,
        net_rules: Vec::new(),
        unix_roots: BTreeMap::new(),
        delegated_places: BTreeMap::new(),
        hub_entries: BTreeMap::new(),
        child_calls: BTreeMap::new(),
        secret_grants: Vec::new(),
        cred_grants: Vec::new(),
        foreign_grants: BTreeSet::new(),
        loader_pools: Vec::new(),
        exec_grants: Vec::new(),
        env_patterns: None,
        entry_providers: Vec::new(),
        sim_providers: hirsel_pkg::grant::SimProviders::default(),
        sim_config: None,
        logical_charge_report: None,
        sizing: None,
        test_sweep: None,
        remote: None,
        verdict_epochs: BTreeMap::new(),
        observed: None,
    }
}
