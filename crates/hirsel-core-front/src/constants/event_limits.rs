//! The statically known fields of a toolchain Runner event budget.
use super::*;
use hirsel_core_resolve::{ModuleId, ModulePath, Target};

impl Program<'_> {
    /// Locate `runner.EventLimits` from the name index alone, without touching
    /// declaration tables or library image rows. Returns `None` when no toolchain
    /// `runner` package with `EventLimits` is present.
    pub(super) fn find_event_limits(
        &self,
    ) -> Option<(hirsel_core_resolve::DefinitionId, ModuleId)> {
        let runner_sym = self.index.symbols.find("runner")?;
        let type_sym = self.index.symbols.find("EventLimits")?;
        for package in self.index.packages.iter() {
            let id = hirsel_core_ids::PackageId {
                name: self.index.symbols.text(package.name).to_owned(),
                version: self.index.symbols.text(package.version).to_owned(),
            };
            if !id.is_toolchain_runner(self.index.supplied_by_toolchain(&id)) {
                continue;
            }
            if let Some(module) = self.index.child(package.root, runner_sym)
                && let Some(def) = self.index.definition(module, type_sym)
            {
                return Some((def, module));
            }
        }
        None
    }

    pub(super) fn check_all_event_limits(&mut self) {
        let Some((target_def, runner_mod)) = self.find_event_limits() else {
            return;
        };
        let runner_pkg = self.index.module_package(runner_mod);
        for m in self.library_modules..self.modules.len() {
            // Runner itself uses a zero budget to represent an entry that cannot emit.
            if self.index.module_package(self.modules[m].id) == runner_pkg {
                continue;
            }
            for i in 0..self.modules[m].syntax.items().len() {
                let at = ItemRef {
                    module: m as u32,
                    item: i as u32,
                };
                let item = self.item(at);
                if item.range.has_errors || item.tree.node(item.root).kind == NodeKind::Constant {
                    continue;
                }
                let mut calls = Vec::new();
                for n in item.range.nodes.clone() {
                    let n = NodeId(n);
                    if item.tree.node(n).kind == NodeKind::Call {
                        let children = item.tree.children(n);
                        if let Some(&head) = children.first()
                            && self.target(at, head) == Some(&Target::Definition(target_def))
                        {
                            calls.push(n);
                        }
                    }
                }
                for call in calls {
                    self.check_event_limit_call(at, call, runner_mod);
                }
            }
        }
    }

    pub(super) fn event_limits_module(&self, at: ItemRef, d: DeclId) -> Option<ModuleId> {
        let decl = &self.decls[d.index()];
        let path = &decl.path.0;
        if path.name != "EventLimits"
            || path.modules != ["runner"]
            || !path
                .package
                .is_toolchain_runner(self.index.supplied_by_toolchain(&path.package))
        {
            return None;
        }
        let caller = self.modules[at.module as usize].id;
        // Runner itself uses a zero budget to represent an entry that cannot emit.
        if self.index.module_path(caller).package == path.package {
            return None;
        }
        self.index.module(&ModulePath {
            package: path.package.clone(),
            modules: path.modules.clone(),
        })
    }

    pub(super) fn event_limit_refusal(
        &mut self,
        runner: ModuleId,
        at: ItemRef,
        node: NodeId,
        field: &str,
        value: ConstValue,
    ) -> Option<Refusal> {
        let name = match field {
            "count" => "EVENT_COUNT_MAX",
            "byte_count" => "EVENT_BYTES_MAX",
            _ => return None,
        };
        let id = self
            .index
            .definition(runner, self.index.symbols.find(name)?)?;
        let ConstData::Bits(max) = self.length_constant(id).ok()?.data else {
            return None;
        };
        let ConstData::Bits(value) = value.data else {
            return None;
        };
        (!(1..=max).contains(&value)).then(|| {
            refusal(
                "PACK-17",
                self.site(at, node),
                format!("EventLimits.{field} is {value}, allowed range is 1..={max}"),
            )
        })
    }

    pub(super) fn check_event_limit_call(&mut self, at: ItemRef, call: NodeId, runner: ModuleId) {
        let item = self.item(at);
        let [_, args @ ..] = item.tree.children(call) else {
            return;
        };
        let args = args.to_vec();
        for arg in args {
            let item = self.item(at);
            let node = item.tree.node(arg);
            if node.kind != NodeKind::LabelledArgument {
                continue;
            }
            let field = item.tree.token_text(item.text, node.token.unwrap());
            let ty = match field {
                "count" => scalar(Scalar::U32),
                "byte_count" => scalar(Scalar::U64),
                _ => continue,
            };
            let value_node = item.tree.children(arg)[0];
            let Some(values) = self.trial_constant(at, value_node, Some(ty)) else {
                continue;
            };
            if let Some(problem) = values
                .into_iter()
                .find_map(|value| self.event_limit_refusal(runner, at, value_node, field, value))
            {
                self.refusals.push(problem);
            }
        }
    }
}
