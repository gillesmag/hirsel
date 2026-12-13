//! A development object needs the bodies of precisely the accessors whose
//! result conventions it imports. Follow those imports through recursive calls.
use super::*;
use hirsel_core_ir::extent::{ViewContracts, ViewImports, result_contract_candidate};
use hirsel_core_materialize::{Unit, children_for_functions};

fn imports(module: &Module) -> impl Iterator<Item = FuncId> + '_ {
    module.functions.iter().enumerate().filter_map(|(i, f)| {
        let sig = &module.signatures[f.signature.index()];
        (f.body.is_none() && result_contract_candidate(sig)).then_some(FuncId(i as u32))
    })
}

pub(crate) fn has_imports(module: &Module) -> bool {
    imports(module).next().is_some()
}

#[derive(Clone, Default)]
pub(crate) struct Views {
    pub imports: ViewImports,
    pub reads: BTreeSet<DefPath>,
}

impl CheckProduct {
    pub(crate) fn view_imports(
        &self,
        module: &Module,
        target: hirsel_core_layout::BuildTarget,
        limit: InstanceLimit,
    ) -> Result<Views, InstanceStop> {
        let children = |m: &Module| {
            children_for_functions(m, imports(m))
                .into_iter()
                .filter(|c| !self.is_foreign(&c.identity.definition))
                .collect::<Vec<_>>()
        };
        let initial = children(module);
        let Some(root) = initial.first().map(|c| c.identity.clone()) else {
            return Ok(Views::default());
        };
        let mut resolver = Resolver::default();
        resolver.add(&initial);
        let mut units = BTreeMap::new();
        let paths = collect_instances(initial.into_iter().map(|c| c.identity), limit, |id| {
            let input = |message: String| InstanceStop::Input {
                definition: id.definition.clone(),
                message,
            };
            let product = self
                .demand_body(&id.definition)
                .map_err(|e| input(e.to_string()))?;
            let ir = product
                .transient_ir()
                .map_err(|e| InstanceStop::from_io(id.definition.clone(), e))?;
            let published = Published {
                module: &ir,
                function: product
                    .check
                    .function
                    .ok_or_else(|| input("view import has no definition".into()))?,
                template: product.check.template.as_ref(),
            };
            let args = resolver
                .arguments(id)
                .map_err(|e| input(format!("unknown view type argument {e}")))?;
            let built = hirsel_core_materialize::materialize(&published, id, &args, target)
                .map_err(input)?;
            let function = built.root();
            let mut ir = built.module;
            let values = self.instance_constants(id, Some(&product), target)?;
            if !values.is_empty() {
                ir.bind_constants(|p| {
                    values
                        .iter()
                        .find(|(path, _)| path == p)
                        .map(|(_, v)| v.value.clone())
                })
                .map_err(|e| input(format!("view import has no constant {e}")))?;
            }
            let next = children(&ir);
            resolver.add(&next);
            units.insert(id.clone(), (ir, function));
            Ok(next.into_iter().map(|c| c.identity).collect())
        })?;
        let input = |message| InstanceStop::Input {
            definition: root.definition.clone(),
            message,
        };
        let definitions = units
            .iter()
            .map(|(identity, (module, function))| Unit {
                identity,
                module,
                function: *function,
            })
            .collect::<Vec<_>>();
        let joined = hirsel_core_materialize::join(&definitions, &root)
            .map_err(input)?
            .0;
        let contracts = ViewContracts::resolve(joined).map_err(input)?;
        Ok(Views {
            imports: contracts.imports(module, &module.link_symbols()),
            reads: paths.into_iter().map(|id| id.definition).collect(),
        })
    }
}

/// Recipe units use function zero as their local entry. Join only definitions
/// with a scoped result, including all members of recursive accessor groups.
pub(crate) fn defines_view(module: &Module) -> bool {
    module.functions.iter().any(|f| {
        let signature = &module.signatures[f.signature.index()];
        f.body.is_some() && result_contract_candidate(signature)
    })
}

pub(crate) fn recipe_contracts<'a>(
    units: impl IntoIterator<Item = (&'a Identity, std::borrow::Cow<'a, Module>)>,
) -> Result<ViewContracts, crate::NativeStop> {
    let mut units = units
        .into_iter()
        .filter(|(_, module)| defines_view(module))
        .peekable();
    let Some(&(entry, _)) = units.peek() else {
        return Ok(ViewContracts::default());
    };
    // Drop each decoded unit as soon as the join has taken its bodies and rows.
    let mut join = hirsel_core_materialize::Join::new(entry);
    for (identity, module) in units {
        join.add(identity, module, FuncId(0))
            .map_err(crate::NativeStop::Module)?;
    }
    let (joined, _) = join.finish().map_err(crate::NativeStop::Module)?;
    ViewContracts::resolve(joined).map_err(crate::NativeStop::Module)
}
