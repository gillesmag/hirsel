//! Compiler inputs to native test planning and evidence.

use crate::{CheckProduct, NativeOptions, NativeStop, Reachable};
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::{Callee, Identity, Module, RtOp, normal::RetainedSites};
use hirsel_core_resolve::DefinitionId;
use serde::{Deserialize, Serialize};
use std::io;
use std::sync::Arc;

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct PassFacts {
    pub(crate) sites: Arc<RetainedSites>,
    pub(crate) view_reads: std::collections::BTreeSet<DefPath>,
    outside: Option<String>,
}

impl PassFacts {
    pub(crate) fn of(module: &Module) -> Self {
        let outside = module
            .functions
            .iter()
            .filter_map(|f| f.body.as_ref())
            .flat_map(|body| body.calls.iter())
            .filter_map(|call| outside(call.callee))
            .min()
            .map(str::to_owned);
        Self {
            sites: Arc::new(RetainedSites::read(module)),
            view_reads: Default::default(),
            outside,
        }
    }
}

fn outside(callee: Callee) -> Option<&'static str> {
    let op = match callee {
        Callee::Runtime(RtOp::Returnable(wait)) => wait.row(),
        Callee::Runtime(op) => op,
        Callee::PackExport(_) => return Some("loaded code"),
        Callee::Direct(_) | Callee::Indirect(_) => return None,
    };
    match op {
        RtOp::SpawnUnit { .. } => Some("helper unit"),
        RtOp::FrontSession | RtOp::IngressRight => Some("Front connection"),
        RtOp::LaunchWord
        | RtOp::LifecycleSession
        | RtOp::StartupScratch
        | RtOp::InstalledBindings { .. }
        | RtOp::RunnerCompute { .. }
        | RtOp::RunnerGranted { .. }
        | RtOp::RunnerTransactLocal { .. }
        | RtOp::RunnerTransactServe { .. }
        | RtOp::RunnerTransactResume { .. }
        | RtOp::RunnerTransactTrigger { .. }
        | RtOp::RunnerTransactAttempt { .. }
        | RtOp::RunnerQuery { .. }
        | RtOp::RunnerFencedAttempt { .. }
        | RtOp::ServingFields { .. }
        | RtOp::DescribeEmit => Some("launch metadata"),
        RtOp::CodeLoad | RtOp::CodeBind => Some("loaded code"),
        RtOp::Closed(i) if hirsel_core_ir::CLOSED.get(usize::from(i)).is_none() => {
            Some("unknown runtime operation")
        }
        _ => None,
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct TestLeaf {
    pub identity: Identity,
    pub body: ContentHash,
    pub annex: Option<ContentHash>,
    pub values: Vec<ContentHash>,
    pub edges: Vec<Identity>,
}

pub fn test_launch_inputs(
    product: &CheckProduct,
    reached: &Reachable<'_>,
    options: &NativeOptions,
) -> Result<(ContentHash, bool), NativeStop> {
    let other;
    let inputs = if let Some(inputs) = &reached.native {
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
    let digest = crate::native::key(
        "hirsel.test-launch-inputs.v1",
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
        let (body, slots, values, facts) = reached.materialized.pass_row(identity, prior);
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
            TestLeaf {
                identity: identity.clone(),
                body,
                annex: Some(ContentHash::of_parts(
                    "hirsel.test-annex.v1",
                    [facts.sites.annex(&positions).encode().as_slice()],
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

impl CheckProduct {
    pub(crate) fn capture_constant_constructor_types(
        &mut self,
        program: &hirsel_core_front::Program<'_>,
    ) {
        self.constant_constructor_types = program
            .constants
            .own_iter()
            .filter(|c| !c.constructor_types.is_empty())
            .map(|c| (c.path.clone(), c.constructor_types.clone()))
            .collect();
    }

    /// Definitions named by this test-source item after constructor checking.
    pub fn append_test_definition_reads(
        &self,
        id: DefinitionId,
        pending: &mut Vec<DefinitionId>,
    ) -> io::Result<()> {
        let path = self.index.definition_path(id);
        let header = self
            .headers
            .row(id)
            .ok_or_else(|| io::Error::other(format!("law source is missing for {path}")))?;
        let candidates = header.contextual_candidates.as_deref().unwrap_or_default();
        pending.extend(
            header
                .reads
                .iter()
                .chain(&header.body_reads)
                .filter(|id| candidates.binary_search(id).is_err())
                .copied(),
        );
        if header.contextual_candidates.is_none() {
            return Ok(());
        }
        let unresolved =
            || io::Error::other(format!("law lock cannot resolve constructors in {path}"));
        let body;
        let types = if let Some(types) = self.constant_constructor_types.get(&path) {
            types
        } else {
            body = self.demand_body(&path).map_err(|_| unresolved())?;
            let check = &body.check;
            if check.function.is_none() || !check.refusals.is_empty() {
                return Err(unresolved());
            }
            &check.constructor_types
        };
        if types.is_empty() {
            return Err(unresolved());
        }
        for ty in types {
            pending.push(self.headers.id(ty).ok_or_else(|| {
                io::Error::other(format!(
                    "law lock cannot find resolved constructor type {ty} in {path}"
                ))
            })?);
        }
        Ok(())
    }

    /// Tests declared in this request's source modules. Published dependencies
    /// retain their reference restrictions but are not rediscovered as local tests.
    pub fn tests(&self) -> impl Iterator<Item = &DefPath> {
        self.test_entries.keys()
    }

    /// The declaration-bound ABI for one discovered test.
    pub fn test_entry(&self, test: &DefPath) -> Option<&Result<crate::native::EntryDecl, String>> {
        self.test_entries.get(test)
    }

    pub fn source_header(&self, path: &DefPath) -> Option<&crate::Header> {
        self.headers.get(path)
    }

    pub fn source_header_id(&self, path: &DefPath) -> Option<hirsel_core_resolve::DefinitionId> {
        self.headers.id(path)
    }

    pub fn source_header_row(
        &self,
        id: hirsel_core_resolve::DefinitionId,
    ) -> Option<&crate::Header> {
        self.headers.row(id)
    }

    pub fn contains_foreign_module(&self, interface: &str) -> bool {
        crate::foreign_archive::contained::names(self, interface)
    }
}
