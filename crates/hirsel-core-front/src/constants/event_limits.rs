//! The statically known fields of a toolchain Runner event budget.
use super::*;
use hirsel_core_resolve::{ModuleId, ModulePath, Target};

impl Program<'_> {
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

    pub(super) fn check_event_limit_arguments(&mut self, at: ItemRef, call: NodeId) {
        let item = self.item(at);
        let [head, args @ ..] = item.tree.children(call) else {
            return;
        };
        let Some(Target::Definition(id)) = self.target(at, *head) else {
            return;
        };
        let Some(Def::Type(decl)) = self.by_definition[id.0 as usize] else {
            return;
        };
        let Some(runner) = self.event_limits_module(at, decl) else {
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
