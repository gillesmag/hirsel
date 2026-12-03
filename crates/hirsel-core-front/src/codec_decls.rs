//! SEM-10 declaration checks. Schema history never participates in value layout.
use crate::*;
use hirsel_core_resolve::{Site, Target};
use hirsel_core_syntax::{NodeId, NodeKind};

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct CodecDecl {
    pub via: Option<CodecVia>,
    pub removed: Vec<RemovedDecl>,
    pub defaulted_fields: bool,
    /// A field or variant of the declaration carries a `was` alias.
    pub renamed: bool,
    /// The stored definition paths the declaration's `was` names, in source order.
    pub was: Vec<String>,
    /// Parameters conditioning codec, including removed types or the via representation.
    pub params: Vec<u32>,
    /// The derived maker `D$codec` (EXPANSION section 0), the function `codec.of`
    /// resolves to at this type; None while the derive skips the type.
    #[serde(with = "hirsel_core_ids::relocate::function::option")]
    pub maker: Option<u32>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct CodecVia {
    /// Checked conversion names, retained with an installed type's declaration.
    pub conversions: Option<[DefPath; 2]>,
    pub ty: TyId,
    pub node: NodeId,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RemovedDecl {
    pub name: String,
    pub position: u32,
    pub variant: bool,
    pub fields: Vec<FieldDecl>,
    pub site: Site,
}
/// The definition path SEM-10 stores for a declaration: its package name, module
/// components and name.
fn stored_path(decl: &TypeDecl) -> String {
    let path = &decl.path.0;
    let mut out = path.package.name.clone();
    for part in path.modules.iter().chain([&path.name]) {
        out.push('.');
        out.push_str(part);
    }
    out
}
impl TypeDecl {
    /// SEM-10 wire tags count removed variants; runtime tags count only live cases.
    pub fn wire_position(&self, live_case: usize) -> u32 {
        let mut position = live_case as u32;
        if let Some(codec) = self.codec() {
            for removed in &codec.removed {
                if removed.variant && removed.position <= position {
                    position += 1;
                }
            }
        }
        position
    }
}
impl Program<'_> {
    pub(crate) fn codec_via(
        &self,
        at: ItemRef,
        node: NodeId,
        ty: TyId,
        children: &[NodeId],
    ) -> CodecVia {
        let conversion = |n| match self.target(at, n) {
            Some(Target::Definition(id)) => Some(self.index.definition_path(*id)),
            _ => None,
        };
        let conversions = conversion(children[1])
            .zip(conversion(children[2]))
            .map(|(to, from)| [to, from]);
        CodecVia {
            node,
            ty,
            conversions,
        }
    }

    /// Binds each codec declaration of this program to its derived maker, the function
    /// `<Name>$codec` the syntax derive generated beside it in the same module.
    pub(crate) fn bind_codec_makers(&mut self) {
        let mut makers = rustc_hash::FxHashMap::default();
        for f in self.fns.base_len()..self.fns.len() {
            let path = &self.fns[f].path.0;
            if let Some(owner) = path.name.strip_suffix("$codec") {
                makers.insert((&path.package, &path.modules, owner), f as u32);
            }
        }
        if makers.is_empty() {
            return;
        }
        let mut bound = vec![];
        for d in self.decls.base_len()..self.decls.len() {
            let decl = &self.decls[d];
            if decl.declared & CODEC == 0 {
                continue;
            }
            let path = &decl.path.0;
            if let Some(&f) = makers.get(&(&path.package, &path.modules, path.name.as_str())) {
                bound.push((d, f));
            }
        }
        for (d, f) in bound {
            self.decls[d].codec_mut().maker = Some(f);
        }
    }

    /// Mark generic functions that directly or transitively reference `std.codec.key_of`.
    /// Only callers of such functions install ordered key-codec hooks on demand.
    pub(crate) fn compute_key_of_uses(&mut self) {
        let own_start = self.fns.base_len();
        if own_start == self.fns.len() {
            return;
        }
        let key_of_sym = self.index.symbols.find("key_of");
        let mut work = Vec::new();
        for f in own_start..self.fns.len() {
            if self.fns[f].generics.is_empty() || self.fns[f].body.is_none() {
                continue;
            }
            let at = self.fns[f].at;
            let mut direct = false;
            for u in &self.items[at.module as usize][at.item as usize]
                .resolution
                .names
            {
                let Target::Definition(id) = u.target else {
                    continue;
                };
                let Some(Def::Fn(callee)) = self.by_definition[id.0 as usize] else {
                    continue;
                };
                let callee = callee as usize;
                if key_of_sym.is_some_and(|sym| self.index.get(id).name == sym)
                    && crate::body::ordered_codec::is_key_of(&self.fns[callee].path)
                {
                    direct = true;
                    break;
                }
                if callee < own_start
                    && !self.fns[callee].generics.is_empty()
                    && self.fns[callee].uses_key_of
                {
                    direct = true;
                    break;
                }
            }
            if direct {
                self.fns[f].uses_key_of = true;
                work.push(f);
            }
        }
        if work.is_empty() {
            return;
        }
        let mut callers: rustc_hash::FxHashMap<usize, Vec<usize>> =
            rustc_hash::FxHashMap::default();
        for f in own_start..self.fns.len() {
            if self.fns[f].generics.is_empty() || self.fns[f].body.is_none() {
                continue;
            }
            let at = self.fns[f].at;
            for u in &self.items[at.module as usize][at.item as usize]
                .resolution
                .names
            {
                if let Target::Definition(id) = u.target
                    && let Some(Def::Fn(callee)) = self.by_definition[id.0 as usize]
                {
                    let callee = callee as usize;
                    if callee >= own_start && callee != f && !self.fns[callee].generics.is_empty() {
                        callers.entry(callee).or_default().push(f);
                    }
                }
            }
        }
        while let Some(callee) = work.pop() {
            if let Some(list) = callers.get(&callee) {
                for &caller in list {
                    if !self.fns[caller].uses_key_of {
                        self.fns[caller].uses_key_of = true;
                        work.push(caller);
                    }
                }
            }
        }
    }
    pub(crate) fn check_codec_declarations(&mut self) {
        for d in self.decls.base_len()..self.decls.len() {
            let decl = &self.decls[d];
            let Some(codec) = decl.codec() else { continue };
            let at = decl.at;
            let params: Vec<_> = decl
                .generics
                .iter()
                .map(|g| g.bounds | decl.declared)
                .collect();
            let mut out = vec![];
            if let Some(via) = &codec.via {
                let item = self.item(at);
                let nodes = item.tree.children(via.node);
                if decl.declared & CODEC == 0 {
                    out.push(refusal(
                        "SEM-10",
                        self.site(at, via.node),
                        "via requires a codec declaration",
                    ));
                }
                if has_bounds(&self.decls, &self.types, via.ty, &params) & CODEC == 0 {
                    out.push(refusal(
                        "OWN-4",
                        self.site(at, nodes[0]),
                        "via type R is not codec",
                    ));
                }
                for (part, node) in [("to", nodes[1]), ("from", nodes[2])] {
                    let fd = match self.target(at, node) {
                        Some(Target::Definition(id)) => match self.by_definition[id.0 as usize] {
                            Some(Def::Fn(f)) => Some(&self.fns[f as usize]),
                            _ => None,
                        },
                        _ => None,
                    };
                    let valid = fd.is_some_and(|f| {
                        self.codec_owner_shape(f, d, via.ty, &params, part == "to")
                    });
                    if !valid {
                        out.push(refusal("SEM-10", self.site(at, node), if part == "to" {
                            "via to must name a function in the declaring module with shape fn(x: T) -> View[R] in x"
                        } else {
                            "via from must name a function in the declaring module with shape fn(take R) -> Result[T, E]"
                        }));
                    }
                }
            }
            if codec.renamed || !codec.was.is_empty() {
                self.check_aliases(d, &mut out);
            }
            if !codec.removed.is_empty() {
                let item = self.item(at);
                for &group in item.tree.children(item.root) {
                    if !matches!(
                        item.tree.node(group).kind,
                        NodeKind::Fields | NodeKind::Variants
                    ) {
                        continue;
                    }
                    let mut names = std::collections::HashMap::new();
                    for &node in item.tree.children(group) {
                        let n = item.tree.node(node);
                        let name = item.symbol(n.token.unwrap());
                        let removed =
                            matches!(n.kind, NodeKind::RemovedField | NodeKind::RemovedVariant);
                        if names
                            .insert(name, removed)
                            .is_some_and(|old| old || removed)
                        {
                            out.push(refusal(
                                "SEM-10",
                                self.site(at, node),
                                "a tombstone keeps its name taken",
                            ));
                        }
                    }
                }
                for removed in &codec.removed {
                    if decl.declared & CODEC == 0 || codec.via.is_some() {
                        out.push(refusal(
                            "SEM-10",
                            removed.site,
                            "removed requires a codec declaration without via",
                        ));
                    }
                    for field in &removed.fields {
                        if has_bounds(&self.decls, &self.types, field.ty, &params) & CODEC == 0 {
                            out.push(refusal(
                                "OWN-4",
                                field.site,
                                format!("removed field or payload `{}` is not codec", removed.name),
                            ));
                        }
                    }
                }
            }
            self.refusals.extend(out);
        }
        self.check_shared_paths();
    }

    /// SEM-10: an alias is the name of nothing else in its declaration, and a
    /// definition's former path is not its own.
    fn check_aliases(&self, d: usize, out: &mut Vec<Refusal>) {
        let decl = &self.decls[d];
        let codec = decl.codec().unwrap();
        let at = decl.at;
        let item = self.item(at);
        let own = stored_path(decl);
        let mut paths = std::collections::HashSet::new();
        for &group in item.tree.children(item.root) {
            match item.tree.node(group).kind {
                NodeKind::Was => {
                    let site = self.site(at, group);
                    let old = format!(
                        "{}.{}",
                        decl.path.0.package.name,
                        item.tree.was_path(item.text, group)
                    );
                    if decl.declared & CODEC == 0 {
                        out.push(refusal("SEM-10", site, "was requires a codec declaration"));
                    } else if old == own {
                        out.push(refusal(
                            "SEM-10",
                            site,
                            "a definition's former path is not its own path",
                        ));
                    } else if !paths.insert(old) {
                        out.push(refusal(
                            "SEM-10",
                            site,
                            "a definition names a former path once",
                        ));
                    }
                }
                NodeKind::Fields | NodeKind::Variants => {
                    let entries = item.tree.children(group);
                    let mut names: std::collections::HashSet<_> = entries
                        .iter()
                        .map(|&e| item.symbol(item.tree.node(e).token.unwrap()))
                        .collect();
                    for &entry in entries {
                        for &alias in item.tree.children(entry) {
                            let n = item.tree.node(alias);
                            if n.kind != NodeKind::Was {
                                continue;
                            }
                            let site = self.site(at, alias);
                            if decl.declared & CODEC == 0 || codec.via.is_some() {
                                out.push(refusal(
                                    "SEM-10",
                                    site,
                                    "was requires a codec declaration without via",
                                ));
                            } else if !names.insert(item.symbol(n.token.unwrap())) {
                                out.push(refusal(
                                    "SEM-10",
                                    site,
                                    "an alias is the name of no field, variant, tombstone or other alias of its declaration",
                                ));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// SEM-10: the definitions one codec type writes together have distinct paths,
    /// counting each definition's own path and every path it `was`.
    fn check_shared_paths(&mut self) {
        let aliased = |decl: &TypeDecl| decl.codec().is_some_and(|c| !c.was.is_empty());
        if !self.decls.own_iter().any(|decl| decl.declared & CODEC != 0)
            || !self.decls.iter().any(aliased)
        {
            return;
        }
        let mut out = vec![];
        let mut refused = std::collections::HashSet::new();
        for root in self.decls.base_len()..self.decls.len() {
            if self.decls[root].declared & CODEC == 0 {
                continue;
            }
            let mut seen = std::collections::HashSet::from([root]);
            let mut order = vec![root];
            let mut next = 0;
            while next < order.len() {
                let decl = &self.decls[order[next]];
                next += 1;
                let mut types = vec![];
                match &decl.body {
                    DeclBody::Record(fields) => types.extend(fields.iter().map(|f| f.ty)),
                    DeclBody::Variant(cases) => {
                        types.extend(cases.iter().flat_map(|c| &c.fields).map(|f| f.ty))
                    }
                    DeclBody::Alias(ty) => types.push(*ty),
                }
                if let Some(codec) = decl.codec() {
                    types.extend(codec.removed.iter().flat_map(|r| &r.fields).map(|f| f.ty));
                    types.extend(codec.via.as_ref().map(|v| v.ty));
                }
                while let Some(ty) = types.pop() {
                    match self.types.kind(ty) {
                        TyKind::Adt(id, args) => {
                            types.extend(args);
                            if seen.insert(id.index()) {
                                order.push(id.index());
                            }
                        }
                        TyKind::Tuple(xs) => types.extend(xs),
                        TyKind::Anchored(x, _) | TyKind::View(x) | TyKind::Array(x, _) => {
                            types.push(*x)
                        }
                        _ => {}
                    }
                }
            }
            if !order.iter().any(|&d| aliased(&self.decls[d])) {
                continue;
            }
            let mut paths = std::collections::HashMap::new();
            for &d in &order {
                paths.insert(stored_path(&self.decls[d]), d);
            }
            for &d in &order {
                let decl = &self.decls[d];
                let Some(codec) = decl.codec() else { continue };
                for old in &codec.was {
                    let other = paths.insert(old.clone(), d);
                    if other.is_none_or(|other| other == d) {
                        continue;
                    }
                    // The alias is refused where it is written when this program
                    // declares it, and at the type that brings the two together otherwise.
                    let at = if d >= self.decls.base_len() { d } else { root };
                    if refused.insert((at, old.clone())) {
                        out.push(refusal(
                            "SEM-10",
                            self.decls[at].site,
                            format!(
                                "two definitions written together share the stored path `{old}`"
                            ),
                        ));
                    }
                }
            }
        }
        self.refusals.extend(out);
    }
    fn codec_owner_shape(&self, f: &FnDecl, d: usize, r: TyId, params: &[u16], to: bool) -> bool {
        if f.at.module != self.decls[d].at.module
            || f.waits
            || f.params.len() != 1
            || f.params[0].mode != if to { Mode::View } else { Mode::Take }
            || f.params[0].bytes
            || f.outlives.iter().any(|(a, b)| a != b)
        {
            return false;
        }
        let owner = if to {
            f.params[0].ty
        } else {
            let TyKind::Adt(result, args) = self.types.kind(f.result) else {
                return false;
            };
            if !self.decls[result.index()].structural
                || self.decls[result.index()].path.0.name != "Result"
                || args.len() != 2
            {
                return false;
            }
            args[0]
        };
        let TyKind::Adt(owner, xs) = self.types.kind(owner) else {
            return false;
        };
        if owner.index() != d || xs.len() != params.len() {
            return false;
        }
        // Match the function's binders to the declaration through Self. A spelling
        // or binder order has no meaning; an extra bound or repeated binder does.
        let mut t = Local::new(&self.types);
        let mut arguments = vec![ERROR; f.generics.len()];
        for (i, &x) in xs.iter().enumerate() {
            let (p, region) = match t.kind(x) {
                TyKind::Param(p) => (*p as usize, false),
                TyKind::Region(Root::Generic(p)) => (*p as usize, true),
                _ => return false,
            };
            let Some(generic) = f.generics.get(p) else {
                return false;
            };
            if arguments[p] != ERROR
                || generic.region != region
                || region != self.decls[d].generics[i].region
                || generic.bounds & !params[i] != 0
            {
                return false;
            }
            arguments[p] = t.mk(if region {
                TyKind::Region(Root::Generic(i as u32))
            } else {
                TyKind::Param(i as u32)
            });
        }
        for (i, argument) in arguments.iter_mut().enumerate() {
            if *argument == ERROR {
                // An unused region binder is erased and needs no inference;
                // an unused type binder cannot be chosen by a codec call.
                if !f.generics[i].region {
                    return false;
                }
                *argument = t.mk(TyKind::Region(Root::Generic((params.len() + i) as u32)));
            }
        }
        if to {
            if f.anchors != [0] {
                return false;
            }
            let result = subst(&mut t, f.result, &arguments);
            matches!(t.kind(result), TyKind::View(referent) if *referent == r)
        } else {
            subst(&mut t, f.params[0].ty, &arguments) == r
        }
    }
}

impl Program<'_> {
    /// Shared tuple codec signatures. The name index avoids demand-decoding the
    /// published function prefix just to find the three protocol declarations.
    pub(crate) fn tuple_codec_protocol(&self) -> Option<&TupleCodecProtocol> {
        self.tuple_codec_protocol
            .get_or_init(|| self.codec_protocol("emit_with", "take_with", "schema_of"))
            .as_ref()
    }

    pub(crate) fn ordered_codec_protocol(&self) -> Option<&TupleCodecProtocol> {
        self.ordered_codec_protocol
            .get_or_init(|| self.codec_protocol("emit_key_with", "take_key_with", "schema_key"))
            .as_ref()
    }

    fn codec_protocol(&self, put: &str, take: &str, describe: &str) -> Option<TupleCodecProtocol> {
        let std = |name: &str| {
            self.index
                .packages
                .iter()
                .filter(|p| self.index.symbols.text(p.name) == "std")
                .filter_map(|p| {
                    self.function_id(&DefPath::from(hirsel_core_ids::ItemPath {
                        package: hirsel_core_ids::PackageId {
                            name: "std".into(),
                            version: self.index.symbols.text(p.version).into(),
                        },
                        modules: vec!["codec".into()],
                        name: name.into(),
                    }))
                })
                .min()
        };
        let (take, describe) = (std(take)?, std(describe)?);
        let fd = &self.fns[take];
        Some(TupleCodecProtocol {
            of: fd.path.clone(),
            bytes: fd.params[0].ty,
            output: self.fns[std(put)?].params.get(2)?.ty,
            codec: fd.params[2].ty,
            decoded: fd.result,
            written: self.fns[describe].result,
            schema: self.fns[describe].params[0].ty,
        })
    }
}
