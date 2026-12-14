//! Compiler inputs to native test planning and evidence.

use crate::{CheckProduct, NativeStop, Reachable, native::NativeOptions};
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::Identity;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct TestLeaf {
    pub identity: Identity,
    pub body: ContentHash,
    pub annex: Option<ContentHash>,
    pub values: Vec<ContentHash>,
    pub edges: Vec<Identity>,
}

/// What a test's pass key reads of `options` beside its closure and its
/// launch digest ([`test_launch_inputs`]). Every option is keyed here or names
/// the path by which it reaches the key, or why it does not change a pass.
pub fn test_options(options: &NativeOptions) -> impl Serialize + '_ {
    let NativeOptions {
        // The guest observes each task's stack reservation and the instance
        // limit its closure was specialized under.
        stack_reserve,
        instance_limit,
        // The start plan and the link take these, so they change the
        // executable that runs.
        workers,
        debug_lines,
        standalone,
        module_exports,
        sizing,
        platform,
        manifest_test_grants,
        // `native_entry::policy` keys these.
        root_limit: _,
        grant_mask: _,
        cores: _,
        net_rules: _,
        unix_roots: _,
        secret_grants: _,
        cred_grants: _,
        delegated_places: _,
        hub_entries: _,
        child_calls: _,
        env_patterns: _,
        directories: _,
        foreign_grants: _,
        exec_grants: _,
        loader_pools: _,
        logical_charge_report: _,
        recording: _,
        replay: _,
        place_allowance: _,
        accepts_place_links: _,
        default_place_root: _,
        entry_providers: _,
        // The test runner binds a test's Sim providers into its grant mask and
        // its entry providers, which the policy keys. `sim_config` keys `--sim`
        // mode, skew, strategy, replay, and host-grant opt-out directly below.
        sim_providers: _,
        sim_config,
        // The launch digest covers these: `native::environment` and the
        // toolchain image and link recipe.
        compiler: _,
        backend: _,
        codegen: _,
        target: _,
        coverage: _,
        test_sweep: _,
        store_teardown: _,
        capture: _,
        output_kind: _,
        runtime: _,
        registered_runtime_digest: _,
        link: _,
        observed: _,
        // The test runner builds every test with it set.
        law_timing: _,
        // Only a release assembly reads it.
        require_entry_grants: _,
        // A test's image is never kept, and a kept image is the same image.
        keep_image: _,
        // An object is a function of its key alone, and the image is linked
        // into the session's scratch directory, so neither place changes it.
        cas: _,
        output: _,
        // The pass key takes the host domain's verdict epoch from these.
        remote: _,
        verdict_epochs: _,
    } = options;
    (
        crate::native_entry::policy(options),
        *stack_reserve,
        *instance_limit as u64,
        (*workers, *debug_lines, *standalone, *manifest_test_grants),
        (
            module_exports,
            sizing,
            platform.as_ref().map(|pack| pack.root),
            sim_config.as_ref().map(|c| c.cache_key_tuple()),
        ),
    )
}

pub fn test_launch_inputs_without_reach(
    options: &NativeOptions,
) -> Result<(ContentHash, bool), NativeStop> {
    let (toolchain, recipe) = match &options.observed {
        Some(observed) => observed.as_ref().clone(),
        None if options.output_kind == crate::OutputKind::Module => {
            crate::tool_inputs::module_toolchain(&options.target)
        }
        None => crate::tool_inputs::native_toolchain(options)?,
    };
    let bytes = crate::native::environment(options, toolchain.runtime)?;
    let environment = ContentHash::of_parts("hirsel.core-environment.v1", [bytes.as_slice()]);
    let digest = hirsel_core_ids::encoding::key(
        "hirsel.test-launch-inputs.v2",
        &(
            environment,
            toolchain.image,
            recipe.identity,
            crate::tool_inputs::keyed_environment(&[]),
        ),
    )?;
    Ok((digest, recipe.uses_hirsel_launcher(&options.link)))
}

pub fn test_launch_inputs(
    product: &CheckProduct,
    native: Option<&crate::native::NativeInputs>,
    options: &NativeOptions,
) -> Result<(ContentHash, bool), NativeStop> {
    let other;
    let inputs = if let Some(inputs) = native {
        inputs
    } else {
        other = crate::native::native_inputs(product, options)?;
        &other
    };
    let environment = match &inputs.records {
        Some(records) => records.digest,
        None => {
            let bytes = crate::native::environment(options, inputs.toolchain.runtime)?;
            ContentHash::of_parts("hirsel.core-environment.v1", [bytes.as_slice()])
        }
    };
    let digest = hirsel_core_ids::encoding::key(
        "hirsel.test-launch-inputs.v2",
        &(
            environment,
            inputs.toolchain.image,
            inputs.recipe.identity,
            crate::tool_inputs::keyed_environment(&[]),
        ),
    )?;
    Ok((digest, inputs.recipe.uses_hirsel_launcher(&options.link)))
}

pub fn retained_test_closure(
    product: &CheckProduct,
    reached: &Reachable<'_>,
) -> Result<(Vec<TestLeaf>, Option<String>), NativeStop> {
    let prior = reached.reach.as_ref().and_then(|r| r.prior.as_ref());
    let instances = reached.require()?;
    let mut rows = Vec::with_capacity(instances.len());
    for identity in instances {
        let (body, slots, values, facts) = reached
            .materialized
            .pass_row(product, identity, prior)
            .map_err(NativeStop::Instances)?;
        rows.push((identity, body, slots, values, facts));
    }
    let items = rows
        .iter()
        .flat_map(|(.., facts)| facts.sites.anchored_items())
        .collect::<Vec<_>>();
    let map = product.native_sources(&items)?;
    let positions = map.positions();
    let mut outside = None;
    let mut leaves = rows
        .into_iter()
        .map(|(identity, body, slots, values, facts)| {
            if let Some(reason) = &facts.outside {
                outside.get_or_insert_with(|| reason.clone());
            }
            // PROG-4: an edit outside the retained closure keeps the pass key.
            // An annex site names its path, line and column, not its file's
            // digest, which covers the whole file.
            let annex = facts.sites.annex(&positions);
            TestLeaf {
                identity: identity.clone(),
                body,
                annex: Some(ContentHash::of_parts(
                    "hirsel.test-annex.v1",
                    [annex.encode().as_slice()],
                )),
                values: values.to_vec(),
                edges: slots.to_vec(),
            }
        })
        .collect::<Vec<_>>();
    leaves.extend(
        reached
            .materialized
            .foreign_addresses
            .iter()
            .map(|(id, address)| TestLeaf {
                identity: id.clone(),
                body: *address,
                annex: None,
                values: Vec::new(),
                edges: Vec::new(),
            }),
    );
    leaves.sort_unstable_by(|a, b| a.identity.cmp(&b.identity));
    Ok((leaves, outside))
}

pub trait TestInputsProduct {
    /// Tests declared in this request's source modules. Published dependencies
    /// retain their reference restrictions but are not rediscovered as local tests.
    fn tests(&self) -> impl Iterator<Item = &DefPath>;

    /// The declaration-bound ABI for one discovered test.
    fn test_entry(
        &self,
        test: &DefPath,
    ) -> Option<&Result<crate::entry_binding::EntryDecl, String>>;

    fn source_header(&self, path: &DefPath) -> Option<&crate::Header>;

    fn source_header_id(&self, path: &DefPath) -> Option<hirsel_core_resolve::DefinitionId>;

    fn source_header_row(&self, id: hirsel_core_resolve::DefinitionId) -> Option<&crate::Header>;
}

impl TestInputsProduct for CheckProduct {
    fn tests(&self) -> impl Iterator<Item = &DefPath> {
        self.test_entries.keys()
    }

    fn test_entry(
        &self,
        test: &DefPath,
    ) -> Option<&Result<crate::entry_binding::EntryDecl, String>> {
        self.test_entries.get(test)
    }

    fn source_header(&self, path: &DefPath) -> Option<&crate::Header> {
        self.headers.get(path)
    }

    fn source_header_id(&self, path: &DefPath) -> Option<hirsel_core_resolve::DefinitionId> {
        self.headers.id(path)
    }

    fn source_header_row(&self, id: hirsel_core_resolve::DefinitionId) -> Option<&crate::Header> {
        self.headers.row(id)
    }
}
