use crate::decls::Role;
use crate::decls::{FnDecl, TypeDecl, declared_bound_names};
use crate::types::*;
use hirsel_core_ids::DefPath;
use std::fmt::Write;

pub(crate) fn code_identity(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    fd: &FnDecl,
    args: &[TyId],
) -> Option<Vec<u8>> {
    identity_recipe(decls, t, fd, args, None)?.render(&[])
}

pub(crate) fn instance_identity(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    fd: &FnDecl,
    key: &hirsel_core_ir::InstanceKey,
    source_args: &[TyId],
) -> Option<DescriptorRecipe> {
    identity_recipe(
        decls,
        t,
        fd,
        source_args.get(..key.arguments.len())?,
        Some(key),
    )
}

fn identity_recipe(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    fd: &FnDecl,
    args: &[TyId],
    key: Option<&hirsel_core_ir::InstanceKey>,
) -> Option<DescriptorRecipe> {
    let TyKind::Fn(params, result, waits, Callable::Plain) = t.kind(fd.callable).clone() else {
        return None;
    };
    let type_count = fd.generics.iter().filter(|g| !g.region).count();
    if type_count > 0 && args.len() != fd.generics.len() {
        return None;
    }
    let mut w = Words::new(decls, true);
    w.callable(t, &params, result, waits)?;
    for (i, g) in fd.generics.iter().enumerate() {
        if g.region {
            number(&mut w.regions, i as u32);
        }
    }
    let mut pairs = Vec::with_capacity(fd.outlives.len());
    for &(a, b) in &fd.outlives {
        if a != b {
            pairs.push((w.key(root_key(t, a)?), w.key(root_key(t, b)?)));
        }
    }
    pairs.sort_unstable();
    for (i, (a, b)) in pairs.iter().enumerate() {
        if i == 0 {
            w.word("where");
        } else {
            w.punct(",");
        }
        w.written_root(*a);
        w.punct(":");
        w.written_root(*b);
    }
    complete_type_order(fd, &mut w.parameters);
    let mut prefix = Words::new(decls, false);
    prefix.recipe = Some(DescriptorRecipe::default());
    prefix.definition(key.map_or(&fd.path, |key| &key.definition));
    if type_count > 0 {
        prefix.punct("[");
        for (i, &slot) in w.parameters.iter().enumerate() {
            if i > 0 {
                prefix.punct(",");
            }
            prefix.ty(t, args[slot as usize])?;
        }
        prefix.punct("]");
        let mut separator = "{";
        for &slot in &w.parameters {
            for bound in declared_bound_names(fd.generics[slot as usize].written_bounds) {
                prefix.punct(separator);
                prefix.word(bound);
                prefix.punct("[");
                prefix.ty(t, args[slot as usize])?;
                prefix.punct("]");
                separator = ",";
            }
        }
        if separator == "," {
            prefix.punct("}");
        }
    }
    prefix.punct(&w.s);
    prefix.recipe
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct DescriptorRecipe {
    parts: Vec<DescriptorPart>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
enum DescriptorPart {
    Text { text: String, word: bool },
    Argument(u32),
}

impl DescriptorRecipe {
    pub(crate) fn render(&self, arguments: &[String]) -> Option<Vec<u8>> {
        let mut out = vec![hirsel_core_ids::CODE_IDENTITY_VERSION];
        out.extend(self.render_text(arguments)?.into_bytes());
        Some(out)
    }

    pub(crate) fn render_text(&self, arguments: &[String]) -> Option<String> {
        let mut out = String::new();
        let mut previous_word = false;
        for part in &self.parts {
            match part {
                DescriptorPart::Text { text, word } => {
                    write_token(&mut out, &mut previous_word, text, *word);
                }
                DescriptorPart::Argument(i) => {
                    append_layout_type(&mut out, &mut previous_word, arguments.get(*i as usize)?)?;
                }
            }
        }
        Some(out)
    }
}

fn write_token(out: &mut String, previous_word: &mut bool, text: &str, word: bool) {
    if *previous_word && word {
        out.push(' ');
    }
    out.push_str(text);
    *previous_word = word;
}

fn append_layout_type(out: &mut String, previous_word: &mut bool, mut text: &str) -> Option<()> {
    fn delimiter(c: char) -> bool {
        matches!(c, ' ' | '(' | ')' | '[' | ']' | ',')
    }
    while !text.is_empty() {
        let (token, word) = if let Some(rest) = text.strip_prefix(' ') {
            text = rest;
            continue;
        } else if let Some(rest) = text.strip_prefix("->") {
            text = rest;
            ("->", false)
        } else if text.starts_with(delimiter) {
            let (punct, rest) = text.split_at(1);
            text = rest;
            if punct == "," && text.starts_with(')') {
                continue;
            }
            (punct, false)
        } else {
            let (word, rest) = text.split_at(text.find(delimiter).unwrap_or(text.len()));
            text = rest;
            (word, true)
        };
        let definition = match token {
            "View" => Some(DefPath::core("core.View")),
            "Never" => Some(DefPath::core("core.Never")),
            "in" => return None,
            _ if token.contains('@') => Some(DefPath::from_full(token)?),
            _ => None,
        };
        if let Some(definition) = definition {
            write_token(out, previous_word, &definition.definition_identity(), true);
        } else {
            write_token(out, previous_word, token, word);
        }
    }
    Some(())
}

fn number(slots: &mut Vec<u32>, slot: u32) -> u32 {
    match slots.iter().position(|&n| n == slot) {
        Some(i) => i as u32,
        None => {
            slots.push(slot);
            slots.len() as u32 - 1
        }
    }
}

fn root_key(t: &impl TyRead, root: TyId) -> Option<(u8, u32)> {
    match t.kind(root) {
        TyKind::Region(Root::Generic(i)) => Some((0, *i)),
        TyKind::Region(Root::Parameter(i))
        | TyKind::Region(Root::CallableParameter { index: i, .. }) => Some((1, *i)),
        _ => None,
    }
}

struct Words<'a> {
    decls: &'a crate::Rows<TypeDecl>,
    s: String,
    word: bool,
    regions: Vec<u32>,
    parameters: Vec<u32>,
    header: bool,
    recipe: Option<DescriptorRecipe>,
}

impl<'a> Words<'a> {
    fn new(decls: &'a crate::Rows<TypeDecl>, header: bool) -> Self {
        Self {
            decls,
            s: String::new(),
            word: false,
            regions: vec![],
            parameters: vec![],
            header,
            recipe: None,
        }
    }

    fn word(&mut self, word: &str) {
        self.token(word, true);
    }

    fn punct(&mut self, punct: &str) {
        self.token(punct, false);
    }

    fn token(&mut self, text: &str, word: bool) {
        if let Some(recipe) = &mut self.recipe {
            recipe.parts.push(DescriptorPart::Text {
                text: text.to_owned(),
                word,
            });
        } else {
            write_token(&mut self.s, &mut self.word, text, word);
        }
    }

    fn key(&mut self, (kind, i): (u8, u32)) -> (u8, u32) {
        if kind == 0 {
            (0, number(&mut self.regions, i))
        } else {
            (1, i)
        }
    }

    fn root(&mut self, root: (u8, u32)) {
        let written = self.key(root);
        self.written_root(written);
    }

    fn written_root(&mut self, (kind, i): (u8, u32)) {
        self.word(&format!("{}{i}", if kind == 0 { '^' } else { '#' }));
    }

    fn definition(&mut self, path: &DefPath) {
        self.word(&path.definition_identity());
    }

    fn callable(
        &mut self,
        t: &impl TyRead,
        params: &[(Mode, TyId)],
        result: TyId,
        marks: Marks,
    ) -> Option<()> {
        self.punct("(");
        for (i, &(mode, p)) in params.iter().enumerate() {
            if i > 0 {
                self.punct(",");
            }
            match mode {
                Mode::View => {}
                Mode::Mut => self.word("mut"),
                Mode::Take => self.word("take"),
                Mode::Bytes => self.word("bytes"),
                Mode::Steps => self.word("steps"),
            }
            self.ty(t, p)?;
        }
        self.punct(")");
        if marks.waits {
            self.word("waits");
        }
        if marks.noalloc {
            self.word("noalloc");
        }
        self.punct("->");
        self.ty(t, result)
    }

    fn list(&mut self, t: &impl TyRead, xs: &[TyId]) -> Option<()> {
        for (i, &x) in xs.iter().enumerate() {
            if i > 0 {
                self.punct(",");
            }
            self.ty(t, x)?;
        }
        Some(())
    }

    fn ty(&mut self, t: &impl TyRead, ty: TyId) -> Option<()> {
        match t.kind(ty).clone() {
            TyKind::Scalar(x) => self.word(x.name()),
            TyKind::Unit => self.punct("()"),
            TyKind::Never => self.definition(&DefPath::core("core.Never")),
            TyKind::Tuple(xs) => {
                self.punct("(");
                self.list(t, &xs)?;
                self.punct(")");
            }
            TyKind::Adt(d, xs) => {
                if self.decls[d.index()].path.is_core("code.TransferableHeld") {
                    self.definition(&DefPath::core("core.Held"));
                    self.punct("[");
                    self.word("send");
                    self.punct("]");
                } else {
                    self.definition(&self.decls[d.index()].path);
                    if !xs.is_empty() {
                        self.punct("[");
                        self.list(t, &xs)?;
                        self.punct("]");
                    }
                }
            }
            TyKind::View(x) => {
                let view = self.decls.iter().find(|d| d.role == Some(Role::View))?;
                self.definition(&view.path);
                self.punct("[");
                self.ty(t, x)?;
                self.punct("]");
            }
            TyKind::Vector(v) => {
                self.word("Simd");
                self.punct("[");
                self.word(v.lane().name());
                self.punct(",");
                self.word(&v.lanes().to_string());
                self.punct("]");
            }
            TyKind::Array(x, n) => {
                self.word("Inline");
                self.punct("[");
                self.ty(t, x)?;
                self.punct(",");
                let mut n_text = String::new();
                let _ = write!(n_text, "{n}");
                self.word(&n_text);
                self.punct("]");
            }
            TyKind::Region(_) if self.header => {
                self.word("in");
                self.root(root_key(t, ty)?);
            }
            TyKind::Anchored(x, r) => {
                if matches!(t.kind(x), TyKind::Fn(..)) {
                    self.punct("[");
                    self.ty(t, x)?;
                    self.punct("]");
                } else {
                    self.ty(t, x)?;
                }
                self.ty(t, r)?;
            }
            TyKind::Fn(ps, r, w, k) => {
                match k {
                    Callable::Plain => {}
                    Callable::Own => self.word("own"),
                    Callable::OwnSend => {
                        self.word("own");
                        self.punct("[");
                        self.word("send");
                        self.punct("]");
                    }
                    Callable::Scoped => self.word("scoped"),
                    Callable::ScopedView => {
                        self.word("scoped");
                        self.punct("[");
                        self.word("view");
                        self.punct("]");
                    }
                }
                self.word("fn");
                self.callable(t, &ps, r, w)?;
            }
            TyKind::Param(slot) if self.header => {
                let index = number(&mut self.parameters, slot);
                self.word(&format!("${index}"));
            }
            TyKind::Param(slot) => self
                .recipe
                .as_mut()?
                .parts
                .push(DescriptorPart::Argument(slot)),
            TyKind::Error | TyKind::Hole | TyKind::Region(_) => return None,
        }
        Some(())
    }
}

pub(crate) fn type_text_recipe(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    ty: TyId,
) -> Option<DescriptorRecipe> {
    let mut words = Words::new(decls, false);
    words.recipe = Some(DescriptorRecipe::default());
    words.ty(t, ty)?;
    words.recipe
}

pub(crate) fn closed_type_text(
    decls: &crate::Rows<TypeDecl>,
    types: &impl TyRead,
    ty: TyId,
) -> Option<String> {
    let mut words = Words::new(decls, true);
    words.ty(types, ty)?;
    words.parameters.is_empty().then_some(words.s)
}

pub(crate) fn type_parameter_order(
    decls: &crate::Rows<TypeDecl>,
    t: &impl TyRead,
    fd: &FnDecl,
) -> Option<Vec<u32>> {
    let TyKind::Fn(ps, result, waits, Callable::Plain) = t.kind(fd.callable) else {
        return None;
    };
    let mut words = Words::new(decls, true);
    words.callable(t, ps, *result, *waits)?;
    complete_type_order(fd, &mut words.parameters);
    Some(words.parameters)
}

fn complete_type_order(fd: &FnDecl, encountered: &mut Vec<u32>) {
    for (slot, generic) in fd.generics.iter().enumerate() {
        if !generic.region && !encountered.contains(&(slot as u32)) {
            encountered.push(slot as u32);
        }
    }
}
