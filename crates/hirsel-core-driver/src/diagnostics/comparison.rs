//! Project stable, item-relative comparison evidence into this request.
use super::*;
use hirsel_core_resolve::comparison::{ComparisonSite, Component, Constraint, Difference, Operand};
use hirsel_core_syntax::{Item, NodeKind};
use hirsel_envelope::{
    Call, Comparison, ComparisonKind, ComparisonOrigin, ComparisonPath, ComparisonSide, OriginKind,
    SiteRef,
};

fn component(step: &Component) -> ComparisonPath {
    match step {
        Component::Parameter(i) => ComparisonPath::Parameter { index: *i },
        Component::Result => ComparisonPath::Result,
        Component::Argument(name, i) => ComparisonPath::Argument {
            name: name.clone(),
            index: *i,
        },
        Component::TupleField(i) => ComparisonPath::TupleField { index: *i },
        Component::ArrayElement => ComparisonPath::ArrayElement,
        Component::View => ComparisonPath::View,
        Component::Anchor => ComparisonPath::Anchor,
        Component::Anchored => ComparisonPath::Anchored,
        Component::Ownership => ComparisonPath::Ownership,
        Component::Effect => ComparisonPath::Effect,
    }
}

/// Follow syntax, never a cached offset in a different declaration. A type
/// alias can hide the rest of the path. Keep the last written component.
fn header_span(item: Item<'_>, steps: &[Component]) -> Option<Span> {
    let tree = item.tree;
    let mut node = item.root;
    for step in steps {
        let kids = tree.children(node);
        let child = |kind| kids.iter().copied().find(|&n| tree.node(n).kind == kind);
        let next = match step {
            Component::Parameter(i) => child(NodeKind::Parameters)
                .and_then(|list| tree.children(list).get(*i as usize))
                .and_then(|&p| tree.children(p).first())
                .copied(),
            Component::Result => {
                child(NodeKind::ResultType).and_then(|r| tree.children(r).first().copied())
            }
            Component::Argument(_, i) if tree.node(node).kind == NodeKind::TypeArguments => {
                kids.get(*i as usize + 1).copied()
            }
            Component::TupleField(i) if tree.node(node).kind == NodeKind::TupleType => {
                kids.get(*i as usize).copied()
            }
            Component::View | Component::ArrayElement
                if tree.node(node).kind == NodeKind::TypeArguments =>
            {
                kids.get(1).copied()
            }
            Component::Effect => child(NodeKind::Waits).or_else(|| child(NodeKind::Noalloc)),
            _ => None,
        };
        let Some(next) = next else { break };
        node = next;
    }
    (node != item.root).then(|| tree.node(node).origin.span)
}

impl CheckProduct {
    fn comparison_site(&self, primary: Site, anchor: &ComparisonSite) -> io::Result<Site> {
        match anchor {
            ComparisonSite::Local(span) => Ok(Site {
                span: *span,
                ..primary
            }),
            ComparisonSite::Header(path, steps) => {
                let mut site = self
                    .headers
                    .get(path)
                    .ok_or_else(|| io::Error::other(format!("missing comparison header {path}")))?
                    .site;
                if !steps.is_empty()
                    && let Some(source) = site.source
                {
                    let file = if let Some(file) = self.files.iter().find(|f| f.file == source) {
                        file.clone()
                    } else if let Some(image) = &self.image {
                        image.declaration_file(source)?
                    } else {
                        return Err(io::Error::other("missing comparison source"));
                    };
                    if let Some(span) = header_span(file.syntax.item(site.item as usize), steps) {
                        site.span = span;
                    }
                }
                Ok(site)
            }
        }
    }

    /// Keep source identities until projection so two packages may both
    /// contain a file with the same manifest-relative name.
    pub fn diagnostic_sites(
        &self,
        r: &Refusal,
    ) -> io::Result<(
        Vec<(Site, SecondaryRole, Option<String>)>,
        Option<Box<Comparison>>,
    )> {
        let mut related = Vec::new();
        if let Some(lookup) = r.unresolved.as_deref()
            && matches!(&lookup.scope, hirsel_core_resolve::NameScope::ModuleMember { module, namespace: Namespace::Value, .. } if module.package != self.index.module_path(r.primary.module).package)
        {
            hirsel_core_ids::published::catch_io(|| self.name_candidates(r, lookup, &mut related))?;
        }
        self.project_sites(r, related)
    }

    pub(super) fn project_sites(
        &self,
        r: &Refusal,
        related: Vec<(Site, SecondaryRole, Option<String>)>,
    ) -> io::Result<(
        Vec<(Site, SecondaryRole, Option<String>)>,
        Option<Box<Comparison>>,
    )> {
        hirsel_core_ids::published::catch_io(|| {
            let callee = r.callee.as_deref().and_then(|c| {
                self.headers
                    .get(&c.path)
                    .map(|h| (h.callee_site(c.formal), c))
            });
            let mut sites = Vec::new();
            for c in &r.causal {
                let label = callee
                    .filter(|(site, _)| c.role == CausalRole::DeclaredHere && c.site == *site)
                    .map(|(_, c)| c.signature.clone());
                if !sites
                    .iter()
                    .any(|(s, role, _)| *s == c.site && *role == causal_to_secondary(c.role))
                {
                    sites.push((c.site, causal_to_secondary(c.role), label));
                }
            }
            for entry in related {
                if !sites.iter().any(|(s, ..)| *s == entry.0) {
                    sites.push(entry);
                }
            }
            let Some(e) = r.comparison.as_deref() else {
                return Ok((sites, None));
            };
            let mut reference = |site: Site, role: SecondaryRole, label: String| {
                if r.primary == site {
                    return SiteRef::Primary(true);
                }
                if let Some(index) = sites.iter().position(|(s, ..)| *s == site) {
                    if sites[index].2.is_none() {
                        sites[index].2 = Some(label);
                    }
                    return SiteRef::Secondary(index);
                }
                let index = sites.len();
                sites.push((site, role, Some(label)));
                SiteRef::Secondary(index)
            };
            let mut side = |operand: &Operand, role| -> io::Result<ComparisonSide> {
                let site = operand
                    .site
                    .as_ref()
                    .map(|anchor| self.comparison_site(r.primary, anchor))
                    .transpose()?
                    .map(|site| reference(site, role, operand.label.clone()));
                Ok(ComparisonSide {
                    value: operand.value.clone(),
                    path: operand.path.iter().map(component).collect(),
                    site,
                })
            };
            let provided = side(&e.provided, SecondaryRole::ConflictsHere)?;
            let expected = side(&e.expected, SecondaryRole::DeclaredHere)?;
            let definition = e.definition.as_ref().map(ToString::to_string);
            let name = definition.as_deref().unwrap_or("callable");
            let label = match &e.formal {
                Some(formal) => format!("{name} requires {} for {formal}", expected.value),
                None => format!("call to {name}"),
            };
            let site = reference(
                Site {
                    span: e.call,
                    ..r.primary
                },
                SecondaryRole::DerivedHere,
                label,
            );
            let origin = ComparisonOrigin {
                kind: match e.origin {
                    Constraint::ExplicitTypeArgument => OriginKind::ExplicitTypeArgument,
                    Constraint::ExpectedResult => OriginKind::ExpectedResult,
                    Constraint::DeclaredParameter => OriginKind::DeclaredParameter,
                    Constraint::Argument => OriginKind::Argument,
                    Constraint::WithinArgument => OriginKind::WithinArgument,
                    Constraint::Unknown => OriginKind::Unknown,
                },
                definition: e.generic.and(definition.clone()),
                call: e.generic.map(|_| site),
                formal: e.generic,
                other: e.other,
                site: expected.site,
            };
            let comparison = Comparison {
                kind: match e.kind {
                    Difference::Arity => ComparisonKind::Arity,
                    Difference::ParameterMode => ComparisonKind::ParameterMode,
                    Difference::Effect => ComparisonKind::Effect,
                    Difference::CallableKind => ComparisonKind::CallableKind,
                    Difference::Type => ComparisonKind::Type,
                    Difference::RepeatedParameter => ComparisonKind::RepeatedParameter,
                    Difference::Bound => ComparisonKind::Bound,
                    Difference::Unresolved => ComparisonKind::Unresolved,
                },
                call: Call {
                    definition,
                    site,
                    ordinal: e.ordinal,
                    formal: e.formal.clone(),
                    producer: e.producer.as_ref().map(ToString::to_string),
                },
                provided,
                expected,
                origin,
                partial: e.partial,
            };
            if !comparison.valid_sites(true, sites.len()) {
                return Err(io::Error::other("invalid comparison reference"));
            }
            Ok((sites, Some(Box::new(comparison))))
        })
    }
}
