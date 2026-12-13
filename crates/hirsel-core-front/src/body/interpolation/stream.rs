use super::*;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn format_write(
        &mut self,
        f: usize,
        destination: NodeId,
        mut literal: NodeId,
        n: NodeId,
    ) -> (TyId, Value) {
        while self.kind(literal) == NodeKind::Group {
            literal = self.kids(literal)[0];
        }
        let interpolated = self.kind(literal) == NodeKind::Interpolation;
        if !interpolated
            && !(self.kind(literal) == NodeKind::Literal
                && self.token_kind(literal) == Some(TokenKind::String))
        {
            self.refuse("LANG-11", literal, "format.write requires a text literal");
            return (ERROR, None);
        }
        let g = &self.p.fns[f];
        let holds = self.freezes.len();
        let owners = self.owner_mark();
        self.call_seq += 1;
        let call = self.call_seq;
        let mut out = None;
        self.argument(
            Mode::Mut,
            g.params[0].ty,
            call,
            0,
            destination,
            &mut [],
            &mut out,
        );
        let string = g.params[1].ty;
        let ty = g.result;
        let result = if interpolated {
            self.stream_literal(f, out, literal, string, call, n)
        } else {
            let (_, text) = self.expr(literal, expect(string));
            self.emit_call(f, &[], &[out, text], ty, n)
        };
        self.unfreeze(holds, |h| {
            (!matches!(h, Hold::CallView(c, _) | Hold::CallMut(c, _) if c == call)).then_some(h)
        });
        self.end_owners(owners, result, true, n);
        (ty, result)
    }

    fn stream_literal(
        &mut self,
        f: usize,
        out: Value,
        literal: NodeId,
        string: TyId,
        call: u32,
        n: NodeId,
    ) -> Value {
        let fields = self.format_fields(literal, string, call, Sink::Stream)?;
        let (_, pieces) = self.prepare_fields(literal, fields)?;
        let g = &self.p.fns[f];
        let result = g.result;
        let row = self.runtime_type(result, n)?;
        let to = self.result_slot(PlaceTy::Declared(row), n);
        let done = self.new_block(&[]);
        let mut pieces = pieces.into_iter().peekable();
        while let Some(piece) = pieces.next() {
            let mut args = vec![out];
            args.extend(piece.arguments);
            let writer = match piece.render {
                Render::Text | Render::Bool => None,
                Render::Literal(_) => unreachable!("a stream prepares literal text as Text"),
                Render::RawBytes => unreachable!("a stream does not render raw bytes"),
                Render::HexBytes => Some("write_hex"),
                Render::Aligned { .. } => Some("write_aligned"),
                Render::Char => Some("write_char"),
                Render::Integer { .. } => Some("write_integer"),
                Render::Float { .. } => Some("write_decimal"),
            };
            let writer = if let Some(name) = writer {
                let mut path = g.path.clone();
                path.item_mut().name = name.into();
                let Some(writer) = self.p.function_id(&path) else {
                    self.gap(
                        piece.node,
                        "format.write requires its std writer definition",
                    );
                    return None;
                };
                args.push(piece.size);
                writer
            } else {
                f
            };
            let wrote = self.emit_call(writer, &[], &args, result, piece.node)?;
            self.consume(Some(wrote), piece.node);
            if pieces.peek().is_some() {
                let from = self.fields_of(AddressBase::Value(wrote), row, piece.node);
                let tag = self.value(Ty::Scalar(Scalar::U32));
                self.inst(
                    Inst::Case {
                        result: tag,
                        address: from,
                    },
                    piece.node,
                );
                let ok = self.konst(Ty::Scalar(Scalar::U32), 0, piece.node)?;
                let success = self.list_compare(CompareOp::Eq, tag, ok, piece.node);
                let next = self.new_block(&[]);
                let error = self.new_block(&[]);
                self.runtime_branch(success, next, error, piece.node);
                self.start(error);
                self.install(to, Rep::Place(row), Some(wrote), piece.node);
                self.jump(done, &[], piece.node);
                self.start(next);
            } else {
                self.install(to, Rep::Place(row), Some(wrote), piece.node);
                self.jump(done, &[], piece.node);
            }
        }
        self.start(done);
        let ptr = self.pointer(to, n);
        self.temp(result, Some(ptr));
        Some(ptr)
    }
}
