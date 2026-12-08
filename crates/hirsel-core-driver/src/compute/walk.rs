use super::*;
use hirsel_core_ir::Module;
use hirsel_core_materialize::{Published, Resolver};

/// Why a reached function is refused, and the instruction that holds the
/// refused operation when there is one: the function and its anchor.
pub(super) struct Refused {
    reason: String,
    site: Option<(DefPath, String)>,
}

impl From<String> for Refused {
    fn from(reason: String) -> Self {
        Self { reason, site: None }
    }
}

impl From<&str> for Refused {
    fn from(reason: &str) -> Self {
        reason.to_owned().into()
    }
}

/// The two-line refusal of cli.md "Compute admission", after `<export>: `:
/// the reason, then the reach chain from the export to the function holding
/// the refused instruction and its anchor.
pub(super) fn refusal(chain: &[DefPath], reason: &str, site: Option<(&DefPath, &str)>) -> String {
    let mut line = chain
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" -> ");
    if let Some((function, at)) = site {
        if chain.last() != Some(function) {
            line = format!("{line} -> {function}");
        }
        line = format!("{line} at {at}");
    }
    format!("compute reaches {reason}\n  {line}")
}

pub(super) struct Proof<'a, 'p> {
    program: &'a Program<'p>,
    product: &'a CheckProduct,
    target: BuildTarget,
    packet_fixture: bool,
    units: Option<&'a mut Units>,
    pub resolver: Resolver,
    pub calls: super::calls::Calls,
    pub bodies: BTreeMap<Identity, ContentHash>,
}

impl<'a, 'p> Proof<'a, 'p> {
    pub fn new(
        program: &'a Program<'p>,
        product: &'a CheckProduct,
        target: BuildTarget,
        packet_fixture: bool,
        units: Option<&'a mut Units>,
    ) -> Self {
        Self {
            program,
            product,
            target,
            packet_fixture,
            units,
            resolver: Resolver::default(),
            calls: Default::default(),
            bodies: BTreeMap::new(),
        }
    }

    pub fn export(&mut self, export: &ComputeExport, adapter: Option<&Identity>) -> io::Result<()> {
        let root = Identity::plain(export.definition.clone());
        let mut parents = BTreeMap::new();
        let codecs = export.codecs.iter().chain(adapter);
        for codec in codecs.clone() {
            if codec != &root {
                parents.insert(codec.clone(), root.clone());
            }
        }
        let roots = std::iter::once(root.clone()).chain(codecs.cloned());
        self.calls.entry(root.digest());
        if let Some(adapter) = adapter {
            self.calls.entry(adapter.digest());
        }
        crate::instance_walk::collect_instances(
            roots,
            crate::native::DEFAULT_INSTANCE_LIMIT,
            |id| {
                let chain = crate::unsupported_reach::chain(&parents, id);
                let children = self.expand(id, &chain).map_err(|refused| {
                    crate::instances::InstanceStop::Input {
                        definition: root.definition.clone(),
                        message: refusal(
                            &chain,
                            &refused.reason,
                            refused.site.as_ref().map(|(f, at)| (f, at.as_str())),
                        ),
                    }
                })?;
                for child in &children {
                    if child != &root {
                        parents.entry(child.clone()).or_insert_with(|| id.clone());
                    }
                }
                Ok(children)
            },
        )
        .map_err(|stop| io::Error::other(stop.to_string()))?;
        Ok(())
    }

    fn expand(&mut self, id: &Identity, chain: &[DefPath]) -> Result<Vec<Identity>, Refused> {
        if self.bodies.contains_key(id) {
            return Ok(Vec::new());
        }
        let target = self.target;
        let args = self
            .resolver
            .arguments(id)
            .map_err(|_| "missing type argument")?;
        let made = if hirsel_core_front::is_glue(&id.definition) {
            hirsel_core_materialize::materialize_glue(id, &args, target)?
        } else {
            if let Some(fun) = self.program.function(&id.definition) {
                if let Some(how) = self.program.index.module_containment(fun.site.module) {
                    return Err(format!("a {} foreign call", how.name()).into());
                }
                if fun.waits {
                    return Err("a waits function".into());
                }
            }
            let def = self
                .product
                .demand_body(&id.definition)
                .map_err(|e| e.to_string())?;
            if !def.check.refusals.is_empty()
                || !def.incomplete.is_empty()
                || def.check.resource_refusal.is_some()
            {
                return Err("incomplete checked body".into());
            }
            let ir = def.transient_ir().map_err(|e| e.to_string())?;
            let published = Published {
                module: &ir,
                function: def.check.function.ok_or("missing checked body")?,
                template: def.check.template.as_ref(),
            };
            hirsel_core_materialize::materialize(&published, id, &args, target)?
        };
        let module = made.module.as_ref().ok_or("missing retained module")?;
        if let Some(reason) = hirsel_core_ir::unsupported_reason(module, made.function) {
            return Err(format!("target.unsupported: {reason}").into());
        }
        inspect(self.program, module, target, self.packet_fixture)?;
        self.calls
            .collect(module, chain, target.physical_layout())?;
        self.resolver.add(&made.children);
        let mut children: Vec<_> = made
            .children
            .into_iter()
            .map(|child| child.identity)
            .collect();
        // A published constant value cannot substitute for proving its initializer.
        children.extend(made.code.described.iter().cloned());
        // A rule image's hooks are admitted with their witness's check.
        let initialized = made
            .code
            .constants
            .iter()
            .filter(|path| !path.0.name.starts_with(crate::validation::RULES));
        for path in initialized {
            let init = Identity::plain(path.clone());
            self.calls.entry(init.digest());
            children.push(init);
        }
        let constants = made
            .code
            .constants
            .iter()
            .map(|path| {
                let evaluation = self.product.computed(path, target);
                let value = evaluation
                    .value
                    .map_err(|reason| format!("{path}: {reason}"))?;
                Ok((path, value.hash))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let row = hirsel_core_ir::CodeRow {
            body: made.code.hash(),
            slots: made.code.slots.iter().map(|s| s.identity(module)).collect(),
            values: constants.iter().map(|(_, hash)| *hash).collect(),
        };
        let hash = crate::native::key(
            "hirsel.compute.body.v1",
            &(row.body, &children, constants, &row.slots),
        )
        .map_err(|e| e.to_string())?;
        if let Some(units) = &mut self.units {
            let mut module = made.module.ok_or("missing retained module")?;
            module
                .bind_constants(|path| {
                    self.product
                        .computed(path, target)
                        .value
                        .ok()
                        .map(|v| v.value.clone())
                })
                .map_err(|path| format!("unbound compute constant {path}"))?;
            units.retain(id, module, made.function, &children, row);
        }
        self.bodies.insert(id.clone(), hash);
        Ok(children)
    }
}

fn inspect(
    program: &Program<'_>,
    module: &Module,
    target: BuildTarget,
    packet_fixture: bool,
) -> Result<(), Refused> {
    for fun in &module.functions {
        let Some(body) = &fun.body else { continue };
        for (i, inst) in body.insts.iter().enumerate() {
            let mut checked = operations::instruction(inst, body, target, packet_fixture);
            if let hirsel_core_ir::Inst::Call { call } = inst
                && let hirsel_core_ir::Callee::Direct(target) = body.calls[call.index()].callee
            {
                let path =
                    &module.instances[module.functions[target.index()].instance.index()].definition;
                if let Some(f) = program.function(path)
                    && let Some(how) = program.index.module_containment(f.site.module)
                {
                    checked = Err(format!("a {} foreign call to {path}", how.name()));
                }
            }
            if let Err(reason) = checked {
                let path = &module.instances[fun.instance.index()].definition;
                let at = body.inst_anchors[i].map_or_else(
                    || format!("instruction {i}"),
                    |a| format!("byte {}", a.start),
                );
                return Err(Refused {
                    reason,
                    site: Some((path.clone(), at)),
                });
            }
        }
        for term in &body.terminators {
            operations::terminator(term);
        }
    }
    Ok(())
}
