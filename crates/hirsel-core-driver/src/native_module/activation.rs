use super::*;

use hirsel_core_materialize::Resolver;

pub(super) struct Dependencies {
    pub objects: Vec<super::super::ObjectProduct>,
    pub items: BTreeSet<DefPath>,
    pub revisions: BTreeMap<Identity, ContentHash>,
    pub addresses: Vec<ContentHash>,
}

/// Seed the ordinary instance walk with the closed arguments the checked
/// adapter uses. These include the concrete grant and Store handle types.
pub(super) fn dependencies(
    product: &CheckProduct,
    decl: &PackExportDecl,
    options: &NativeOptions,
    target: Target,
) -> Result<Dependencies, NativeStop> {
    let mut children = hirsel_core_materialize::children(&decl.module, decl.adapter);
    if let Some(activation) = decl.activation {
        children.extend(hirsel_core_materialize::children(
            &decl.module,
            activation.adapter,
        ));
    }
    let mut resolver = Resolver::default();
    resolver.add(&children);
    let inputs = crate::native::native_inputs(product, options)?;
    let mut materialized = crate::instances::InstanceSet::default().for_target(Some(target));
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
                &mut materialized,
                records,
                &mut resolver,
                &mut |_, _| {},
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
    for row in std::iter::once(decl.root).chain(decl.activation.map(|a| a.placed)) {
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
    Ok(Dependencies {
        objects,
        items,
        revisions,
        addresses,
    })
}
