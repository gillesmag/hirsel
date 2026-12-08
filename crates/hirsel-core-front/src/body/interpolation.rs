//! Cooked fields keep their evaluated operands alive until the suffix is sized
//! and written. Each core helper is selected by its definition in core@1.
mod reservation;
mod stream;
use super::*;
use hirsel_core_resolve::FormatFunction;
use hirsel_core_syntax::FormatSpec;

#[derive(Clone, Copy)]
enum Render {
    Text,
    Literal(u64),
    Aligned { width: u64, align: u64 },
    Bool,
    Char,
    Integer { width: u64, radix: u32, upper: bool },
    Float { fixed: bool, precision: u64 },
}

type Value = Option<ValueId>;

struct Field {
    node: NodeId,
    ty: TyId,
    value: Value,
    render: Render,
}

struct Piece {
    node: NodeId,
    writer: FormatFunction,
    render: Render,
    arguments: Vec<Value>,
    size: Value,
}

impl Cx<'_, '_, '_> {
    fn format_call(
        &mut self,
        helper: FormatFunction,
        types: &[TyId],
        arguments: &[Value],
        n: NodeId,
    ) -> Value {
        let (module, name) = helper.path();
        let Some(f) = self.p.core_function(module, name) else {
            self.gap(n, "format literal requires its core rendering definition");
            return None;
        };
        if matches!(helper, FormatFunction::TextAsString) {
            return self.intrinsic(f, types, arguments, n);
        }
        let result = subst(&mut self.t, self.p.fns[f].result, types);
        self.emit_call(f, types, arguments, result, n)
    }

    fn format_word(&mut self, bits: u64, n: NodeId) -> Value {
        self.konst(Ty::Scalar(Scalar::U64), bits, n)
    }

    fn format_operand(&mut self, n: NodeId, call: u32) -> (TyId, Value) {
        match self.place(n) {
            Ok(Some(at)) if self.is_format_text(at.ty) => {
                self.use_place(at, Use::View(Hold::CallView(call, 0)), n);
                self.flow_expression(n, at.ty);
                (at.ty, self.place_ptr(at, n))
            }
            Ok(Some(at)) => {
                self.resolved_operand = Some((n, at));
                let (ty, value) = self.place_value(n, None);
                self.flow_expression(n, ty);
                (ty, value)
            }
            Ok(None) => self.expr(n, None),
            Err(()) => (ERROR, None),
        }
    }

    fn is_format_text(&self, ty: TyId) -> bool {
        matches!(self.t.kind(self.bare(ty)), TyKind::Adt(d, _) if
            Some(*d) == self.p.core_decl("String") || Some(*d) == self.p.core_decl("Text"))
    }

    fn rendering(&self, ty: TyId, spec: FormatSpec) -> Option<Render> {
        use FormatSpec as S;
        let integer =
            int_of(ty).is_some() || self.numeric_family(ty) == Some(&numeric_glue::INTEGERS[..]);
        let float = is_float(ty) || self.numeric_family(ty) == Some(&numeric_glue::FLOATS[..]);
        match spec {
            S::Default | S::Decimal(_) if integer => Some(Render::Integer {
                width: if let S::Decimal(w) = spec { w } else { 0 },
                radix: 10,
                upper: false,
            }),
            S::Hex { width, upper } if int_of(ty).is_some_and(|(signed, _)| !signed) => {
                Some(Render::Integer {
                    width,
                    radix: 16,
                    upper,
                })
            }
            S::Default | S::Fixed(_) if float => Some(Render::Float {
                fixed: matches!(spec, S::Fixed(_)),
                precision: if let S::Fixed(p) = spec { p } else { 0 },
            }),
            S::Default if ty == BOOL => Some(Render::Bool),
            S::Default if ty == scalar(Scalar::Char) => Some(Render::Char),
            S::Default if self.is_format_text(ty) => Some(Render::Text),
            S::Left(width) | S::Right(width) | S::Center(width) if self.is_format_text(ty) => {
                Some(Render::Aligned {
                    width,
                    align: match spec {
                        S::Left(_) => 0,
                        S::Right(_) => 1,
                        _ => 2,
                    },
                })
            }
            _ => None,
        }
    }

    pub(super) fn push_literal_args(&self, f: usize, args: &[NodeId]) -> Option<(NodeId, NodeId)> {
        let g = &self.p.fns[f];
        if g.path.is_core("string.push")
            && g.generics.is_empty()
            && g.body.is_none()
            && !g.waits
            && g.result == UNIT
            && let [out, text] = g.params.as_slice()
            && out.mode == Mode::Mut
            && text.mode == Mode::View
            && out.ty == text.ty
            && matches!(self.t.kind(out.ty), TyKind::Adt(d, _) if Some(*d) == self.p.core_decl("String"))
            && let [dest, literal] = *args
            && let Some(literal) = self.interpolated_operand(literal)
        {
            Some((dest, literal))
        } else {
            None
        }
    }

    fn interpolated_operand(&self, mut n: NodeId) -> Option<NodeId> {
        while self.kind(n) == NodeKind::Group {
            n = self.kids(n)[0];
        }
        (self.kind(n) == NodeKind::Interpolation).then_some(n)
    }

    pub(super) fn push_interpolation(
        &mut self,
        f: usize,
        dest: NodeId,
        literal: NodeId,
        n: NodeId,
    ) -> (TyId, Value) {
        let holds = self.freezes.len();
        self.call_seq += 1;
        let call = self.call_seq;
        let mut header = None;
        let ty = self.p.fns[f].params[0].ty;
        self.argument(Mode::Mut, ty, call, 0, dest, &mut [], &mut header);
        self.builtin_use(f, n);
        self.format_destination(literal, Some((header, n)));
        self.unfreeze(holds, |hold| {
            (!matches!(hold, Hold::CallMut(c, _) if c == call)).then_some(hold)
        });
        (UNIT, None)
    }

    pub(super) fn interpolation(&mut self, n: NodeId) -> (TyId, Value) {
        self.format_destination(n, None)
    }

    fn format_destination(&mut self, n: NodeId, dest: Option<(Value, NodeId)>) -> (TyId, Value) {
        let Some(string) = self.p.core_decl("String") else {
            return self.gap_ty(n, "format literal requires core String");
        };
        let ty = self.t.mk(TyKind::Adt(string, vec![]));
        let holds = self.freezes.len();
        let owners = self.owner_mark();
        self.call_seq += 1;
        let call = self.call_seq;
        let result = self.interpolation_body(n, ty, call, dest);
        self.unfreeze(holds, |h| {
            (!matches!(h, Hold::CallView(c, _) if c == call)).then_some(h)
        });
        self.end_owners(owners, result, true, n);
        (ty, result)
    }

    fn interpolation_body(
        &mut self,
        n: NodeId,
        string: TyId,
        call: u32,
        dest: Option<(Value, NodeId)>,
    ) -> Value {
        let (total, pieces) = self.prepare_literal(n, string, call, false)?;
        self.write_reservation(total, pieces, dest, n)
    }

    /// A reserved destination copies literal text from its static bytes. A
    /// stream submits each literal run as a static String.
    fn prepare_literal(
        &mut self,
        n: NodeId,
        string: TyId,
        call: u32,
        stream: bool,
    ) -> Option<(ValueId, Vec<Piece>)> {
        let mut fields = Vec::new();
        for &node in self.kids(n) {
            if self.kind(node) == NodeKind::FormatText {
                let token = self.token_text(node);
                let end = if self.token_kind(node) == Some(TokenKind::FormatEnd) {
                    1
                } else {
                    2
                };
                let raw = &token[1..token.len() - end];
                if !raw.is_empty() {
                    let mut bytes = Vec::with_capacity(raw.len());
                    hirsel_core_syntax::cooked_into(raw, false, &mut bytes)?;
                    let (value, render) = if stream {
                        let text = self.static_string(&bytes, string, false, node);
                        (text, Render::Text)
                    } else {
                        let data = self.e.static_bytes(&bytes);
                        let data_ty = self.e.static_ptr(data);
                        let pointer = self.value(data_ty);
                        self.inst(
                            Inst::ReadStatic {
                                result: pointer,
                                data,
                            },
                            node,
                        );
                        (Some(pointer), Render::Literal(bytes.len() as u64))
                    };
                    fields.push(Field {
                        node,
                        ty: string,
                        value,
                        render,
                    });
                }
                continue;
            }
            let expr = self.kids(node)[0];
            let (ty, mut value) = self.format_operand(expr, call);
            if ty == ERROR || ty == NEVER {
                return None;
            }
            let spec = match self.token_kind(node) {
                Some(_) => FormatSpec::parse(self.token_text(node))?,
                None => FormatSpec::Default,
            };
            let bare = self.bare(ty);
            let Some(render) = self.rendering(bare, spec) else {
                self.refuse(
                    "LANG-11",
                    node,
                    format!(
                        "cannot render {} with this format specification",
                        self.shown(ty)
                    ),
                );
                return None;
            };
            if matches!(self.t.kind(bare), TyKind::Adt(d, _) if Some(*d) == self.p.core_decl("Text"))
            {
                value = self.format_call(FormatFunction::TextAsString, &[], &[value], node);
            } else if self.is_view(ty) && !self.is_format_text(ty) {
                value = self.read_plain_view(bare, value, expr);
            }
            fields.push(Field {
                node,
                ty: bare,
                value,
                render,
            });
        }
        if !self.live() {
            return None;
        }
        let mut total = self.format_word(0, n);
        let mut pieces = Vec::with_capacity(fields.len());
        for field in fields {
            let piece = self.prepare_field(field);
            total = self.arith("+", scalar(Scalar::U64), total, piece.size, piece.node);
            pieces.push(piece);
        }
        Some((total?, pieces))
    }

    fn prepare_field(&mut self, field: Field) -> Piece {
        let Field {
            node: n,
            ty,
            mut value,
            render,
        } = field;
        let (writer, arguments, size) = match render {
            Render::Literal(len) => (
                FormatFunction::StringPush,
                vec![value],
                self.format_word(len, n),
            ),
            Render::Text | Render::Bool => {
                if matches!(render, Render::Bool) {
                    value = self.format_call(FormatFunction::StringBoolText, &[], &[value], n);
                }
                let len = self.format_call(FormatFunction::StringByteLen, &[], &[value], n);
                (FormatFunction::StringPush, vec![value], len)
            }
            Render::Aligned { width, align } => {
                let w = self.format_word(width, n);
                let pad = self.format_call(FormatFunction::StringPadding, &[], &[value, w], n);
                let bytes = self.format_call(FormatFunction::StringByteLen, &[], &[value], n);
                let size = self.arith("+", scalar(Scalar::U64), bytes, pad, n);
                let before = match align {
                    0 => self.format_word(0, n),
                    1 => pad,
                    _ => {
                        let two = self.format_word(2, n);
                        self.arith("/", scalar(Scalar::U64), pad, two, n)
                    }
                };
                (
                    FormatFunction::StringAlignedByte,
                    vec![value, before, bytes],
                    size,
                )
            }
            Render::Char => {
                let size = self.format_call(FormatFunction::CharUtf8Len, &[], &[value], n);
                (FormatFunction::CharUtf8Byte, vec![value], size)
            }
            Render::Integer {
                width,
                radix,
                upper,
            } => {
                let width = self.format_word(width, n);
                let radix = self.konst(Ty::Scalar(Scalar::U32), radix.into(), n);
                let upper = self.konst(Ty::Scalar(Scalar::Bool), upper.into(), n);
                let digits = self.format_call(
                    FormatFunction::StringIntegerField,
                    &[ty],
                    &[value, width, radix, upper],
                    n,
                );
                let size = self.format_call(FormatFunction::StringIntegerSize, &[], &[digits], n);
                (FormatFunction::StringIntegerByte, vec![digits], size)
            }
            Render::Float { fixed, precision } => {
                let word = match scalar_kind(ty) {
                    Some(Scalar::F64) => value.and_then(|v| {
                        self.numeric_convert(
                            Ty::Scalar(Scalar::U64),
                            ConvertMode::Reinterpret,
                            v,
                            n,
                        )
                    }),
                    Some(Scalar::F32) => value
                        .and_then(|v| {
                            self.numeric_convert(
                                Ty::Scalar(Scalar::U32),
                                ConvertMode::Reinterpret,
                                v,
                                n,
                            )
                        })
                        .and_then(|bits| {
                            self.numeric_convert(
                                Ty::Scalar(Scalar::U64),
                                ConvertMode::Widen,
                                bits,
                                n,
                            )
                        }),
                    _ => self.numeric_site(
                        numeric_glue::NumericOp::FloatBits,
                        &[ty],
                        &[value],
                        scalar(Scalar::U64),
                        vec![],
                        n,
                    ),
                };
                let precision = self.format_word(precision, n);
                let fixed = self.konst(Ty::Scalar(Scalar::Bool), fixed.into(), n);
                let digits = self.format_call(
                    FormatFunction::DecimalPrepare,
                    &[ty],
                    &[word, fixed, precision],
                    n,
                );
                let size = self.format_call(FormatFunction::DecimalSize, &[], &[digits], n);
                (FormatFunction::DecimalByte, vec![digits], size)
            }
        };
        Piece {
            node: n,
            writer,
            render,
            arguments,
            size,
        }
    }
}
