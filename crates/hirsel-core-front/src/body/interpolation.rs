mod hex;
mod reservation;
mod stream;
mod tail;
use super::*;
use hirsel_core_resolve::FormatFunction;
use hirsel_core_syntax::FormatSpec;

#[derive(Clone, Copy)]
enum Render {
    Text,
    RawBytes,
    HexBytes,
    Literal(u64),
    Aligned { width: u64, align: u64 },
    Bool,
    Char,
    Integer { width: u64, radix: u32, upper: bool },
    Float { fixed: bool, precision: u64 },
}

#[derive(Clone, Copy)]
enum Sink {
    String,
    Bytes,
    Tail,
    Stream,
}

impl Sink {
    fn raw_bytes(self) -> bool {
        matches!(self, Self::Bytes | Self::Tail)
    }

    fn text_literals(self) -> bool {
        matches!(self, Self::Stream | Self::Tail)
    }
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
            Ok(Some(at)) if self.is_format_buffer(at.ty) => {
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
            Ok(None) if self.byte_argument_literal(n) => {
                let want = self
                    .byte_literal_ty()
                    .map(|ty| Want::new(ty).borrowing_bytes(true));
                self.expr(n, want)
            }
            Ok(None) => self.expr(n, None),
            Err(()) => (ERROR, None),
        }
    }

    fn is_format_text(&self, ty: TyId) -> bool {
        matches!(self.t.kind(self.bare(ty)), TyKind::Adt(d, _) if
            Some(*d) == self.p.core_decl("String") || Some(*d) == self.p.core_decl("Text"))
    }

    fn is_format_bytes(&self, ty: TyId) -> bool {
        matches!(self.t.kind(self.bare(ty)), TyKind::Adt(d, args) if
            Some(*d) == self.p.core_decl("List") && args.as_slice() == [scalar(Scalar::U8)])
    }

    fn is_format_buffer(&self, ty: TyId) -> bool {
        self.is_format_text(ty) || self.is_format_bytes(ty) || self.inline_byte_count(ty).is_some()
    }

    fn rendering(&self, ty: TyId, spec: FormatSpec, sink: Sink) -> Option<Render> {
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
            S::Default if sink.raw_bytes() && self.is_format_bytes(ty) => Some(Render::RawBytes),
            S::Hex {
                width: 0,
                upper: false,
            } if self.is_format_bytes(ty) || self.inline_byte_count(ty).is_some() => {
                Some(Render::HexBytes)
            }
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

    pub(super) fn template_sink(
        &mut self,
        f: usize,
        args: &[NodeId],
        n: NodeId,
    ) -> Option<(TyId, Value)> {
        let g = &self.p.fns[f];
        let [dest, literal] = *args else { return None };
        let literal = self.interpolated_operand(literal)?;
        let sink = match g.path.0.modules[0].as_str() {
            "string" => Sink::String,
            _ if g.path.0.name == "write" => Sink::Bytes,
            _ => Sink::Tail,
        };
        let [out, text] = g.params.as_slice() else {
            return None;
        };
        let (mode, ty, result) = (out.mode, out.ty, g.result);
        if !g.generics.is_empty()
            || g.waits
            || text.mode != Mode::View
            || !matches!(self.t.kind(text.ty), TyKind::Adt(d, args) if
                Some(*d) == self.p.core_decl("String") && args.is_empty())
            || !match sink {
                Sink::String => {
                    g.body.is_none() && mode == Mode::Mut && ty == text.ty && result == UNIT
                }
                Sink::Bytes => mode == Mode::Mut && self.is_format_bytes(ty) && result == UNIT,
                Sink::Tail => mode == Mode::View && result == BOOL,
                Sink::Stream => false,
            }
        {
            return None;
        }
        let holds = self.freezes.len();
        self.call_seq += 1;
        let call = self.call_seq;
        let mut header = None;
        self.argument(mode, ty, call, 0, dest, &mut [], &mut header);
        self.builtin_use(f, n);
        let (_, value) = self.format_destination(literal, Some((header, n)), sink);
        self.unfreeze(holds, |hold| {
            (!matches!(hold, Hold::CallMut(c, _) | Hold::CallView(c, _) if c == call))
                .then_some(hold)
        });
        Some((result, value))
    }

    fn interpolated_operand(&self, mut n: NodeId) -> Option<NodeId> {
        while self.kind(n) == NodeKind::Group {
            n = self.kids(n)[0];
        }
        (self.kind(n) == NodeKind::Interpolation).then_some(n)
    }

    pub(super) fn interpolation(&mut self, n: NodeId) -> (TyId, Value) {
        self.format_destination(n, None, Sink::String)
    }

    fn format_destination(
        &mut self,
        n: NodeId,
        dest: Option<(Value, NodeId)>,
        sink: Sink,
    ) -> (TyId, Value) {
        let Some(string) = self.p.core_decl("String") else {
            return self.gap_ty(n, "format literal requires core String");
        };
        let ty = self.t.mk(TyKind::Adt(string, vec![]));
        let holds = self.freezes.len();
        let owners = self.owner_mark();
        self.call_seq += 1;
        let call = self.call_seq;
        let result = self.interpolation_body(n, ty, call, dest, sink);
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
        sink: Sink,
    ) -> Value {
        let fields = self.format_fields(n, string, call, sink)?;
        if let (Sink::String, Some((header, site)), [field]) = (sink, dest, fields.as_slice())
            && field.ty == scalar(Scalar::U64)
            && matches!(
                field.render,
                Render::Integer {
                    width: 0,
                    radix: 10,
                    ..
                }
            )
        {
            self.source_step(site);
            return self.format_call(
                FormatFunction::StringAppendDecimal,
                &[],
                &[header, field.value],
                site,
            );
        }
        let (total, pieces) = self.prepare_fields(n, fields)?;
        if let (Sink::Tail, Some((tail, site))) = (sink, dest) {
            self.source_step(site);
            self.write_tail(tail?, total, pieces, n)
        } else {
            self.write_reservation(total, pieces, dest, sink, n)
        }
    }

    fn format_fields(
        &mut self,
        n: NodeId,
        string: TyId,
        call: u32,
        sink: Sink,
    ) -> Option<Vec<Field>> {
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
                    let (value, render) = if sink.text_literals() {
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
            let Some(render) = self.rendering(bare, spec, sink) else {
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
            } else if matches!(render, Render::HexBytes)
                && let Some(count) = self.inline_byte_count(bare)
            {
                let lo = self.format_word(0, node)?;
                let hi = self.format_word(count, node)?;
                let bytes = self.byte_literal_ty()?;
                value = self.inline_byte_slice(count, value, lo, hi, bytes, node);
            } else if self.is_view(ty) && !self.is_format_buffer(ty) {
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
        Some(fields)
    }

    fn prepare_fields(&mut self, n: NodeId, fields: Vec<Field>) -> Option<(ValueId, Vec<Piece>)> {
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
            Render::RawBytes | Render::HexBytes => {
                let size = value.and_then(|source| {
                    let carrier = self.list_carrier(scalar(Scalar::U8), n)?;
                    let len = self.carrier_word(source, carrier, SeqWord::Len, n);
                    if matches!(render, Render::HexBytes) {
                        self.arith("+", scalar(Scalar::U64), Some(len), Some(len), n)
                    } else {
                        Some(len)
                    }
                });
                let writer = if matches!(render, Render::HexBytes) {
                    FormatFunction::BytebufHexChunk
                } else {
                    FormatFunction::StringPush
                };
                (writer, vec![value], size)
            }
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
