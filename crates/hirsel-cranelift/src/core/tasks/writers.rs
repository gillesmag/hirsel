use super::*;

impl Function<'_, '_, '_> {
    pub(super) fn writer_call(
        &mut self,
        op: RtOp,
        call: &CallSite,
        args: &[Value],
        site: Value,
    ) -> Result<usize> {
        Ok(match op {
            RtOp::WriterPush { .. } | RtOp::WriterScalar => {
                let (entry, input) = if op == RtOp::WriterScalar {
                    (hirsel_core_writer_scalar, W)
                } else {
                    (hirsel_core_writer_push, P)
                };
                let status = self.c_call(
                    entry,
                    &[P, P, input, P, U],
                    &[K],
                    &[self.context, args[0], args[2], args[3], site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::FinishBuilder { trim, .. } => {
                let trim = self.b.ins().iconst(types::I64, i64::from(trim));
                self.c_call(
                    hirsel_core_finish_builder,
                    &[P, P, P, U],
                    &[],
                    &[args[0], args[1], args[2], trim],
                )?;
                0
            }
            RtOp::BuildStream { callback, output } => {
                let plan = hirsel_core_ir::writer_build(self.input, self.layouts, callback, output)
                    .ok_or_else(|| error("invalid root writer callback"))?;
                let child = self.b.ins().iconst(types::I64, plan.callback as i64);
                let layout = self.b.ins().iconst(types::I64, plan.result as i64);
                let id = self.c_call(hirsel_core_dest_id, &[], &[U], &[])?[0];
                let status = self.c_call(
                    hirsel_core_build_stream,
                    &[P, P, P, U, P, U, U, U, U],
                    &[K],
                    &[
                        self.context,
                        args[0],
                        args[1],
                        args[2],
                        args[3],
                        child,
                        layout,
                        id,
                        site,
                    ],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterAppend { callback } => {
                let plan = hirsel_core_ir::writer_callback(self.input, self.layouts, callback)
                    .ok_or_else(|| error("invalid writer callback"))?
                    .plan();
                let plan = self.b.ins().iconst(types::I64, plan as i64);
                let status = self.c_call(
                    hirsel_core_writer_append,
                    &[P, P, P, P, P, U, U],
                    &[K],
                    &[self.context, args[0], args[1], args[2], args[3], plan, site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterEmitLeaf(s) => {
                let code = self.b.ins().iconst(types::I64, s.writer_leaf_code() as i64);
                let status = self.c_call(
                    hirsel_core_writer_emit_leaf,
                    &[P, P, P, P, P, P, U, U],
                    &[K],
                    &[
                        self.context,
                        args[0],
                        args[2],
                        args[3],
                        args[4],
                        args[5],
                        code,
                        site,
                    ],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterCloseText => {
                let status = self.c_call(
                    hirsel_core_writer_close_text,
                    &[P, P, P, P, P, U],
                    &[K],
                    &[self.context, args[0], args[2], args[3], args[4], site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterCloseSequence { row } => {
                let table = hirsel_core_layout::writer::extent::close_table(
                    &self.input.types,
                    self.layouts,
                    hirsel_core_layout::TypeRef(row.0),
                )
                .ok_or_else(|| error("invalid writer sequence extent"))?;
                let (program, len) = self.constant_bytes(table)?;
                let status = self.c_call(
                    hirsel_core_writer_close_sequence,
                    &[P, P, P, P, P, P, U, U],
                    &[K],
                    &[
                        self.context,
                        args[0],
                        args[2],
                        args[3],
                        args[4],
                        program,
                        len,
                        site,
                    ],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::LocatorElement { input: row, output } => {
                let table = hirsel_core_layout::writer::element::table(
                    &self.input.types,
                    self.layouts,
                    hirsel_core_layout::TypeRef(row.0),
                    hirsel_core_layout::TypeRef(output.0),
                )
                .ok_or_else(|| error("invalid sequence element projection"))?;
                let (program, len) = self.constant_bytes(table)?;
                let status = self.c_call(
                    hirsel_core_locator_element,
                    &[P, P, P, U, P, U, U],
                    &[K],
                    &[self.context, args[0], args[1], args[2], program, len, site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::LocatorField {
                input: row,
                output,
                case,
                field,
            } => {
                let table = hirsel_core_layout::writer::projection::table(
                    &self.input.types,
                    self.layouts,
                    hirsel_core_layout::TypeRef(row.0),
                    hirsel_core_layout::TypeRef(output.0),
                    case,
                    field,
                )
                .ok_or_else(|| error("invalid compact field projection"))?;
                let (program, len) = self.constant_bytes(table)?;
                let status = self.c_call(
                    hirsel_core_locator_field,
                    &[P, P, P, P, U, U],
                    &[K],
                    &[self.context, args[0], args[1], program, len, site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::SequenceOffsets { input: row, .. } => {
                let table = hirsel_core_layout::writer::extent::offsets_table(
                    &self.input.types,
                    self.layouts,
                    hirsel_core_layout::TypeRef(row.0),
                )
                .ok_or_else(|| error("invalid SeqIndex source extent"))?;
                let (program, len) = self.constant_bytes(table)?;
                let status = self.c_call(
                    hirsel_core_sequence_offsets,
                    &[P, P, P, P, P, U, U],
                    &[K],
                    &[self.context, args[0], args[1], args[2], program, len, site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::CloneLocator { row } => {
                let table = hirsel_core_layout::writer::clone::clone_table(
                    &self.input.types,
                    self.layouts,
                    hirsel_core_layout::TypeRef(row.0),
                )
                .ok_or_else(|| error("invalid locator clone extent"))?;
                let (program, len) = self.constant_bytes(table)?;
                let status = self.c_call(
                    hirsel_core_clone_locator,
                    &[P, P, P, P, P, U, U],
                    &[K],
                    &[self.context, args[0], args[1], args[2], program, len, site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterCompleted { output } => {
                let table = hirsel_core_layout::writer::extent::lookup_table(
                    &self.input.types,
                    self.layouts,
                    hirsel_core_layout::TypeRef(output.0),
                )
                .ok_or_else(|| error("invalid writer element extent"))?;
                let (program, len) = self.constant_bytes(table)?;
                let status = self.c_call(
                    hirsel_core_writer_completed,
                    &[P, P, P, U, P, U, U],
                    &[K],
                    &[self.context, args[0], args[1], args[3], program, len, site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterPlain { input, last, .. } => {
                let stride = hirsel_core_layout::writer::extent::plain_stride(
                    &self.input.types,
                    self.layouts,
                    hirsel_core_layout::TypeRef(input.0),
                )
                .ok_or_else(|| error("invalid plain writer element"))?;
                let stride = self.b.ins().iconst(types::I64, stride as i64);
                let last = self.b.ins().iconst(types::I64, i64::from(last));
                let status = self.c_call(
                    hirsel_core_writer_plain,
                    &[P, P, P, U, U, U, U],
                    &[K],
                    &[self.context, args[0], args[1], args[3], last, stride, site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterLast { .. } => {
                let status = self.c_call(
                    hirsel_core_writer_last,
                    &[P, P, P, U],
                    &[K],
                    &[self.context, args[0], args[1], site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::TextCopyIn { .. } => {
                let status = self.c_call(
                    hirsel_core_text_copy_in,
                    &[P, P, P, P, U],
                    &[K],
                    &[self.context, args[0], args[1], args[2], site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::SealBuilder { .. } => {
                let status = self.c_call(
                    hirsel_core_seal_builder,
                    &[P, P, P, U, U, U, U, U, U],
                    &[K],
                    &[
                        self.context,
                        args[0],
                        args[1],
                        args[3],
                        args[4],
                        args[5],
                        args[6],
                        args[7],
                        site,
                    ],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::FreezeSpan { .. } => {
                let status = self.c_call(
                    hirsel_core_freeze_span,
                    &[P, P, P, U],
                    &[K],
                    &[self.context, args[0], args[1], site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::LocatorStep { input: row, output } => {
                let table = hirsel_core_layout::writer::element::table(
                    &self.input.types,
                    self.layouts,
                    hirsel_core_layout::TypeRef(row.0),
                    hirsel_core_layout::TypeRef(output.0),
                )
                .ok_or_else(|| error("invalid sequence step projection"))?;
                let (program, len) = self.constant_bytes(table)?;
                let status = self.c_call(
                    hirsel_core_locator_step,
                    &[P, P, P, P, P, U, U],
                    &[K],
                    &[self.context, args[0], args[1], args[2], program, len, site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::SeqIndexElement { input: row, output } => {
                let table = hirsel_core_layout::writer::element::seq_index_table(
                    &self.input.types,
                    self.layouts,
                    hirsel_core_layout::TypeRef(row.0),
                    hirsel_core_layout::TypeRef(output.0),
                )
                .ok_or_else(|| error("invalid SeqIndex element projection"))?;
                let (program, len) = self.constant_bytes(table)?;
                let status = self.c_call(
                    hirsel_core_seq_index_element,
                    &[P, P, P, U, P, U, U],
                    &[K],
                    &[self.context, args[0], args[1], args[2], program, len, site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterEmitPlain { input } => {
                let sig = &self.input.signatures[call.signature.index()];
                let hirsel_core_ir::Param::Own(pt) = sig.params[0] else {
                    return Err(error("invalid plain writer target"));
                };
                let hirsel_core_ir::Pointee::Writer(ref target) = self.input.pointees[pt.index()]
                else {
                    return Err(error("invalid plain writer pointee"));
                };
                let table = hirsel_core_layout::writer::encode::value_table(
                    &self.input.types,
                    self.layouts,
                    target,
                    hirsel_core_layout::TypeRef(input.0),
                )
                .ok_or_else(|| error("invalid plain writer encoding"))?;
                let (program, len) = self.constant_bytes(table)?;
                let status = self.c_call(
                    hirsel_core_writer_emit_plain,
                    &[P, P, P, P, P, P, P, U, U],
                    &[K],
                    &[
                        self.context,
                        args[0],
                        args[2],
                        args[3],
                        args[4],
                        args[5],
                        program,
                        len,
                        site,
                    ],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterCase { row, case } => {
                let plan = hirsel_core_layout::writer::encode::record_plan(
                    &self.input.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .ok_or_else(|| error("invalid compact variant plan"))?
                .encode();
                let plan = self.b.ins().iconst(types::I64, plan as i64);
                let status = self.c_call(
                    hirsel_core_writer_case,
                    &[P, P, P, U, U],
                    &[K],
                    &[self.context, args[0], args[2], plan, site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterField {
                row,
                case,
                field,
                callback,
            } => {
                let rec = hirsel_core_layout::writer::encode::record_plan(
                    &self.input.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .ok_or_else(|| error("invalid compact record plan"))?
                .encode();
                let cb = hirsel_core_ir::writer_callback(self.input, self.layouts, callback)
                    .ok_or_else(|| error("invalid writer field callback"))?
                    .plan();
                let rec = self.b.ins().iconst(types::I64, rec as i64);
                let field = self.b.ins().iconst(types::I64, i64::from(field));
                let cb = self.b.ins().iconst(types::I64, cb as i64);
                let status = self.c_call(
                    hirsel_core_writer_field,
                    &[P, P, P, P, P, U, U, U, U],
                    &[K],
                    &[
                        self.context,
                        args[0],
                        args[1],
                        args[2],
                        args[3],
                        rec,
                        field,
                        cb,
                        site,
                    ],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterFieldScalar {
                row,
                case,
                field,
                scalar,
            } => {
                let rec = hirsel_core_layout::writer::encode::record_plan(
                    &self.input.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .ok_or_else(|| error("invalid compact record plan"))?
                .encode();
                let rec = self.b.ins().iconst(types::I64, rec as i64);
                let field = self.b.ins().iconst(types::I64, i64::from(field));
                let code = self
                    .b
                    .ins()
                    .iconst(types::I64, scalar.writer_leaf_code() as i64);
                let status = self.c_call(
                    hirsel_core_writer_field_scalar,
                    &[P, P, P, P, U, U, U, U],
                    &[K],
                    &[
                        self.context,
                        args[0],
                        args[2],
                        args[3],
                        rec,
                        field,
                        code,
                        site,
                    ],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterFieldValue {
                row,
                case,
                field,
                input,
            } => {
                let rec = hirsel_core_layout::writer::encode::record_plan(
                    &self.input.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .ok_or_else(|| error("invalid compact record plan"))?
                .encode();
                let table = hirsel_core_layout::writer::encode::field_table(
                    &self.input.types,
                    self.layouts,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                    field,
                    hirsel_core_layout::TypeRef(input.0),
                )
                .ok_or_else(|| error("invalid compact field value encoding"))?;
                let (program, len) = self.constant_bytes(table)?;
                let rec = self.b.ins().iconst(types::I64, rec as i64);
                let field = self.b.ins().iconst(types::I64, i64::from(field));
                let status = self.c_call(
                    hirsel_core_writer_field_value,
                    &[P, P, P, P, U, U, P, U, U],
                    &[K],
                    &[
                        self.context,
                        args[0],
                        args[2],
                        args[3],
                        rec,
                        field,
                        program,
                        len,
                        site,
                    ],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            RtOp::WriterFinishRecord { row, case } => {
                let plan = hirsel_core_layout::writer::encode::record_plan(
                    &self.input.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .ok_or_else(|| error("invalid compact record plan"))?
                .encode();
                let plan = self.b.ins().iconst(types::I64, plan as i64);
                let status = self.c_call(
                    hirsel_core_writer_finish_record,
                    &[P, P, P, P, P, U, U],
                    &[K],
                    &[self.context, args[0], args[2], args[3], args[4], plan, site],
                )?[0];
                self.call_failure(status, call.fail)?;
                0
            }
            _ => unreachable!("writer operation selected by runtime_call"),
        })
    }
}
