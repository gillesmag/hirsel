use super::*;

/// `own "Pair" { a: u64 }`, `own "u64" value u64 { 0: u64 }`, `own "()" nothing { }`,
/// `resource "Temp" drop f3 grant 64 { .. }`, `own "u64" value u64 held u64 { 0: u64 }`,
/// `compact u32 "Row" { .. }`, `own "Opt" | None { } | Some { v: u64 }`, `own "Row" codec f4 { .. }`.
pub(super) fn shape(s: &Shape) -> String {
    use hirsel_core_layout::{Body as B, Repr, Width};
    let repr = match s.repr {
        Repr::Own => "own".into(),
        Repr::Resource => "resource".into(),
        Repr::Region => "region".into(),
        Repr::Scoped => "scoped".into(),
        Repr::Compact(w) => format!(
            "compact {}",
            match w {
                Width::U16 => "u16",
                Width::U32 => "u32",
                Width::U64 => "u64",
            }
        ),
    };
    let mut out = format!("{repr} {}", quote(&s.name));
    match s.carried {
        Carried::Address => {}
        Carried::Value(t) => out += &format!(" value {}", ty(t)),
        Carried::Nothing => out += " nothing",
    }
    if let Some(f) = s.finalizer {
        out += &format!(" drop f{}", f.0);
    }
    if let Some(f) = s.clone {
        out += &format!(" clone f{}", f.0);
    }
    if let Some(f) = s.codec {
        out += &format!(" codec f{}", f.0);
    }
    if let Some(f) = s.key_codec {
        out += &format!(" key_codec f{}", f.0);
    }
    if s.grant != 0 {
        out += &format!(" grant {}", s.grant);
    }
    if s.send {
        out += " send";
    }
    if let Some(held) = &s.held {
        out += &format!(" held {}", field_ty(held));
    }
    if s.presentation != Default::default() {
        out += &format!(
            " show {} [{}]",
            hint_text(&s.presentation.value),
            list(&s.presentation.fields, hint_text)
        );
    }
    match &s.body {
        B::Record(fs) => out += &format!(" {}", fields(fs)),
        B::Variant(cases) => {
            for c in cases {
                out += &format!(" | {} {}", c.name, fields(&c.fields));
            }
        }
    }
    out
}
fn hint_text(hint: &hirsel_core_layout::show::Hint) -> String {
    use hirsel_core_layout::show::Hint;
    match hint {
        Hint::Layout => "layout".into(),
        Hint::String => "string".into(),
        Hint::Fixed(text) => format!("fixed {}", quote(text)),
        Hint::Element(inner) => format!("element {}", hint_text(inner)),
    }
}
impl Line<'_> {
    pub(super) fn shape(&mut self) -> R<Shape> {
        use hirsel_core_layout::{Body as B, Case, FuncRef, Repr, Width};
        let repr = match self.next()? {
            "own" => Repr::Own,
            "resource" => Repr::Resource,
            "region" => Repr::Region,
            "scoped" => Repr::Scoped,
            "compact" => Repr::Compact(match self.next()? {
                "u16" => Width::U16,
                "u32" => Width::U32,
                "u64" => Width::U64,
                w => return Err(format!("bad compact width `{w}`")),
            }),
            r => return Err(format!("unknown representation `{r}`")),
        };
        let name = self.string()?;
        let carried = if self.eat("value") {
            Carried::Value(self.ty()?)
        } else if self.eat("nothing") {
            Carried::Nothing
        } else {
            Carried::Address
        };
        let finalizer = if self.eat("drop") {
            Some(FuncRef(self.id('f')?))
        } else {
            None
        };
        let clone = if self.eat("clone") {
            Some(FuncRef(self.id('f')?))
        } else {
            None
        };
        let codec = if self.eat("codec") {
            Some(FuncRef(self.id('f')?))
        } else {
            None
        };
        let key_codec = if self.eat("key_codec") {
            Some(FuncRef(self.id('f')?))
        } else {
            None
        };
        let grant = if self.eat("grant") { self.num()? } else { 0 };
        let send = self.eat("send");
        let held = if self.eat("held") {
            Some(self.field_ty()?)
        } else {
            None
        };
        let presentation = if self.eat("show") {
            hirsel_core_layout::show::Presentation {
                value: self.hint()?,
                fields: self.seq("[", "]", Self::hint)?,
            }
        } else {
            Default::default()
        };
        let body = if self.peek() == Some("|") {
            let mut cases = Vec::new();
            while self.eat("|") {
                let name = self.next()?.to_owned();
                cases.push(Case {
                    name,
                    fields: self.fields()?,
                });
            }
            B::Variant(cases)
        } else {
            B::Record(self.fields()?)
        };
        Ok(Shape {
            name,
            presentation,
            repr,
            carried,
            body,
            finalizer,
            clone,
            codec,
            key_codec,
            grant,
            send,
            held,
        })
    }
    fn hint(&mut self) -> R<hirsel_core_layout::show::Hint> {
        use hirsel_core_layout::show::Hint;
        Ok(match self.next()? {
            "layout" => Hint::Layout,
            "string" => Hint::String,
            "fixed" => Hint::Fixed(self.string()?),
            "element" => Hint::element(self.hint()?),
            other => return Err(format!("unknown presentation `{other}`")),
        })
    }
}
