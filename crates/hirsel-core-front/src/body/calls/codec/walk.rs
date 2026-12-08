//! An authored encoder borrows its inputs and emits fields. Check its own body
//! against resolved headers. A helper using the same sink obeys the same rule.
use super::*;

fn std_item(path: &DefPath, module: &str, name: &str) -> bool {
    path.package_is("std", "1") && path.0.modules == [module] && path.0.name == name
}

impl Cx<'_, '_, '_> {
    fn is_output(&self, d: DeclId) -> bool {
        let path = &self.p.decls[d.index()].path;
        std_item(path, "codec_sink", "Sink") || std_item(path, "key_sink", "Sink")
    }

    fn has_codec_sink(&self, f: &FnDecl) -> bool {
        f.params.iter().any(|p| {
            matches!(self.t.kind(p.ty), TyKind::Adt(d, _)
                if self.is_output(*d))
        })
    }

    pub(in crate::body) fn check_codec_walk(&mut self, body: NodeId) -> bool {
        if self.fd.codec_value {
            return self.check_codec_scalar(body);
        }
        let path = &self.fd.path;
        if path.0.name.contains('$')
            || !self.has_codec_sink(&self.fd)
            || path.package_is("std", "1")
                && matches!(path.0.modules.as_slice(), [m] if m == "codec" || m == "codec_sink" || m == "key_sink")
        {
            return true;
        }
        let [inputs @ .., sink] = self.fd.params.as_slice() else {
            unreachable!("codec walk admission requires a sink parameter")
        };
        let signature = inputs.iter().all(|p| p.mode == Mode::View)
            && sink.mode == Mode::View
            && matches!(self.t.kind(sink.ty), TyKind::Adt(d, _) if self.is_output(*d))
            && (self.fd.result == UNIT
                || matches!(self.t.kind(self.fd.result), TyKind::Adt(d, xs)
                if self.p.decls[d.index()].path.is_core("core.Result")
                    && matches!(xs.as_slice(), [ok, err] if *ok == UNIT && matches!(self.t.kind(*err),
                        TyKind::Adt(e, _) if std_item(&self.p.decls[e.index()].path, "codec", "EncodeError")))));
        if !signature {
            self.refuse("SEM-10", self.header, "a codec walk borrows its inputs and takes a final Sink, returning Result[(), codec.EncodeError]");
            return false;
        }
        if let Err(n) = self.walk_statement(body, true) {
            self.refuse(
                "SEM-10",
                n,
                "a codec walk may inspect fields, refuse a value, or append through its sink",
            );
            return false;
        }
        true
    }

    fn walk_statement(&self, n: NodeId, tail: bool) -> Result<(), NodeId> {
        let c = self.kids(n);
        match self.kind(n) {
            NodeKind::Block => {
                for (i, &stmt) in c.iter().enumerate() {
                    self.walk_statement(stmt, tail && i + 1 == c.len())?;
                }
            }
            NodeKind::ExpressionStatement | NodeKind::Group | NodeKind::Try => {
                self.walk_statement(c[0], tail)?
            }
            NodeKind::Return => self.walk_statement(*c.first().ok_or(n)?, true)?,
            NodeKind::If => {
                let test = c[0];
                if self.kind(test) != NodeKind::Binary
                    || !matches!(self.token_text(test), "==" | "!=" | "<" | "<=" | ">" | ">=")
                    || !self.walk_field(self.kids(test)[0])
                    || self.kind(self.kids(test)[1]) != NodeKind::Literal
                {
                    return Err(test);
                }
                for &branch in &c[1..] {
                    self.walk_statement(branch, tail)?;
                }
            }
            NodeKind::Match if self.walk_field(c[0]) => {
                for &arm in &c[1..] {
                    let [pattern, expr] = self.kids(arm) else {
                        return Err(arm);
                    };
                    if !self.walk_pattern(*pattern) {
                        return Err(*pattern);
                    }
                    self.walk_statement(*expr, tail)?;
                }
            }
            NodeKind::Call => {
                let callee = c[0];
                if tail && self.walk_outcome(n) {
                    return Ok(());
                }
                let f = &self.p.fns[self.named_callee(callee).ok_or(callee)?];
                let path = &f.path;
                let emit = path.package_is("std", "1")
                    && ((path.0.modules == ["codec_sink"] || path.0.modules == ["key_sink"])
                        && (path.0.name.starts_with("write_") || path.0.name == "unit")
                        || path.0.modules == ["codec"] && path.0.name.starts_with("emit_"));
                let trusted = path.package_is("std", "1")
                    && matches!(path.0.modules.as_slice(), [m] if m == "codec" || m == "codec_sink" || m == "key_sink");
                if !emit && (trusted || !self.has_codec_sink(f)) {
                    return Err(callee);
                }
                let (last, fields) = c[1..].split_last().ok_or(n)?;
                if !self.walk_field(*last) {
                    return Err(*last);
                }
                for &field in fields {
                    self.walk_argument(field)?;
                }
            }
            _ => return Err(n),
        }
        Ok(())
    }

    fn walk_field(&self, mut n: NodeId) -> bool {
        while self.kind(n) == NodeKind::Projection {
            n = self.kids(n)[0];
        }
        self.kind(n) == NodeKind::Path
            && matches!(self.p.target(self.at, n), Some(Target::Binder(_)))
    }

    fn walk_pattern(&self, n: NodeId) -> bool {
        let fields = match self.kind(n) {
            NodeKind::ConstructorPattern => &self.kids(n)[1..],
            NodeKind::BindPattern
            | NodeKind::Wildcard
            | NodeKind::PatternField
            | NodeKind::TuplePattern
            | NodeKind::LiteralPattern
            | NodeKind::RestPattern => self.kids(n),
            _ => return false,
        };
        fields.iter().all(|&p| self.walk_pattern(p))
    }

    fn walk_outcome(&self, n: NodeId) -> bool {
        let [callee, payload] = self.kids(n) else {
            return false;
        };
        let constructor = |n, name| matches!(self.p.target(self.at, n), Some(Target::ContextualConstructor { name: symbol, .. }) if self.p.index.symbols.text(*symbol) == name);
        if constructor(*callee, "Ok") {
            return self.kind(*payload) == NodeKind::Unit;
        }
        if !constructor(*callee, "Error") || self.kind(*payload) != NodeKind::Call {
            return false;
        }
        matches!(self.kids(*payload), [overflow, count] if constructor(*overflow, "CountOverflow")
            && (self.walk_field(*count) || self.kind(*count) == NodeKind::Literal))
    }

    fn walk_argument(&self, n: NodeId) -> Result<(), NodeId> {
        if self.walk_field(n)
            || self.codec_constant(n)
            || matches!(self.kind(n), NodeKind::Literal | NodeKind::Unit)
        {
            return Ok(());
        }
        if self.kind(n) == NodeKind::Call {
            let c = self.kids(n);
            if let Some(f) = self.named_callee(c[0]) {
                let p = &self.p.fns[f].path;
                if self.p.fns[f].codec_value || self.is_codec_projection(f) {
                    for &arg in &c[1..] {
                        self.walk_argument(arg)?;
                    }
                    return Ok(());
                }
                if p.is_core("code.describe") {
                    return Ok(());
                } // Only names a function.
                if p.package_is("std", "1") && p.0.modules == ["codec"] {
                    if (p.0.name == "of"
                        || p.0.name.starts_with("of_")
                        || p.0.name == "key_of"
                        || ordered_codec::is_builtin_maker(&p.0.name))
                        && c.len() == 1
                    {
                        return Ok(());
                    }
                    if p.0.name == "make" {
                        for &arg in &c[1..] {
                            self.walk_argument(arg)?;
                        }
                        return Ok(());
                    }
                }
            }
        }
        Err(n)
    }
}
