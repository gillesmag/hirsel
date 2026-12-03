//! Validation hooks (HCFG-VALIDATE-1): the `@validate(function)` attachment of a
//! structural nominal, its checked hook signature and its schema source map.

use super::*;

/// A declaration's validation hook (HCFG-VALIDATE-1).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ValidateHook {
    /// The function named in the declaring module.
    pub name: String,
    /// The attribute, which a refusal of the hook names.
    pub site: Site,
    /// The function's row, once its header is checked against the hook signature.
    #[serde(with = "hirsel_core_ids::relocate::function::option")]
    pub function: Option<u32>,
}
impl TypeDecl {
    /// The checked validation hook's function row.
    pub fn validate_hook(&self) -> Option<&ValidateHook> {
        self.extra.as_ref()?.validate.as_ref()
    }
}

/// The record of a declaration that carries `hook`.
pub(super) fn extra(hook: ValidateHook) -> Box<DeclExtra> {
    Box::new(DeclExtra {
        validate: Some(hook),
        ..DeclExtra::default()
    })
}

impl Program<'_> {
    /// The hook `@validate(function)` names at `attribute` on the declaration
    /// `root`: the attribute's fourth word. Only a type declaration takes one.
    pub(super) fn hook_named(
        &mut self,
        item: hirsel_core_syntax::Item<'_>,
        n: &hirsel_core_syntax::Node,
        root: &hirsel_core_syntax::Node,
        at: ItemRef,
        attribute: NodeId,
    ) -> Option<ValidateHook> {
        let site = self.site(at, attribute);
        if root.kind != NodeKind::TypeDecl {
            let message = "a validation hook attaches to a structural type declaration";
            self.refusals
                .push(refusal("HCFG-VALIDATE-1", site, message));
            return None;
        }
        let name = n
            .origin
            .tokens
            .clone()
            .map(|i| &item.tree.tokens[i as usize])
            .filter(|t| !t.kind.is_trivia())
            .nth(3)?;
        Some(ValidateHook {
            name: item.text[name.span.start as usize..name.span.end as usize].to_owned(),
            site,
            function: None,
        })
    }

    /// HCFG-VALIDATE-1: a hook is a function of the declaring module that reads
    /// the declared type and borrows its `data.Check`, writes no result and
    /// does not wait.
    pub(super) fn check_validation_hooks(&mut self) {
        for d in self.decls.base_len()..self.decls.len() {
            let Some(hook) = self.decls[d].validate_hook().cloned() else {
                continue;
            };
            if self.decls[d].opaque || !self.decls[d].generics.is_empty() {
                let message = if self.decls[d].opaque {
                    "a validation hook attaches to a structural type declaration"
                } else {
                    "a validation hook on a generic declaration is not built"
                };
                self.refusals
                    .push(refusal("HCFG-VALIDATE-1", hook.site, message));
                self.decls[d].extra.as_mut().unwrap().validate = None;
                continue;
            }
            let mut path = self.decls[d].path.clone();
            path.item_mut().name = hook.name.clone();
            let function = match self.def(&path) {
                Some(Def::Fn(f)) => Some(f),
                _ => None,
            };
            let fits = function.is_some_and(|f| {
                let fd = &self.fns[f as usize];
                fd.generics.is_empty()
                    && !fd.waits
                    && fd.result == UNIT
                    && matches!(fd.params.as_slice(), [value, check]
                        if value.mode == Mode::View
                            && check.mode == Mode::Mut
                            && matches!(self.types.kind(value.ty),
                                TyKind::Adt(t, args) if t.index() == d && args.is_empty())
                            && matches!(self.types.kind(check.ty),
                                TyKind::Adt(c, args) if args.as_slice() == [value.ty]
                                    && is_data_check(&self.decls[c.index()].path)))
            });
            // A hook's input is data: a function value in it would run code
            // outside the hook's closed call graph (validation.rs `admit`).
            let holds_function =
                fits && self.holds_function(self.fns[function.unwrap() as usize].params[0].ty);
            let slot = self.decls[d].extra.as_mut().unwrap();
            if fits && !holds_function {
                slot.validate.as_mut().unwrap().function = function;
                continue;
            }
            slot.validate = None;
            let shown = &self.decls[d].path.0.name;
            if holds_function {
                let message = format!(
                    "{shown} holds a function value: a validated type is data, so its hook calls only functions its own code names"
                );
                self.refusals
                    .push(refusal("HCFG-VALIDATE-1", hook.site, message));
                continue;
            }
            let message = format!(
                "`{}` is not a validation hook of {shown}: a hook is `fn(value: {shown}, mut check: data.Check[{shown}])` in the declaring module, with no result and no `waits`",
                hook.name
            );
            self.refusals
                .push(refusal("HCFG-VALIDATE-1", hook.site, message));
        }
    }
}

/// One checked validation hook of a request (HCFG-VALIDATE-1), with the rows
/// of its schema source map: each named site's byte range in its file.
#[derive(Clone, Debug)]
pub struct ValidationHook {
    pub ty: DefPath,
    pub function: DefPath,
    /// The attribute, which a refusal of the hook's code names.
    pub site: Site,
    pub sites: Vec<SourceMapRow>,
}
/// A schema source map row: what the site is, its module and its bytes.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SourceMapRow {
    pub what: String,
    pub module: String,
    pub start: u32,
    pub end: u32,
}

impl Program<'_> {
    /// This request's own validation hooks whose headers were accepted and
    /// whose bodies are checked.
    pub fn validation_hooks(&self) -> Vec<ValidationHook> {
        if self.checked_bodies().is_empty() {
            return Vec::new();
        }
        let mut hooks = Vec::new();
        for d in self.decls.base_len()..self.decls.len() {
            let decl = &self.decls[d];
            let Some(hook) = decl.validate_hook() else {
                continue;
            };
            let Some(f) = hook.function else { continue };
            let fd = &self.fns[f as usize];
            let row = |what: String, at: ItemRef, site: Site, path: &DefPath| {
                let offset = self.item(at).file_offset;
                SourceMapRow {
                    what,
                    module: path.0.modules.join("."),
                    start: offset + site.span.start,
                    end: offset + site.span.end,
                }
            };
            let mut sites = vec![
                row("type".into(), decl.at, decl.site, &decl.path),
                row("rule".into(), decl.at, hook.site, &decl.path),
                row("hook".into(), fd.at, fd.site, &fd.path),
            ];
            match &decl.body {
                DeclBody::Record(fields) => {
                    for f in fields {
                        sites.push(row(
                            format!("field {}", f.name),
                            decl.at,
                            f.site,
                            &decl.path,
                        ));
                    }
                }
                DeclBody::Variant(cases) => {
                    for c in cases {
                        for f in &c.fields {
                            let what = format!("case {} field {}", c.name, f.name);
                            sites.push(row(what, decl.at, f.site, &decl.path));
                        }
                    }
                }
                DeclBody::Alias(_) => {}
            }
            hooks.push(ValidationHook {
                ty: decl.path.clone(),
                function: fd.path.clone(),
                site: hook.site,
                sites,
            });
        }
        hooks
    }
}

/// `std.data.Check`, the scoped issue sink of a validation hook (HCFG-VALIDATE-1).
pub(crate) fn is_data_check(path: &DefPath) -> bool {
    path.package_is("std", "1") && path.0.modules == ["data"] && path.0.name == "Check"
}
