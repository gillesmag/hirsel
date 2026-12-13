use super::*;

pub(super) struct File<'a> {
    pub(super) syntax: &'a SyntaxFile,
}
impl<'a> File<'a> {
    fn text(&self, item: &Item<'a>, n: NodeId) -> &'a str {
        let span = self.syntax.tree.node(n).origin.span;
        let base = item.file_offset as usize;
        &self.syntax.source[base + span.start as usize..base + span.end as usize]
    }
    fn name(&self, n: NodeId) -> &'a str {
        let token = self.syntax.tree.node(n).token.expect("a named node");
        self.syntax.tree.token_text(&self.syntax.source, token)
    }
    fn kind(&self, n: NodeId) -> NodeKind {
        self.syntax.tree.node(n).kind
    }
    fn children(&self, n: NodeId) -> &'a [NodeId] {
        self.syntax.tree.children(n)
    }
    fn ty(&self, item: &Item<'a>, n: NodeId) -> Ty<'a> {
        let c = self.children(n);
        match self.kind(n) {
            NodeKind::UnitType => Ty::Scalar("unit", 0),
            NodeKind::GroupType => self.ty(item, c[0]),
            NodeKind::TypePath => match self.text(item, n) {
                "bool" => Ty::Scalar("bool", 1),
                "char" => Ty::Scalar("char", 4),
                "u8" => Ty::Scalar("u8", 1),
                "u16" => Ty::Scalar("u16", 2),
                "u32" => Ty::Scalar("u32", 4),
                "u64" => Ty::Scalar("u64", 8),
                "i8" => Ty::Scalar("i8", 1),
                "i16" => Ty::Scalar("i16", 2),
                "i32" => Ty::Scalar("i32", 4),
                "i64" => Ty::Scalar("i64", 8),
                "f32" => Ty::Scalar("f32", 4),
                "f64" => Ty::Scalar("f64", 8),
                "String" => Ty::Scalar("string", 4),
                "Bytes" => Ty::List("u8", self.text(item, n), None),
                other => Ty::With(other),
            },
            NodeKind::TypeArguments => {
                let arg = |i: usize| self.text(item, c[i]);
                match (self.text(item, c[0]), c.len()) {
                    ("List", 2) => {
                        let option = match self.ty(item, c[1]) {
                            Ty::Option(payload) => Some(payload),
                            _ => None,
                        };
                        Ty::List(arg(1), arg(1), option)
                    }
                    ("Option", 2) => Ty::Option(arg(1)),
                    ("Map", 3) => Ty::Map(arg(1), arg(2)),
                    ("Result", 3) => Ty::Result(arg(1), arg(2)),
                    _ => Ty::With(self.text(item, n)),
                }
            }
            _ => Ty::With(self.text(item, n)),
        }
    }
    fn mentions(&self, item: &Item<'a>, n: NodeId, into: &mut BTreeSet<&'a str>) {
        if self.kind(n) == NodeKind::TypePath {
            into.insert(self.text(item, n));
        }
        for &c in self.children(n) {
            self.mentions(item, c, into);
        }
    }
    pub(super) fn decl(&self, item: &Item<'a>) -> Option<Decl<'a>> {
        let root = item.root;
        if !matches!(self.kind(root), NodeKind::TypeDecl) {
            return None;
        }
        let children = self.children(root);
        let bounds = children
            .iter()
            .rev()
            .copied()
            .find(|&c| self.kind(c) == NodeKind::Bounds)?;
        if !self
            .children(bounds)
            .iter()
            .any(|&b| self.name(b) == "codec")
        {
            return None;
        }
        let mut generics = vec![];
        let mut body = None;
        let mut via = None;
        let mut was = vec![];
        let mut json_untagged = false;
        let names = |n: NodeId| {
            let mut names: Vec<_> = self
                .children(n)
                .iter()
                .filter(|&&w| self.kind(w) == NodeKind::Was)
                .map(|&w| self.name(w))
                .collect();
            names.sort_unstable();
            names
        };
        let external_name = |n: NodeId| {
            self.children(n)
                .iter()
                .find(|&&child| self.kind(child) == NodeKind::WireName)
                .map(|&child| self.name(child))
        };
        let mut mentions = BTreeSet::new();
        let mut wire = BTreeSet::new();
        for &c in children {
            match self.kind(c) {
                NodeKind::Generics => {
                    for &g in self.children(c) {
                        if self.kind(g) != NodeKind::Generic {
                            return None; // a region parameter: no codec type has one
                        }
                        let bounds = self.children(g).first().map(|&b| self.text(item, b));
                        generics.push((self.name(g), bounds));
                    }
                }
                NodeKind::Was => was.push(self.syntax.tree.was_path(&self.syntax.source, c)),
                NodeKind::CodecVia => {
                    let v = self.children(c);
                    self.mentions(item, v[0], &mut wire);
                    via = Some(Via {
                        wire: self.text(item, v[0]),
                        to: self.name(v[1]),
                        from: self.name(v[2]),
                    });
                }
                NodeKind::JsonUntagged => json_untagged = true,
                NodeKind::Fields => {
                    let entries = self.children(c).iter().map(|&f| {
                        let fc = self.children(f);
                        let external = external_name(f);
                        let fc = &fc[usize::from(external.is_some())..];
                        if self.kind(f) != NodeKind::RemovedField {
                            self.mentions(item, fc[0], &mut mentions);
                        }
                        Entry {
                            name: self.name(f),
                            source: self.text(item, f),
                            text: self.text(item, fc[0]),
                            ty: self.ty(item, fc[0]),
                            default: fc[1..]
                                .iter()
                                .find(|&&d| self.kind(d) != NodeKind::Was)
                                .map(|&d| self.text(item, d)),
                            removed: self.kind(f) == NodeKind::RemovedField,
                            was: names(f),
                            wire: external,
                        }
                    });
                    body = Some(Body::Record(entries.collect()));
                }
                NodeKind::Variants => {
                    let variants = self.children(c).iter().map(|&v| Variant {
                        name: self.name(v),
                        source: self.text(item, v),
                        payload: self
                            .children(v)
                            .iter()
                            .filter(|&&p| self.kind(p) == NodeKind::Payload)
                            .map(|&p| {
                                let t = self.children(p)[0];
                                if self.kind(v) != NodeKind::RemovedVariant {
                                    self.mentions(item, t, &mut mentions);
                                }
                                Payload {
                                    label: self.syntax.tree.node(p).token.map(|_| self.name(p)),
                                    source: self.text(item, p),
                                    text: self.text(item, t),
                                    ty: self.ty(item, t),
                                }
                            })
                            .collect(),
                        removed: self.kind(v) == NodeKind::RemovedVariant,
                        was: names(v),
                        wire: external_name(v),
                    });
                    body = Some(Body::Sum(variants.collect()));
                }
                _ => {}
            }
        }
        if via.is_some() {
            mentions = wire;
        }
        for (g, _) in &generics {
            mentions.remove(g);
        }
        was.sort_unstable();
        Some(Decl {
            name: self.name(root),
            generics,
            body: body?,
            via,
            was,
            json_untagged,
            mentions,
        })
    }
}
