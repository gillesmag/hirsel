//! The closing unit (P5): what the runtime archive takes from each module.
//!
//! `hirsel_profile` fixes the module's memory, stack and wire sizes;
//! `hirsel_entry_run` passes an entry its arguments, calls its D function or
//! runs its F function's frames to their end (W4.5), and hands back what it
//! returned: a product's frame adapter takes the entry cells and returns its
//! refusal kind to cell 0, and a gate harness's entry takes argument words and
//! publishes result words (`Boundary`). `hirsel_drop_dispatch` calls the
//! module's drop functions (D1, `drop.rs`). Each descriptor a module takes is
//! defined here (PROG-9).

use super::dform::{Code, ENTRY_STRIDE, OUTS, Plan, signature};
use super::*;
use hirsel_core_layout::compute_rt;

/// What one object's code names beside its functions: what it calls, and
/// the statics and unwrap programs it reads, each private to it (P2, P4).
#[derive(Default)]
pub(super) struct Unit {
    /// The functions the object calls, defined in it or not.
    pub declared: BTreeMap<String, FnSig>,
    /// The unwrap programs (W3.4), `u{n}` by first use in the object.
    unwraps: Vec<Vec<u8>>,
    /// The module statics the object reads, `data{n}` by first use.
    statics: Vec<StaticId>,
}

impl Unit {
    /// The global that holds static `id`.
    pub fn data(&mut self, id: StaticId) -> String {
        let n = match self.statics.iter().position(|&s| s == id) {
            Some(n) => n,
            None => {
                self.statics.push(id);
                self.statics.len() - 1
            }
        };
        format!("data{n}")
    }

    /// The global that holds `program`.
    pub fn unwrap_program(&mut self, program: Vec<u8>) -> String {
        let n = match self.unwraps.iter().position(|p| *p == program) {
            Some(n) => n,
            None => {
                self.unwraps.push(program);
                self.unwraps.len() - 1
            }
        };
        format!("u{n}")
    }
}

const BAD: Label = Label::plain("bad");
const DONE: Label = Label::plain("done");
/// The root frame, then the entry frame's header and cells (W4.1).
const ENTRY_BYTES: u64 = compute_rt::ROOT_FRAME_BYTES + ENTRY_STRIDE;

fn external(name: &'static str, ty: Type) -> Global {
    Global {
        name: name.into(),
        linkage: Linkage::External,
        constant: false,
        externally_initialized: false,
        ty,
        init: None,
        align: 8,
        absolute_symbol: false,
        section: None,
    }
}

fn private_bytes(name: String, mut bytes: Vec<u8>, align: u32) -> Global {
    // The NUL is the byte past the data every static has held.
    bytes.push(0);
    Global {
        name: name.into(),
        linkage: Linkage::Private,
        constant: true,
        externally_initialized: false,
        ty: Type::bytes(bytes.len() as u64),
        init: Some(Value::Bytes(bytes)),
        align: align.max(1),
        absolute_symbol: false,
        section: None,
    }
}

/// The runtime's fixed words, which every object declares.
pub(super) fn runtime_words(sink: &mut dyn Sink) {
    sink.global(&external(
        compute_rt::INVOCATION,
        Type::bytes(compute_rt::INVOCATION_BYTES),
    ));
    sink.global(&external(compute_rt::STEPS_NOW, Type::I64));
    sink.global(&external(compute_rt::NEXT_FRAME, Type::I32));
}

/// The read-only statics and unwrap programs `unit`'s code read, each
/// private to its object.
pub(super) fn statics(input: &Input<'_>, sink: &mut dyn Sink, unit: &Unit) {
    let module = input.module;
    for (n, id) in unit.statics.iter().enumerate() {
        let (align, bytes) =
            module.statics[id.index()].physical(PHYSICAL, &module.types, input.recipes);
        sink.global(&private_bytes(
            format!("data{n}"),
            bytes.into_owned(),
            align,
        ));
    }
    for (n, program) in unit.unwraps.iter().enumerate() {
        sink.global(&private_bytes(format!("u{n}"), program.clone(), 1));
    }
}

/// A static no compute build can hold: one bound only when its program runs.
pub(super) fn unbound(input: &Input<'_>) -> Lower<()> {
    for data in &input.module.statics {
        if let Static::Computed { constant, .. } = data {
            return Err(Lowering(format!("unbound compute constant {constant}")));
        }
    }
    Ok(())
}

/// An entry's boundary shape: its argument words, its result words, and under
/// `Boundary::Words` the size and alignment of the place its result goes to.
#[derive(Clone, Copy)]
struct Shape {
    args: usize,
    results: usize,
    place: Option<(u64, u64)>,
}

fn exported(input: &Input<'_>, f: FuncId) -> Lower<Shape> {
    let module = input.module;
    let function = &module.functions[f.index()];
    let sig = &module.signatures[function.signature.index()];
    let what = || module.render_instance(function.instance);
    if function.body.is_none() {
        return refuse(format!("entry {} has no body", what()));
    }
    if let Boundary::Frame { .. } = input.boundary {
        // A frame adapter's parameters are the entry cells; it returns the
        // refusal kind.
        if sig.dest.is_some()
            || sig.results != [Ty::Scalar(Scalar::U32)]
            || sig.params.len() > compute_rt::ENTRY_CELLS.len()
        {
            return Err(Lowering(format!("entry {} is no frame adapter", what())));
        }
        return Ok(Shape {
            args: sig.params.len(),
            results: 1,
            place: None,
        });
    }
    if sig.params.iter().any(|p| !matches!(p, Param::Value(_))) {
        return refuse(format!("entry {} takes a place", what()));
    }
    // A result returned in place goes to the closing unit's `entry_place`, as
    // a host caller's place is outside the run's heap.
    let place = match sig.dest {
        None => None,
        Some(t) => match &input.recipes[t.index()].layout {
            Layout::Fixed(layout) => Some((layout.size.max(1), layout.align.max(1))),
            _ => return refuse(format!("entry {} returns a compact place", what())),
        },
    };
    if sig.results.len() > OUTS.len() + 1 {
        return refuse(format!("entry {} has too many results", what()));
    }
    // The word boundary carries scalars; a packet crosses it only as a codec tuple.
    if sig
        .params
        .iter()
        .any(|p| matches!(p, Param::Value(Ty::Vector(_))))
        || sig.results.iter().any(|t| matches!(t, Ty::Vector(_)))
    {
        return refuse(format!("entry {} passes a packet", what()));
    }
    Ok(Shape {
        args: sig.params.len(),
        results: sig.results.len(),
        place,
    })
}

/// `activations[]` (W4.7): the root and entry frames, then the stack and its
/// cleanup reserve, one frame of each F function past them, the drop step's
/// frame, and the largest transfer.
fn activations_bytes(input: &Input<'_>, plan: &ModulePlan) -> Lower<u64> {
    let frame = &plan.frame;
    if !frame.any_f() {
        return Ok(ENTRY_BYTES);
    }
    let drops = if frame.classes.hook_drops.is_empty() {
        0
    } else {
        compute_rt::DROP_FRAME_STRIDE
    };
    let bytes = ENTRY_BYTES
        + u64::from(input.profile.stack_bytes)
        + u64::from(input.profile.cleanup_bytes)
        + plan.frame_bytes
        + drops
        + frame.max_transfer;
    if bytes > u64::from(u32::MAX) {
        return Err(Lowering(format!("{bytes} bytes of activations")));
    }
    Ok(bytes.next_multiple_of(compute_rt::FRAME_ALIGN))
}

/// Each descriptor taken (`<symbol>.desc`, hidden, as the partitions take
/// it): the code word, its padding, the identity's length and the
/// carrier's distance, the identity, then the revision carrier (PROG-9).
fn descriptors(input: &Input<'_>, plan: &ModulePlan, sink: &mut dyn Sink) -> Lower<()> {
    let module = input.module;
    for (&function, &identity) in &plan.descriptors {
        let bytes = module.statics[identity.index()]
            .literal_bytes()
            .ok_or_else(|| Lowering("a code identity without literal bytes".into()))?;
        let revision = match module.revision_root(function) {
            hirsel_core_ir::RevisionRoot::Item(root) => *input
                .revisions
                .get(&root)
                .ok_or_else(|| Lowering(format!("no revision of {}", root.definition)))?,
            hirsel_core_ir::RevisionRoot::Intrinsic(root) => {
                hirsel_core_ir::intrinsic_revision(&root)
            }
        };
        let length = bytes.len().max(1) as u64;
        let carrier = 24 + length.next_multiple_of(8);
        let mut identity = bytes.to_vec();
        identity.resize(length as usize, 0);
        let revision_ty = Type::Struct(vec![Type::I64, Type::bytes(32)], false);
        let fields = vec![
            (
                Type::Ptr,
                Value::global(plan.frame.code_name(module, function)),
            ),
            (Type::I32, int(0)),
            (Type::I64, int(bytes.len() as u64)),
            (Type::I64, int(carrier)),
            (Type::bytes(length), Value::Bytes(identity)),
            (
                revision_ty.clone(),
                Value::Struct {
                    packed: false,
                    fields: vec![
                        (Type::I64, int(32)),
                        (Type::bytes(32), Value::Bytes(revision.0.to_vec())),
                    ],
                },
            ),
        ];
        sink.global(&Global {
            name: plan.frame.descriptor(function).into(),
            linkage: Linkage::Hidden,
            constant: true,
            externally_initialized: false,
            ty: Type::Struct(fields.iter().map(|(t, _)| t.clone()).collect(), false),
            init: Some(Value::Struct {
                packed: false,
                fields,
            }),
            align: 8,
            absolute_symbol: false,
            section: None,
        });
    }
    Ok(())
}

pub(super) fn close(
    input: &Input<'_>,
    plan: &ModulePlan,
    sink: &mut dyn Sink,
    unit: &mut Unit,
) -> Lower<()> {
    let shapes: Vec<Shape> = input
        .exports
        .iter()
        .map(|&f| exported(input, f))
        .collect::<Lower<_>>()?;
    let max_args = shapes.iter().map(|s| s.args).max().unwrap_or(0) as u64;
    let max_results = shapes.iter().map(|s| s.results).max().unwrap_or(0) as u64;
    let place = shapes
        .iter()
        .filter_map(|s| s.place)
        .reduce(|(s, a), (t, b)| (s.max(t), a.max(b)));

    descriptors(input, plan, sink)?;
    let activations = activations_bytes(input, plan)?;
    let internal = |name: &'static str, ty: Type, constant: bool, align: u32| Global {
        name: name.into(),
        linkage: Linkage::Internal,
        constant,
        externally_initialized: false,
        ty,
        init: Some(Value::Zero),
        align,
        absolute_symbol: false,
        section: None,
    };
    // The step functions of every partition run on it (P4).
    sink.global(&Global {
        linkage: Linkage::Hidden,
        ..internal("activations", Type::bytes(activations), false, 16)
    });
    let (wire, map_key, packet_fixture) = match input.boundary {
        Boundary::Frame {
            input_bytes,
            roles,
            map_key,
            packet_fixture,
        } => {
            if roles.len() != shapes.len() {
                return Err(Lowering(format!(
                    "{} roles for {} entries",
                    roles.len(),
                    shapes.len()
                )));
            }
            sink.global(&Global {
                init: Some(Value::Bytes(roles.to_vec())),
                ..internal("entry_roles", Type::bytes(roles.len() as u64), true, 1)
            });
            (u64::from(input_bytes), map_key, packet_fixture)
        }
        Boundary::Words => {
            // Every entry is a call (role 0): no state, packets or steps.
            sink.global(&internal(
                "entry_roles",
                Type::bytes((shapes.len() as u64).max(1)),
                true,
                1,
            ));
            sink.global(&internal(
                "result_words",
                Type::words(max_results.max(1)),
                false,
                8,
            ));
            if let Some((size, align)) = place {
                sink.global(&internal(
                    "entry_place",
                    Type::bytes(size),
                    false,
                    align as u32,
                ));
            }
            ((8 * max_args).max(8), hashes_map_keys(input.module), false)
        }
    };
    let profile = &input.profile;
    let fields = vec![
        (Type::I64, int(profile.memory_bytes)),
        (Type::I32, int(profile.stack_bytes)),
        (Type::I32, int(profile.cleanup_bytes)),
        (Type::I32, int(wire)),
        (Type::I32, int(shapes.len() as u64)),
        (Type::Ptr, Value::global("entry_roles")),
        (Type::Ptr, Value::global("activations")),
        (Type::I32, int(activations)),
        (Type::I32, int(u64::from(map_key))),
        (Type::I32, int(u64::from(packet_fixture))),
        (Type::I32, int(0)),
    ];
    let ty = Type::Struct(fields.iter().map(|(t, _)| t.clone()).collect(), false);
    sink.global(&Global {
        name: compute_rt::PROFILE.into(),
        linkage: Linkage::External,
        constant: true,
        externally_initialized: false,
        ty,
        init: Some(Value::Struct {
            packed: false,
            fields,
        }),
        align: 8,
        absolute_symbol: false,
        section: None,
    });

    entry_run(input, &plan.frame, sink, unit, &shapes, max_results)?;

    super::drop::dispatch(input, &plan.frame, sink, unit)
}

/// Whether the module hashes map keys, so the runtime keys `hirsel_invocation`
/// from the run's map key (`profile.map_key`).
fn hashes_map_keys(module: &Module) -> bool {
    module
        .functions
        .iter()
        .filter_map(|f| f.body.as_ref())
        .any(|body| {
            body.calls
                .iter()
                .any(|c| matches!(c.callee, Callee::Runtime(op) if is_map(op)))
        })
}

/// `hirsel_entry_run(entry, frame)`. Under `Boundary::Words`, the entry's
/// argument words come from the source cell and its function's result words go
/// to the result cell; a wrong argument length is refusal kind 1 in cell 0.
/// Under `Boundary::Frame`, the entry's frame adapter takes the entry cells as
/// its parameters, in order, and its refusal kind goes to cell 0. A wrong
/// entry is refusal kind 1. An F entry's frame follows the entry frame, its
/// parent the root, and the frames run in turn until one names none next
/// (W4.5).
fn entry_run(
    input: &Input<'_>,
    plan: &Plan,
    sink: &mut dyn Sink,
    unit: &mut Unit,
    shapes: &[Shape],
    max_results: u64,
) -> Lower<()> {
    let module = input.module;
    let words = matches!(input.boundary, Boundary::Words);
    let attrs = FnAttrs {
        nounwind: true,
        ..FnAttrs::default()
    };
    let sig = FnSig::plain(Type::Void, [Type::I32, Type::I64]);
    sink.begin_function(
        "hirsel_entry_run",
        &sig,
        &[Local::Param(0), Local::Param(1)],
        &attrs,
    );
    let outs = (max_results.saturating_sub(1) as usize).min(OUTS.len());
    for name in &OUTS[..outs] {
        sink.alloca(Local::Named(name), &Type::I64, 8);
    }
    let mut c = Code {
        sink,
        unit,
        next: 0,
    };
    let frame: Value = Local::Param(1).into();
    let cell = |c: &mut Code<'_>, k: u64| {
        let at = c.bin(
            Binary::Add,
            &Type::I64,
            &frame,
            &int(compute_rt::FRAME_HEADER + compute_rt::FRAME_CELL * k),
        );
        c.cast(Cast::IntToPtr, &Type::I64, &at, &Type::Ptr)
    };
    let source_cell = cell(&mut c, 0);
    // The argument words and their length, under `Boundary::Words`.
    let source = words.then(|| {
        let source = c.load(&Type::I64, &source_cell, 8);
        let source = c.cast(Cast::IntToPtr, &Type::I64, &source, &Type::Ptr);
        let data = c.load(&Type::I32, &source, 4);
        let data = c.coerce(&data, &Type::I32, &Type::Ptr);
        let length_at = c.offset(&source, 8);
        let length = c.load(&Type::I64, &length_at, 8);
        (data, length)
    });
    // Argument `j` as a word: from the argument words, or from cell `j`.
    let argument = |c: &mut Code<'_>, j: usize| match &source {
        Some((data, _)) => {
            let at = c.offset(data, 8 * j as i128);
            c.load(&Type::I64, &at, 1)
        }
        None => {
            let at = cell(c, j as u64);
            c.load(&Type::I64, &at, 8)
        }
    };
    let arms: Vec<(i128, Label)> = (0..shapes.len())
        .map(|k| (k as i128, Label::new("entry", k)))
        .collect();
    c.effect(Operation::Switch(
        &Type::I32,
        &Local::Param(0).into(),
        BAD,
        &arms,
    ));

    for (k, (&f, shape)) in input.exports.iter().zip(shapes).enumerate() {
        let (nargs, nres) = (shape.args, shape.results);
        // The place, if any, is the callee's first parameter (cell 0 of an F
        // frame); argument word `j` is its parameter `j + skip`.
        let skip = usize::from(shape.place.is_some());
        c.block(Label::new("entry", k));
        if let Some((_, length)) = &source {
            let wrong = c.cmp(Predicate::Ne, &Type::I64, length, &int(8 * nargs as u64));
            let go = Label::new("args", k);
            c.cond(&wrong, BAD, go);
            c.block(go);
        }
        let step = plan.is_f(f);
        let callee_frame = c.bin(Binary::Add, &Type::I64, &frame, &int(ENTRY_STRIDE));
        let callee_at = c.cast(Cast::IntToPtr, &Type::I64, &callee_frame, &Type::Ptr);
        let mut first = None;
        if step {
            let resume = Value::global(plan.step_entry(f));
            let resume = c.cast(Cast::PtrToInt, &Type::Ptr, &resume, &Type::I32);
            c.store(&Type::I32, &resume, &callee_at, 4);
            let root = c.bin(
                Binary::Sub,
                &Type::I64,
                &frame,
                &int(compute_rt::ROOT_FRAME_BYTES),
            );
            let root = c.cast(Cast::Trunc, &Type::I64, &root, &Type::I32);
            let at = c.offset(&callee_at, compute_rt::FRAME_PARENT as i128);
            c.store(&Type::I32, &root, &at, 4);
            let at = c.offset(&callee_at, compute_rt::FRAME_PC as i128);
            c.store(&Type::I32, &int(0), &at, 4);
            let at = c.offset(&callee_at, compute_rt::FRAME_CALLER_SITE as i128);
            c.store(&Type::I64, &int(0), &at, 8);
            let cell_at = |c: &mut Code<'_>, j: usize| {
                c.offset(
                    &callee_at,
                    (compute_rt::FRAME_HEADER + compute_rt::FRAME_CELL * j as u64) as i128,
                )
            };
            if skip == 1 {
                let place = Value::global("entry_place");
                let place = c.coerce(&place, &Type::Ptr, &Type::I64);
                let to = cell_at(&mut c, 0);
                c.store(&Type::I64, &place, &to, 8);
            }
            for j in 0..nargs {
                let word = argument(&mut c, j);
                let to = cell_at(&mut c, j + skip);
                c.store(&Type::I64, &word, &to, 8);
            }
            let next = Value::global(compute_rt::NEXT_FRAME);
            let start = c.cast(Cast::Trunc, &Type::I64, &callee_frame, &Type::I32);
            c.store(&Type::I32, &start, &next, 4);
            let (run, ran) = (Label::new("run", k), Label::new("ran", k));
            let step_k = Label::new("step", k);
            c.br(run);
            c.block(run);
            let now = c.load(&Type::I32, &next, 4);
            let end = c.cmp(Predicate::Eq, &Type::I32, &now, &int(0));
            c.cond(&end, ran, step_k);
            c.block(step_k);
            let at = c.coerce(&now, &Type::I32, &Type::Ptr);
            let resume = c.load(&Type::I32, &at, 4);
            let code = c.coerce(&resume, &Type::I32, &Type::Ptr);
            let word = c.zext(&Type::I32, &now, &Type::I64);
            let sig = FnSig::plain(Type::Void, [Type::I64]);
            let attrs = CallAttrs::default();
            c.effect(Operation::Call(&sig, &code, &[word], &attrs));
            c.br(run);
            c.block(ran);
        } else {
            let site = plan.takes_site(module, f);
            let callee = signature(module, f, site);
            let mut args = Vec::with_capacity(callee.params.len());
            if skip == 1 {
                args.push(Value::global("entry_place"));
            }
            for j in 0..nargs {
                let word = argument(&mut c, j);
                let want = callee.params[j + skip].ty.clone();
                args.push(c.coerce(&word, &Type::I64, &want));
            }
            for name in OUTS.iter().take(nres.saturating_sub(1)) {
                args.push(Local::Named(name).into());
            }
            if site {
                args.push(int(0));
            }
            first = c.call_named(&plan.name(f), callee, &args);
        }
        // A stop or a failure is the runtime's to publish.
        let status_at = c.invocation(compute_rt::INVOCATION_STATUS);
        let status = c.load(&Type::I32, &status_at, 4);
        let failed_at = c.invocation(compute_rt::INVOCATION_FAILED);
        let failed = c.load(&Type::I32, &failed_at, 4);
        let ended = c.bin(Binary::Or, &Type::I32, &status, &failed);
        let ended = c.cmp(Predicate::Ne, &Type::I32, &ended, &int(0));
        let ok = Label::new("returned", k);
        c.cond(&ended, DONE, ok);
        c.block(ok);
        if !words {
            // The adapter's `u32`: its refusal kind, 0 when it wrote a result.
            let kind = match first {
                Some(kind) => kind,
                None => {
                    let at = callee_at_cell(&mut c, &callee_at, 0);
                    c.load(&Type::I32, &at, 8)
                }
            };
            let kind = c.zext(&Type::I32, &kind, &Type::I64);
            c.store(&Type::I64, &kind, &source_cell, 8);
            c.br(DONE);
            continue;
        }
        let sig = &module.signatures[module.functions[f.index()].signature.index()];
        let words = Value::global("result_words");
        for (j, &t) in sig.results.iter().enumerate() {
            if step {
                let from = callee_at_cell(&mut c, &callee_at, j as u64);
                let word = c.load(&Type::I64, &from, 8);
                let at = c.offset(&words, 8 * j as i128);
                c.store(&Type::I64, &word, &at, 8);
                continue;
            }
            let x = if j == 0 {
                first.clone().unwrap()
            } else {
                c.load(&ty(t), &Local::Named(OUTS[j - 1]).into(), 8)
            };
            let word = c.coerce(&x, &ty(t), &Type::I64);
            let at = c.offset(&words, 8 * j as i128);
            c.store(&Type::I64, &word, &at, 8);
        }
        let result_cell = cell(&mut c, 2);
        let result = c.load(&Type::I64, &result_cell, 8);
        let result = c.cast(Cast::IntToPtr, &Type::I64, &result, &Type::Ptr);
        let address = c.cast(Cast::PtrToInt, &Type::Ptr, &words, &Type::I32);
        c.store(&Type::I32, &address, &result, 8);
        let at = c.offset(&result, 8);
        c.store(&Type::I64, &int(8 * nres as u64), &at, 8);
        let at = c.offset(&result, 16);
        c.store(&Type::I64, &int(0), &at, 8);
        c.store(&Type::I64, &int(0), &source_cell, 8);
        c.br(DONE);
    }
    c.block(BAD);
    c.store(&Type::I64, &int(1), &source_cell, 8);
    c.br(DONE);
    c.block(DONE);
    c.effect(Operation::Return(None));
    c.sink.end_function();
    Ok(())
}

/// Cell `j` of the F entry frame at `frame`.
fn callee_at_cell(c: &mut Code<'_>, frame: &Value, j: u64) -> Value {
    c.offset(
        frame,
        (compute_rt::FRAME_HEADER + compute_rt::FRAME_CELL * j) as i128,
    )
}
