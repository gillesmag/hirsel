//! Ownership resolution for layout recipe errors: nested structural and generic
//! rows (`#N`) are attributed to the innermost enclosing declaration field.

use super::ShapeNames;
use crate::Program;
use crate::decls::{DeclBody, TypeDecl};
use hirsel_core_layout::{Body, LayoutError, Row, TypeRef};
use hirsel_core_resolve::Site;
use std::collections::VecDeque;

struct Owner {
    path: String,
    compact: bool,
    field: Option<String>,
    site: Site,
}

fn decl_for_name<'a>(decls: &'a crate::Rows<TypeDecl>, name: &str) -> Option<&'a TypeDecl> {
    let base = name.strip_prefix("compact ").unwrap_or(name);
    decls.iter().find(|d| d.path.to_string() == base)
}

fn field_site(decl: &TypeDecl, case: Option<usize>, field: &str) -> Site {
    if let (Some(case_index), DeclBody::Variant(cases)) = (case, &decl.body)
        && let Some(found) = cases
            .get(case_index)
            .and_then(|c| c.fields.iter().find(|f| f.name == field))
    {
        return found.site;
    }
    decl.all_fields()
        .find(|f| f.name == field)
        .map_or(decl.site, |f| f.site)
}

fn resolve_owner(
    decls: &crate::Rows<TypeDecl>,
    shapes: &[Row],
    of: &ShapeNames,
    ty_name: &str,
    inner_field: Option<&str>,
) -> Option<Owner> {
    if let Some(decl) = decl_for_name(decls, ty_name) {
        return Some(Owner {
            path: decl.path.to_string(),
            compact: decl.compact.is_some(),
            field: inner_field.map(str::to_owned),
            site: inner_field.map_or(decl.site, |f| field_site(decl, None, f)),
        });
    }
    let start = *of.get(ty_name)?;
    let mut parents: Vec<Vec<(usize, Option<usize>, &str)>> = vec![Vec::new(); shapes.len()];
    struct PushParent<'a, 'b> {
        parents: &'a mut [Vec<(usize, Option<usize>, &'b str)>],
        parent_idx: usize,
        case_idx: Option<usize>,
        field: &'b str,
    }
    impl hirsel_core_layout::RefVisit for PushParent<'_, '_> {
        fn ty(&mut self, child: TypeRef) {
            self.parents[child.index()].push((self.parent_idx, self.case_idx, self.field));
        }
        fn sig(&mut self, _: hirsel_core_layout::SigRef) {}
        fn pointee(&mut self, _: hirsel_core_layout::PtRef) {}
    }
    for (parent_idx, row) in shapes.iter().enumerate() {
        match &row.body {
            Body::Record(fields) => {
                for field in fields {
                    field.ty.for_each_ref(&mut PushParent {
                        parents: &mut parents,
                        parent_idx,
                        case_idx: None,
                        field: field.name.as_str(),
                    });
                }
            }
            Body::Variant(cases) => {
                for (case_idx, case) in cases.iter().enumerate() {
                    for field in &case.fields {
                        field.ty.for_each_ref(&mut PushParent {
                            parents: &mut parents,
                            parent_idx,
                            case_idx: Some(case_idx),
                            field: field.name.as_str(),
                        });
                    }
                }
            }
        }
    }
    let mut visited = vec![false; shapes.len()];
    let mut queue = VecDeque::new();
    visited[start.index()] = true;
    queue.push_back(start.index());
    while let Some(curr) = queue.pop_front() {
        for &(parent_idx, case_idx, edge_field) in &parents[curr] {
            if let Some(decl) = decl_for_name(decls, &shapes[parent_idx].name) {
                return Some(Owner {
                    path: decl.path.to_string(),
                    compact: decl.compact.is_some(),
                    field: Some(edge_field.to_owned()),
                    site: field_site(decl, case_idx, edge_field),
                });
            }
            if !visited[parent_idx] {
                visited[parent_idx] = true;
                queue.push_back(parent_idx);
            }
        }
    }
    None
}

pub(super) fn report_recipe_error(
    p: &mut Program<'_>,
    shapes: &[Row],
    of: &ShapeNames,
    roots: &[(usize, TypeRef)],
    error: LayoutError,
) {
    match error {
        LayoutError::NativeRange { ty, field, bytes } => {
            // PROG-6: past the engine's 64-bit size range is the implementation's
            // resource refusal, at the field that reaches it.
            let (owner, at_field, site) =
                if let Some(owner) = resolve_owner(&p.decls, shapes, of, &ty, Some(&field)) {
                    let at_field = owner.field.unwrap_or(field);
                    (owner.path, at_field, owner.site)
                } else if let Some(&(d, _)) = roots.first() {
                    let decl = &p.decls[d];
                    (decl.path.to_string(), field, decl.site)
                } else {
                    return;
                };
            p.resource_refusals.push(crate::ResourceRefusal {
                site,
                budget: crate::ResourceBudget::new(bytes, u64::MAX, "bytes"),
                message: format!(
                    "the native layout of `{owner}` needs {bytes} bytes at field `{at_field}`, \
                     past the engine's size range of {} bytes",
                    u64::MAX
                ),
            });
        }
        error => {
            let (name, field, why) = match &error {
                LayoutError::Field { ty, field, why } => (ty, Some(field.as_str()), *why),
                LayoutError::LogicalRange { ty, field, .. } => (
                    ty,
                    Some(field.as_str()),
                    "logical size exceeds 2^64 - 1 bytes",
                ),
                LayoutError::Cycle { ty } => (ty, None, "inline containment cycle"),
                LayoutError::TooLarge { ty } => (ty, None, "compact extent exceeds its width"),
                LayoutError::Empty { ty } => (ty, None, "compact encoding has zero size"),
                LayoutError::Carried { ty } => (ty, None, "row carried unlike its body"),
                LayoutError::NativeRange { .. } => unreachable!("matched above"),
            };
            if let Some(owner) = resolve_owner(&p.decls, shapes, of, name, field) {
                if p.refusals.iter().any(|r| r.primary == owner.site) {
                    return;
                }
                let rule = if why.contains("overflow") || why.contains("2^64") {
                    "OWN-2"
                } else if owner.compact {
                    "MEM-9"
                } else if matches!(error, LayoutError::Cycle { .. }) {
                    "OWN-2"
                } else {
                    "OWN-19"
                };
                p.refusals.push(crate::refusal(rule, owner.site, why));
            } else if let Some(&(d, _)) = roots.first() {
                p.gaps.push(crate::Gap::new(
                    p.decls[d].site,
                    "nested layout failure is not diagnosed",
                ));
            }
        }
    }
}
