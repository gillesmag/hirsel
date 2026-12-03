//! Source facts consumed while determining a flow body's PROG-9 reach.
use super::*;
use crate::decls::{H_CAPABILITY, H_RESOURCE, holds_components};
use hirsel_core_resolve::Site;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Facts {
    pub waits: bool,
    pub stages: Vec<(Site, hirsel_core_ir::RevisionRoot)>,
    pub violations: Vec<Violation>,
    /// The first operation of a body without `noalloc` that may admit (LANG-8).
    pub admits: Option<Admit>,
    /// A `noalloc` body's refused calls of functions of its own package, each at its
    /// refusal's site: the driver adds the callee's reach to that diagnostic.
    pub noalloc_calls: Vec<(Site, DefPath)>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Admit {
    pub at: Site,
    /// `what` names a called function; otherwise it is the operation as a verb phrase.
    pub call: bool,
    pub what: String,
    /// The called function, when its body is in the same package.
    pub through: Option<DefPath>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Violation {
    pub at: u32,
    /// The type parameters whose arguments make it a violation; empty when it always is.
    pub when: crate::ParamSet,
    pub message: String,
}

impl Cx<'_, '_, '_> {
    fn add_flow_violation(
        &mut self,
        n: NodeId,
        when: crate::ParamSet,
        message: impl FnOnce(&Self) -> String,
    ) {
        let at = self.span(n).start;
        // Keep the earliest witness for a fixed violation or a set of parameters.
        let violations = &self.out.flow.violations;
        let found = violations.iter().position(|v| v.when == when);
        if found.is_some_and(|i| violations[i].at <= at) {
            return;
        }
        let violation = Violation {
            at,
            when,
            message: message(self),
        };
        if let Some(i) = found {
            self.out.flow.violations[i] = violation;
        } else {
            self.out.flow.violations.push(violation);
        }
    }

    #[inline(always)]
    pub(super) fn flow_expression(&mut self, n: NodeId, ty: TyId) {
        if ty <= HOLE {
            return;
        }
        let i = ty.0 as usize;
        if let Some(shared) = self.shared_flow_holds.get(i)
            && let Some((holds, params)) = shared.get()
        {
            if holds & (H_RESOURCE | H_CAPABILITY) == 0 && params.is_empty() {
                return;
            }
        }
        self.flow_expression_slow(n, ty);
    }

    #[cold]
    #[inline(never)]
    fn flow_expression_slow(&mut self, n: NodeId, ty: TyId) {
        let i = ty.0 as usize;
        let facts = || holds_components(&self.p.decls, &self.t, ty);
        let (holds, parameters) = if let Some(shared) = self.shared_flow_holds.get(i) {
            let entry = shared.get_or_init(facts);
            if entry.0 & (H_RESOURCE | H_CAPABILITY) == 0 && entry.1.is_empty() {
                return;
            }
            entry.clone()
        } else {
            let i = i - self.shared_flow_holds.len();
            if i >= self.local_flow_holds.len() {
                self.local_flow_holds.resize(i + 1, None);
            }
            let entry = self.local_flow_holds[i].get_or_insert_with(facts);
            if entry.0 & (H_RESOURCE | H_CAPABILITY) == 0 && entry.1.is_empty() {
                return;
            }
            entry.clone()
        };
        let holds = holds & (H_RESOURCE | H_CAPABILITY);
        if holds != 0 || !parameters.is_empty() {
            let when = if holds != 0 {
                crate::ParamSet::default()
            } else {
                parameters
            };
            self.add_flow_violation(n, when, |cx| {
                let shown = cx.shown(ty);
                let name = &cx.fd.path;
                format!(
                    "an expression in `{name}` has type `{shown}` holding a resource or capability"
                )
            });
        }
    }

    pub(super) fn flow_callable(&mut self, n: NodeId) {
        self.add_flow_violation(n, crate::ParamSet::default(), |cx| {
            format!("a call in `{}` goes through a callable value", cx.fd.path)
        });
    }

    pub(super) fn flow_waits(&mut self, n: NodeId) {
        self.add_flow_violation(n, crate::ParamSet::default(), |cx| {
            format!("a closure written in `{}` is declared `waits`", cx.fd.path)
        });
    }

    pub(super) fn flow_stage(&mut self, argument: NodeId, value: Option<ValueId>) {
        let function = value
            .and_then(|v| self.static_fns.get(&v))
            .map(|&(f, ..)| f);
        if let Some(function) = function {
            self.out.flow.stages.push((
                self.p.site(self.at, argument),
                self.e.module.revision_root(function),
            ));
        } else if !self.broken {
            self.refuse(
                "CONC-14",
                argument,
                "the stage body's static reach cannot be closed",
            );
        }
    }
}
