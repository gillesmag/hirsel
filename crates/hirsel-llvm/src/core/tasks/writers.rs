use super::*;

impl FunctionEmitter<'_> {
    pub(super) fn writer_call(
        &mut self,
        op: RtOp,
        signature: SigId,
        args: &[Value],
        at: Value,
    ) -> Vec<Value> {
        let p = |v: &Value| ptr(v.clone());
        let u = |v: &Value| word(v.clone());
        match op {
            RtOp::WriterPush { .. } | RtOp::WriterScalar => {
                let (entry, input) = if op == RtOp::WriterScalar {
                    (hirsel_core_writer_scalar, arg(Type::I32, args[2].clone()))
                } else {
                    (hirsel_core_writer_push, p(&args[2]))
                };
                self.native_call(
                    entry,
                    &[K],
                    &[ptr(CONTEXT), p(&args[0]), input, p(&args[3]), u(&at)],
                )
            }
            RtOp::FinishBuilder { trim, .. } => self.native_call(
                hirsel_core_finish_builder,
                &[],
                &[
                    p(&args[0]),
                    p(&args[1]),
                    p(&args[2]),
                    u(&int(u64::from(trim))),
                ],
            ),
            RtOp::BuildStream { callback, output } => {
                let plan =
                    hirsel_core_ir::writer_build(self.module, self.recipes, callback, output)
                        .expect("checked root writer");
                let id = self.native_call(hirsel_core_dest_id, &[U], &[]).remove(0);
                self.native_call(
                    hirsel_core_build_stream,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        u(&args[2]),
                        p(&args[3]),
                        u(&int(plan.callback)),
                        u(&int(plan.result)),
                        u(&id),
                        u(&at),
                    ],
                )
            }
            RtOp::WriterAppend { callback } => {
                let plan = hirsel_core_ir::writer_callback(self.module, self.recipes, callback)
                    .expect("checked writer callback")
                    .plan();
                self.native_call(
                    hirsel_core_writer_append,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        p(&args[2]),
                        p(&args[3]),
                        u(&int(plan)),
                        u(&at),
                    ],
                )
            }
            RtOp::WriterEmitLeaf(s) => self.native_call(
                hirsel_core_writer_emit_leaf,
                &[K],
                &[
                    ptr(CONTEXT),
                    p(&args[0]),
                    p(&args[2]),
                    p(&args[3]),
                    p(&args[4]),
                    p(&args[5]),
                    u(&int(s.writer_leaf_code())),
                    u(&at),
                ],
            ),
            RtOp::WriterCloseText => self.native_call(
                hirsel_core_writer_close_text,
                &[K],
                &[
                    ptr(CONTEXT),
                    p(&args[0]),
                    p(&args[2]),
                    p(&args[3]),
                    p(&args[4]),
                    u(&at),
                ],
            ),
            RtOp::WriterCloseSequence { row } => {
                let table = hirsel_core_layout::writer::extent::close_table(
                    &self.module.types,
                    self.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                )
                .expect("checked writer sequence extent");
                let (name, len) = self.constant_bytes("sequence_extent", table);
                self.native_call(
                    hirsel_core_writer_close_sequence,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[2]),
                        p(&args[3]),
                        p(&args[4]),
                        ptr(Value::global(name)),
                        u(&int(len)),
                        u(&at),
                    ],
                )
            }
            RtOp::LocatorElement { input: row, output } => {
                let table = hirsel_core_layout::writer::element::table(
                    &self.module.types,
                    self.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                    hirsel_core_layout::TypeRef(output.0),
                )
                .expect("checked sequence element projection");
                let (name, len) = self.constant_bytes("locator_element", table);
                self.native_call(
                    hirsel_core_locator_element,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        u(&args[2]),
                        ptr(Value::global(name)),
                        u(&int(len)),
                        u(&at),
                    ],
                )
            }
            RtOp::LocatorField {
                input: row,
                output,
                case,
                field,
            } => {
                let table = hirsel_core_layout::writer::projection::table(
                    &self.module.types,
                    self.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                    hirsel_core_layout::TypeRef(output.0),
                    case,
                    field,
                )
                .expect("checked compact field projection");
                let (name, len) = self.constant_bytes("locator_field", table);
                self.native_call(
                    hirsel_core_locator_field,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        ptr(Value::global(name)),
                        u(&int(len)),
                        u(&at),
                    ],
                )
            }
            RtOp::SequenceOffsets { input: row, .. } => {
                let table = hirsel_core_layout::writer::extent::offsets_table(
                    &self.module.types,
                    self.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                )
                .expect("checked SeqIndex source extent");
                let (name, len) = self.constant_bytes("index_extent", table);
                self.native_call(
                    hirsel_core_sequence_offsets,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        p(&args[2]),
                        ptr(Value::global(name)),
                        u(&int(len)),
                        u(&at),
                    ],
                )
            }
            RtOp::CloneLocator { row } => {
                let table = hirsel_core_layout::writer::clone::clone_table(
                    &self.module.types,
                    self.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                )
                .expect("checked locator clone extent");
                let (name, len) = self.constant_bytes("clone_extent", table);
                self.native_call(
                    hirsel_core_clone_locator,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        p(&args[2]),
                        ptr(Value::global(name)),
                        u(&int(len)),
                        u(&at),
                    ],
                )
            }
            RtOp::WriterCompleted { output } => {
                let table = hirsel_core_layout::writer::extent::lookup_table(
                    &self.module.types,
                    self.recipes,
                    hirsel_core_layout::TypeRef(output.0),
                )
                .expect("checked writer element extent");
                let (name, len) = self.constant_bytes("writer_extent", table);
                self.native_call(
                    hirsel_core_writer_completed,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        u(&args[3]),
                        ptr(Value::global(name)),
                        u(&int(len)),
                        u(&at),
                    ],
                )
            }
            RtOp::WriterPlain { input, last, .. } => {
                let stride = hirsel_core_layout::writer::extent::plain_stride(
                    &self.module.types,
                    self.recipes,
                    hirsel_core_layout::TypeRef(input.0),
                )
                .expect("checked plain writer element");
                self.native_call(
                    hirsel_core_writer_plain,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        u(&args[3]),
                        u(&int(u64::from(last))),
                        u(&int(stride)),
                        u(&at),
                    ],
                )
            }
            RtOp::WriterLast { .. } => self.native_call(
                hirsel_core_writer_last,
                &[K],
                &[ptr(CONTEXT), p(&args[0]), p(&args[1]), u(&at)],
            ),
            RtOp::TextCopyIn { .. } => self.native_call(
                hirsel_core_text_copy_in,
                &[K],
                &[ptr(CONTEXT), p(&args[0]), p(&args[1]), p(&args[2]), u(&at)],
            ),
            RtOp::SealBuilder { .. } => self.native_call(
                hirsel_core_seal_builder,
                &[K],
                &[
                    ptr(CONTEXT),
                    p(&args[0]),
                    p(&args[1]),
                    u(&args[3]),
                    u(&args[4]),
                    u(&args[5]),
                    u(&args[6]),
                    u(&args[7]),
                    u(&at),
                ],
            ),
            RtOp::FreezeSpan { .. } => self.native_call(
                hirsel_core_freeze_span,
                &[K],
                &[ptr(CONTEXT), p(&args[0]), p(&args[1]), u(&at)],
            ),
            RtOp::LocatorStep { input: row, output } => {
                let table = hirsel_core_layout::writer::element::table(
                    &self.module.types,
                    self.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                    hirsel_core_layout::TypeRef(output.0),
                )
                .expect("checked sequence step projection");
                let (name, len) = self.constant_bytes("locator_step", table);
                self.native_call(
                    hirsel_core_locator_step,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        p(&args[2]),
                        ptr(Value::global(name)),
                        u(&int(len)),
                        u(&at),
                    ],
                )
            }
            RtOp::SeqIndexElement { input: row, output } => {
                let table = hirsel_core_layout::writer::element::seq_index_table(
                    &self.module.types,
                    self.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                    hirsel_core_layout::TypeRef(output.0),
                )
                .expect("checked SeqIndex element projection");
                let (name, len) = self.constant_bytes("seq_index_element", table);
                self.native_call(
                    hirsel_core_seq_index_element,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        u(&args[2]),
                        ptr(Value::global(name)),
                        u(&int(len)),
                        u(&at),
                    ],
                )
            }
            RtOp::WriterEmitPlain { input } => {
                let sig = &self.module.signatures[signature.index()];
                let hirsel_core_ir::Param::Own(pt) = sig.params[0] else {
                    unreachable!("checked plain writer target");
                };
                let hirsel_core_ir::Pointee::Writer(ref target) = self.module.pointees[pt.index()]
                else {
                    unreachable!("checked plain writer pointee");
                };
                let table = hirsel_core_layout::writer::encode::value_table(
                    &self.module.types,
                    self.recipes,
                    target,
                    hirsel_core_layout::TypeRef(input.0),
                )
                .expect("checked plain writer encoding");
                let (name, len) = self.constant_bytes("writer_emit_plain", table);
                self.native_call(
                    hirsel_core_writer_emit_plain,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[2]),
                        p(&args[3]),
                        p(&args[4]),
                        p(&args[5]),
                        ptr(Value::global(name)),
                        u(&int(len)),
                        u(&at),
                    ],
                )
            }
            RtOp::WriterCase { row, case } => {
                let plan = hirsel_core_layout::writer::encode::record_plan(
                    &self.module.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .expect("checked compact variant plan")
                .encode();
                self.native_call(
                    hirsel_core_writer_case,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[2]),
                        u(&int(plan)),
                        u(&at),
                    ],
                )
            }
            RtOp::WriterField {
                row,
                case,
                field,
                callback,
            } => {
                let rec = hirsel_core_layout::writer::encode::record_plan(
                    &self.module.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .expect("checked compact record plan")
                .encode();
                let cb = hirsel_core_ir::writer_callback(self.module, self.recipes, callback)
                    .expect("checked writer field callback")
                    .plan();
                self.native_call(
                    hirsel_core_writer_field,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        p(&args[2]),
                        p(&args[3]),
                        u(&int(rec)),
                        u(&int(u64::from(field))),
                        u(&int(cb)),
                        u(&at),
                    ],
                )
            }
            RtOp::WriterFieldScalar {
                row,
                case,
                field,
                scalar,
            } => {
                let rec = hirsel_core_layout::writer::encode::record_plan(
                    &self.module.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .expect("checked compact record plan")
                .encode();
                self.native_call(
                    hirsel_core_writer_field_scalar,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[2]),
                        p(&args[3]),
                        u(&int(rec)),
                        u(&int(u64::from(field))),
                        u(&int(scalar.writer_leaf_code())),
                        u(&at),
                    ],
                )
            }
            RtOp::WriterFieldValue {
                row,
                case,
                field,
                input,
            } => {
                let rec = hirsel_core_layout::writer::encode::record_plan(
                    &self.module.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .expect("checked compact record plan")
                .encode();
                let table = hirsel_core_layout::writer::encode::field_table(
                    &self.module.types,
                    self.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                    field,
                    hirsel_core_layout::TypeRef(input.0),
                )
                .expect("checked compact field value encoding");
                let (name, len) = self.constant_bytes("writer_field_value", table);
                self.native_call(
                    hirsel_core_writer_field_value,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[2]),
                        p(&args[3]),
                        u(&int(rec)),
                        u(&int(u64::from(field))),
                        ptr(Value::global(name)),
                        u(&int(len)),
                        u(&at),
                    ],
                )
            }
            RtOp::WriterFinishRecord { row, case } => {
                let plan = hirsel_core_layout::writer::encode::record_plan(
                    &self.module.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .expect("checked compact record plan")
                .encode();
                self.native_call(
                    hirsel_core_writer_finish_record,
                    &[K],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[2]),
                        p(&args[3]),
                        p(&args[4]),
                        u(&int(plan)),
                        u(&at),
                    ],
                )
            }
            _ => unreachable!("writer operation selected by runtime_call"),
        }
    }
}
