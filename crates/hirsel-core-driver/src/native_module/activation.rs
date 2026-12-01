use super::*;

use hirsel_core_materialize::Resolver;

pub(super) struct Dependencies {
    pub objects: Vec<super::super::ObjectProduct>,
    pub items: BTreeSet<DefPath>,
    pub revisions: BTreeMap<Identity, ContentHash>,
    pub addresses: Vec<ContentHash>,
    /// The closed binding adapters an activation's instances define.
    pub binding: Option<link::Binding>,
}

/// The Runner functions whose closed adapters a binding row can name, with the
/// registration kind each serves.
use hirsel_mod::BindingOperation;

const CANDIDATES: &[(&str, BindingOperation)] = &[
    ("bound_compute", BindingOperation::Compute),
    ("bound_granted", BindingOperation::Granted),
    ("bound_transact", BindingOperation::TransactLocal),
    ("bound_serve", BindingOperation::TransactServe),
    ("bound_resume", BindingOperation::TransactResume),
    ("bound_trigger", BindingOperation::TransactTrigger),
    ("bound_transact_attempt", BindingOperation::TransactAttempt),
    ("bound_query", BindingOperation::Query),
    ("bound_event", BindingOperation::Query),
    ("bound_fenced", BindingOperation::FencedAttempt),
];
const ACCESSORS: [&str; 3] = ["bound_fact", "bound_key", "bound_release"];

struct PlaceLayout {
    capture_type: hirsel_core_ir::TypeId,
    size: u32,
    align: u32,
    plain: bool,
}

/// Native layout and copyability of the place an adapter's first parameter lends.
fn first_place(
    module: &hirsel_core_ir::Module,
    function: hirsel_core_ir::FuncId,
) -> Result<PlaceLayout, NativeStop> {
    let signature = &module.signatures[module.functions[function.index()].signature.index()];
    // The adapter's context and result place precede the entry's own parameters.
    let row = signature
        .params
        .iter()
        .find_map(|param| match param {
            hirsel_core_ir::Param::Address {
                place: hirsel_core_ir::PlaceTy::Declared(row),
                ..
            } => Some(*row),
            _ => None,
        })
        .ok_or_else(|| build_error("a binding adapter takes no declared place"))?;
    let recipes = hirsel_core_layout::compute(&module.types)
        .map_err(|e| build_error(format_args!("binding capture layout: {e:?}")))?;
    let (size, align, _) = hirsel_core_layout::field_size(
        &module.types,
        &recipes,
        &hirsel_core_layout::FieldTy::Inline(hirsel_core_layout::TypeRef(row.0)),
    );
    let narrow = |n: u64| {
        u32::try_from(n).map_err(|_| build_error("a binding capture exceeds the row's width"))
    };
    Ok(PlaceLayout {
        capture_type: row,
        size: narrow(size)?,
        align: narrow(align)?,
        plain: recipes[row.index()].plain,
    })
}

/// Every closed adapter of a Runner binding function among `ids`, by the code
/// identity its local callable descriptor carries.
fn binding(
    ids: &[Identity],
    materialized: &crate::instances::InstanceSet,
) -> Result<link::Binding, NativeStop> {
    let mut found = link::Binding::default();
    for id in ids {
        collect_bindings(materialized.get(id).transient_ir()?.as_ref(), &mut found)?;
    }
    Ok(found)
}

pub(in crate::native) fn collect_bindings(
    module: &hirsel_core_ir::Module,
    found: &mut link::Binding,
) -> Result<(), NativeStop> {
    for (i, function) in module.functions.iter().enumerate() {
        if !function.pack_export || function.body.is_none() {
            continue;
        }
        let definition = &module.instances[function.instance.index()].definition.0;
        if !definition.package.is_toolchain_runner(true) || definition.modules != ["runner"] {
            continue;
        }
        let Some((source, _)) = definition.name.split_once("$pack_export") else {
            continue;
        };
        let row = hirsel_core_ir::FuncId(i as u32);
        let identity = module.code_identity(row);
        if let Some(at) = ACCESSORS.iter().position(|name| *name == source) {
            found.accessors[at] = Some(identity);
            if at == 0 {
                let layout = first_place(module, row)?;
                found.table = (layout.size, layout.align);
                found.table_type = Some(module.closure(layout.capture_type).hash);
            }
        } else if source == "bound_handoff" {
            let input = first_place(module, row)?.capture_type;
            let output = module.signatures[function.signature.index()]
                .dest
                .ok_or_else(|| build_error("serving handoff has no result"))?;
            let handoff = (
                identity,
                module.closure(input).hash,
                module.closure(output).hash,
            );
            if found
                .handoff
                .replace(handoff)
                .is_some_and(|prior| prior != handoff)
            {
                return Err(build_error(
                    "serving factory references conflicting handoffs",
                ));
            }
        } else if let Some((_, operation)) = CANDIDATES.iter().find(|(name, _)| *name == source) {
            let PlaceLayout {
                size,
                align,
                plain,
                capture_type,
            } = first_place(module, row)?;
            found.candidates.push(hirsel_mod::BindingCandidate {
                identity,
                signature: hirsel_core_ir::normal::signature(module, row),
                operation: *operation,
                capture_type: module.closure(capture_type).hash,
                waits: operation.waits(),
                plain,
                adapter: 0,
                size,
                align,
            });
        }
    }
    Ok(())
}

/// Add one unit's collected bindings to `found`, as collecting that unit
/// after the units already in `found` would.
pub(in crate::native) fn merge_bindings(
    found: &mut link::Binding,
    unit: &link::Binding,
) -> Result<(), NativeStop> {
    for (at, accessor) in unit.accessors.iter().enumerate() {
        if accessor.is_some() {
            found.accessors[at] = *accessor;
            if at == 0 {
                found.table = unit.table;
                found.table_type = unit.table_type;
            }
        }
    }
    if let Some(handoff) = unit.handoff
        && found
            .handoff
            .replace(handoff)
            .is_some_and(|prior| prior != handoff)
    {
        return Err(build_error(
            "serving factory references conflicting handoffs",
        ));
    }
    found.candidates.extend_from_slice(&unit.candidates);
    Ok(())
}

/// Whether `definition` is Runner's serving handoff, which a Place factory
/// reaches once per registration type it serves.
pub(in crate::native) fn is_handoff(definition: &DefPath) -> bool {
    let item = &definition.0;
    item.modules == ["runner"]
        && item.package.is_toolchain_runner(true)
        && item.name == "bound_handoff"
}

/// PACK-17 at assembly: a Place executable's entry activates its registration
/// and its factory takes that table through the handoff it reaches. A handoff
/// that reads another registration's table is refused here, as the pack host
/// refuses it at installation. `handoffs` are the reached handoff units, each
/// rooted at its first function.
pub(in crate::native) fn admit_handoff<'m>(
    activation: &hirsel_core_ir::Module,
    adapter: hirsel_core_ir::FuncId,
    handoffs: impl IntoIterator<Item = &'m hirsel_core_ir::Module>,
) -> Result<(), NativeStop> {
    let table = activation.signatures[activation.functions[adapter.index()].signature.index()]
        .dest
        .ok_or_else(|| build_error("a Place activation has no table"))?;
    let table = activation.closure(table).hash;
    for handoff in handoffs {
        let input = first_place(handoff, hirsel_core_ir::FuncId(0))?.capture_type;
        if handoff.closure(input).hash != table {
            return Err(NativeStop::Entry(
                "serving factory requires another registration type".into(),
            ));
        }
    }
    Ok(())
}

/// Seed the ordinary instance walk with the closed arguments the checked
/// adapter uses. These include the concrete grant and Store handle types.
pub(super) fn dependencies(
    product: &CheckProduct,
    decl: &PackExportDecl,
    options: &NativeOptions,
    target: Target,
) -> Result<Dependencies, NativeStop> {
    let children = hirsel_core_materialize::children(&decl.module, decl.adapter);
    let mut resolver = Resolver::default();
    resolver.add(&children);
    let inputs = crate::native::native_inputs(product, options)?;
    let instances = crate::instances::InstanceSet::compact().for_target(Some(target));
    // Building the activation directory reads the closed adapters' layouts even
    // when their object code was already published.
    let mut materialized = if decl.activation.is_some() {
        instances.materialize_hits()
    } else {
        instances
    };
    let damaged = BTreeSet::new();
    let records = inputs.records.as_ref().map(|records| {
        (
            records,
            crate::instances::Expand {
                prior: None,
                changed: &[],
                damaged: &damaged,
            },
        )
    });
    let ids = crate::instance_walk::collect_instances(
        children.into_iter().map(|child| child.identity),
        options.instance_limit,
        |id| {
            product.instance_step(
                id,
                options.instance_limit,
                &mut materialized,
                records,
                &mut resolver,
            )
        },
    )
    .map_err(NativeStop::Instances)?;
    let reached = materialized
        .addresses(&ids, None)
        .ok_or_else(|| build_error("missing export addresses"))?;
    let mut revisions = materialized
        .revisions(&ids, None)
        .ok_or_else(|| build_error("missing export revisions"))?;
    let mut addresses = Vec::new();
    for row in std::iter::once(decl.root).chain(decl.activation.map(|a| a.activator)) {
        let instance = decl
            .module
            .identity(decl.module.functions[row.index()].instance);
        let address = *reached
            .get(&instance)
            .ok_or_else(|| build_error("missing selected instance address"))?;
        revisions.insert(instance, hirsel_core_ir::code_revision(address));
        addresses.push(address);
    }
    let mut items = BTreeSet::new();
    for id in &ids {
        items.extend(materialized.items(id)?.iter().cloned());
    }
    let (objects, _) = product.emit_instances(&ids, &materialized, &inputs, None, options)?;
    let binding = decl
        .activation
        .map(|_| binding(&ids, &materialized))
        .transpose()?;
    Ok(Dependencies {
        objects,
        items,
        revisions,
        addresses,
        binding,
    })
}
