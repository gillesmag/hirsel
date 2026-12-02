//! Numeric core calls in a rigid body retain an operation and type recipes.
//! Instances emit those operations at the call site using published scalar carriage.
use super::*;
use hirsel_core_layout::Body as ShapeBody;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum NumericOp {
    Arithmetic(ArithMode, ArithOp),
    Binary(BinaryOp),
    Unary(UnaryOp),
    Compare(CompareOp),
    ScalarUnary(hirsel_core_ir::ScalarUnaryOp),
    Convert(ConvertMode),
    MulAdd,
    Literal,
    IntegerAbs,
    FloatBits,
    WrappingNeg,
    Shift(Shift),
    Count(hirsel_core_ir::ScalarUnaryOp),
    ToInt,
    TotalOrder,
    Narrow,
    TryNarrow,
}
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Shift {
    Left,
    RotateLeft,
    RotateRight,
}

pub(super) const INTEGERS: [Scalar; 8] = [
    Scalar::I8,
    Scalar::U8,
    Scalar::I16,
    Scalar::U16,
    Scalar::I32,
    Scalar::U32,
    Scalar::I64,
    Scalar::U64,
];
pub(super) const FLOATS: [Scalar; 2] = [Scalar::F32, Scalar::F64];

use hirsel_core_ir::ScalarUnaryOp as U;

// Each checked operation has one marker identity. Core intrinsics are resolved by
// package, module and definition. Operator markers can only be emitted by the parser's checker.
const OPERATIONS: &[(&str, &str, NumericOp)] = &[
    ("float", "sqrt", NumericOp::ScalarUnary(U::Sqrt)),
    ("float", "abs", NumericOp::ScalarUnary(U::Abs)),
    ("float", "floor", NumericOp::ScalarUnary(U::Floor)),
    ("float", "ceil", NumericOp::ScalarUnary(U::Ceil)),
    ("float", "trunc", NumericOp::ScalarUnary(U::Trunc)),
    ("float", "round", NumericOp::ScalarUnary(U::Round)),
    ("float", "round_even", NumericOp::ScalarUnary(U::RoundEven)),
    ("float", "eq", NumericOp::Compare(CompareOp::Eq)),
    ("float", "lt", NumericOp::Compare(CompareOp::Lt)),
    ("float", "le", NumericOp::Compare(CompareOp::Le)),
    ("float", "gt", NumericOp::Compare(CompareOp::Gt)),
    ("float", "ge", NumericOp::Compare(CompareOp::Ge)),
    ("float", "total_order", NumericOp::TotalOrder),
    ("float", "mul_add", NumericOp::MulAdd),
    (
        "float",
        "from_int",
        NumericOp::Convert(ConvertMode::IntToFloat),
    ),
    ("float", "to_int", NumericOp::ToInt),
    ("int", "abs", NumericOp::IntegerAbs),
    ("int", "wrapping_neg", NumericOp::WrappingNeg),
    ("int", "wrapping_shl", NumericOp::Shift(Shift::Left)),
    ("int", "rotate_left", NumericOp::Shift(Shift::RotateLeft)),
    ("int", "rotate_right", NumericOp::Shift(Shift::RotateRight)),
    ("int", "swap_bytes", NumericOp::ScalarUnary(U::SwapBytes)),
    ("int", "leading_zeros", NumericOp::Count(U::LeadingZeros)),
    ("int", "trailing_zeros", NumericOp::Count(U::TrailingZeros)),
    ("int", "count_ones", NumericOp::Count(U::CountOnes)),
    ("int", "widen", NumericOp::Convert(ConvertMode::Widen)),
    ("int", "truncate", NumericOp::Convert(ConvertMode::Truncate)),
    ("int", "narrow", NumericOp::Narrow),
    ("int", "try_narrow", NumericOp::TryNarrow),
    (
        "int",
        "checked_add",
        NumericOp::Arithmetic(ArithMode::Checked, ArithOp::Add),
    ),
    (
        "int",
        "checked_sub",
        NumericOp::Arithmetic(ArithMode::Checked, ArithOp::Sub),
    ),
    (
        "int",
        "checked_mul",
        NumericOp::Arithmetic(ArithMode::Checked, ArithOp::Mul),
    ),
    (
        "int",
        "checked_div",
        NumericOp::Arithmetic(ArithMode::Checked, ArithOp::Div),
    ),
    (
        "int",
        "wrapping_add",
        NumericOp::Arithmetic(ArithMode::Wrapping, ArithOp::Add),
    ),
    (
        "int",
        "wrapping_sub",
        NumericOp::Arithmetic(ArithMode::Wrapping, ArithOp::Sub),
    ),
    (
        "int",
        "wrapping_mul",
        NumericOp::Arithmetic(ArithMode::Wrapping, ArithOp::Mul),
    ),
    (
        "int",
        "saturating_add",
        NumericOp::Arithmetic(ArithMode::Saturating, ArithOp::Add),
    ),
    (
        "int",
        "saturating_sub",
        NumericOp::Arithmetic(ArithMode::Saturating, ArithOp::Sub),
    ),
    (
        "int",
        "saturating_mul",
        NumericOp::Arithmetic(ArithMode::Saturating, ArithOp::Mul),
    ),
    ("op", "add", NumericOp::Binary(BinaryOp::Add)),
    ("op", "sub", NumericOp::Binary(BinaryOp::Sub)),
    ("op", "mul", NumericOp::Binary(BinaryOp::Mul)),
    ("op", "div", NumericOp::Binary(BinaryOp::Div)),
    ("op", "rem", NumericOp::Binary(BinaryOp::Rem)),
    ("op", "shl", NumericOp::Binary(BinaryOp::Shl)),
    ("op", "shr", NumericOp::Binary(BinaryOp::Shr)),
    ("op", "and", NumericOp::Binary(BinaryOp::BitAnd)),
    ("op", "or", NumericOp::Binary(BinaryOp::BitOr)),
    ("op", "xor", NumericOp::Binary(BinaryOp::BitXor)),
    ("op", "complement", NumericOp::Unary(UnaryOp::BitNot)),
    ("op", "neg", NumericOp::Unary(UnaryOp::Neg)),
    ("op", "ne", NumericOp::Compare(CompareOp::Ne)),
    ("op", "literal", NumericOp::Literal),
    ("op", "float_bits", NumericOp::FloatBits),
];

impl NumericOp {
    pub(super) fn named(path: &DefPath) -> Option<Self> {
        if !path.package_is("core", "1") {
            return None;
        }
        let [module] = path.0.modules.as_slice() else {
            return None;
        };
        if module != "int" && module != "float" {
            return None;
        }
        OPERATIONS
            .iter()
            .find(|(m, n, _)| module.as_str() == *m && path.0.name == *n)
            .map(|(_, _, op)| *op)
    }
    pub(super) fn marker(self) -> Option<String> {
        OPERATIONS
            .iter()
            .find(|(_, _, op)| *op == self)
            .map(|(m, n, _)| format!("${m}_{n}"))
    }
    pub(super) fn may_fail(self) -> bool {
        matches!(
            self,
            Self::Binary(
                BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Rem
                    | BinaryOp::Shl
                    | BinaryOp::Shr
            ) | Self::Narrow
                | Self::IntegerAbs
                | Self::Shift(Shift::Left)
        )
    }
    pub(super) fn optional(self) -> bool {
        matches!(
            self,
            Self::TryNarrow | Self::Arithmetic(ArithMode::Checked, _)
        )
    }
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn konst(&mut self, t: Ty, bits: u64, n: NodeId) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let result = self.value(t);
        if bits == 1 && t == Ty::Scalar(Scalar::U64) {
            self.growth.recent_one = Some(result);
        }
        self.inst(Inst::Const { result, bits }, n);
        Some(result)
    }
    pub(super) fn rigid_literal(
        &mut self,
        n: NodeId,
        ty: TyId,
        family: &[Scalar],
    ) -> (TyId, Option<ValueId>) {
        let mut words = Vec::with_capacity(family.len());
        for &s in family {
            let Some(bits) = self.literal_word(n, s) else {
                return (ERROR, None);
            };
            words.push((s, bits));
        }
        (
            ty,
            self.numeric_site(numeric_glue::NumericOp::Literal, &[], &[], ty, words, n),
        )
    }
    pub(super) fn numeric_family(&self, ty: TyId) -> Option<&'static [Scalar]> {
        if !matches!(self.t.kind(ty), TyKind::Param(_)) {
            return None;
        }
        let bounds = has_bounds(&self.p.decls, &self.t, ty, &self.params);
        if bounds & INTEGER != 0 {
            Some(&INTEGERS)
        } else if bounds & FLOAT != 0 {
            Some(&FLOATS)
        } else {
            None
        }
    }

    pub(super) fn range_comparison(
        &mut self,
        rigid: bool,
        ty: TyId,
        op: CompareOp,
        left: ValueId,
        right: ValueId,
        n: NodeId,
    ) -> ValueId {
        if rigid {
            self.numeric_site(
                numeric_glue::NumericOp::Compare(op),
                &[ty, ty],
                &[Some(left), Some(right)],
                BOOL,
                vec![],
                n,
            )
            .expect("live integer range")
        } else {
            let result = self.value(Ty::Scalar(Scalar::Bool));
            self.inst(
                Inst::Compare {
                    result,
                    op,
                    left,
                    right,
                },
                n,
            );
            result
        }
    }
    pub(super) fn numeric_intrinsic(
        &mut self,
        op: NumericOp,
        f: usize,
        tys: &[TyId],
        vals: &[Option<ValueId>],
        n: NodeId,
    ) -> Option<ValueId> {
        let g = &self.p.fns[f];
        if tys.contains(&ERROR) {
            return None;
        }
        if matches!(
            op,
            NumericOp::Convert(ConvertMode::Widen | ConvertMode::Truncate)
        ) {
            let members = |ty| {
                self.numeric_family(ty)
                    .map(<[_]>::to_vec)
                    .or_else(|| match self.t.kind(ty) {
                        TyKind::Scalar(s) => Some(vec![*s]),
                        _ => None,
                    })
            };
            let inputs = members(tys[0])?;
            let outputs = members(tys[1])?;
            for input in inputs {
                for &output in &outputs {
                    if tys[0] == tys[1] && input != output {
                        continue;
                    }
                    let (signed, width) = Ty::Scalar(input).int()?;
                    let (ts, b) = Ty::Scalar(output).int()?;
                    let valid = if op == NumericOp::Convert(ConvertMode::Widen) {
                        (signed == ts && width <= b) || (!signed && ts && width < b)
                    } else {
                        b <= width
                    };
                    if !valid {
                        self.refuse(
                            "SEM-1",
                            n,
                            if op == NumericOp::Convert(ConvertMode::Widen) {
                                format!("not every `{}` fits `{}`", input.name(), output.name())
                            } else {
                                format!("`{}` is wider than `{}`", output.name(), input.name())
                            },
                        );
                        return None;
                    }
                }
            }
        }
        let params = g
            .params
            .iter()
            .map(|p| subst(&mut self.t, p.ty, tys))
            .collect::<Vec<_>>();
        let result = subst(&mut self.t, g.result, tys);
        if tys.iter().any(|&t| has_param(&self.t, t)) {
            return self.numeric_site(op, &params, vals, result, vec![], n);
        }
        if !self.live() {
            return None;
        }
        let args = vals.iter().copied().collect::<Option<Vec<_>>>()?;
        let rep = self.rep_at(result, n)?;
        let (out, ret) = match rep {
            Rep::Scalar(t) => {
                let v = self.value(t);
                (numeric_lower::Output::Value(v), Some(v))
            }
            Rep::Place(row) => {
                let to = self.new_slot(PlaceTy::Declared(row), n);
                (numeric_lower::Output::Place(to, row), None)
            }
            Rep::None => return None,
        };
        let fail = op.may_fail().then(|| self.fail_to(n)).flatten();
        let anchor = self.anchor(n);
        let mut code = numeric_lower::Code {
            current: self.cur?,
            anchor,
            fail,
            body: &mut self.b,
            open: &mut self.open,
            anchors: &mut self.open_anchors,
        };
        code.lower(&self.e.module, op, &args, out, &[]);
        self.cur = Some(code.current);
        match out {
            numeric_lower::Output::Place(to, _) => Some(self.pointer(to, n)),
            _ => ret,
        }
    }

    pub(super) fn numeric_site(
        &mut self,
        op: NumericOp,
        operands: &[TyId],
        vals: &[Option<ValueId>],
        result: TyId,
        words: Vec<(Scalar, u64)>,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let result_row = self.e.type_row(self.p, &mut self.t, result)?;
        let mut rows = Vec::with_capacity(operands.len() + 1);
        let mut params = Vec::with_capacity(operands.len());
        for &ty in operands {
            let row = self.e.type_row(self.p, &mut self.t, ty)?;
            rows.push(row);
            params.push(Param::Address {
                place: PlaceTy::Declared(row),
                loan: Loan::View,
            });
        }
        rows.push(result_row);
        let key = InstanceKey {
            definition: DefPath::core(&format!("numeric.{}", op.marker()?)),
            arguments: rows.clone(),
            dictionaries: vec![],
        };
        let function = self.e.add_function_abi(
            key,
            Signature::new(params, vec![], Some(result_row)),
            scalar_abi::SignatureAbi {
                params: vec![true; operands.len()],
                result: !(op.optional() || matches!(op, NumericOp::ToInt | NumericOp::TotalOrder)),
                indirect: false,
            },
        );
        self.e
            .generic_calls
            .entry(function)
            .or_insert_with(|| GenericCall {
                operation: None,
                dictionaries: vec![],
            });
        let out = self.new_slot(PlaceTy::Declared(result_row), n);
        let mut args = vec![Arg::Address(out)];
        for ((&ty, &v), &row) in operands.iter().zip(vals).zip(&rows) {
            let value = v?;
            let at = match self.rep_at(ty, n)? {
                Rep::Place(_) => {
                    self.address(AddressBase::Value(value), &[], PlaceTy::Declared(row), n)
                }
                Rep::Scalar(s) => {
                    let at = self.new_slot(PlaceTy::Declared(row), n);
                    let field = self.address(
                        AddressBase::Address(at),
                        &[Step::Field(0)],
                        PlaceTy::Value(s),
                        n,
                    );
                    self.inst(
                        Inst::Store {
                            address: field,
                            value,
                        },
                        n,
                    );
                    at
                }
                Rep::None => return None,
            };
            args.push(Arg::Address(at));
        }
        let signature = self.e.source_signature(function);
        let args = PoolRange::push(&mut self.b.pools.args, args);
        let fail = self.fail_to(n);
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Direct(function),
            signature,
            args,
            results: PoolRange::EMPTY,
            fail,
            cold: false,
        });
        self.numeric_sites.push(scalar_abi::NumericSite {
            call,
            next_block: self.b.blocks.len() as u32,
            op,
            words,
        });
        self.inst(Inst::Call { call }, n);
        match self.rep_at(result, n)? {
            Rep::Scalar(ty) => {
                let field = self.address(
                    AddressBase::Address(out),
                    &[Step::Field(0)],
                    PlaceTy::Value(ty),
                    n,
                );
                Some(self.read_bits(field, ty, n))
            }
            Rep::Place(_) => {
                let value = self.pointer(out, n);
                self.temp(result, Some(value));
                Some(value)
            }
            Rep::None => None,
        }
    }
}

pub(super) fn scalar_row(row: &hirsel_core_layout::Shape, scalar: Scalar) -> bool {
    row.name == scalar.name()
        && row.carried == Carried::Value(Ty::Scalar(scalar))
        && matches!(&row.body, ShapeBody::Record(fields) if matches!(fields.as_slice(), [field] if field.ty == FieldTy::Scalar(scalar)))
}

pub(super) fn variant_row(row: &hirsel_core_layout::Shape, cases: &[(&str, usize)]) -> bool {
    matches!(&row.body, ShapeBody::Variant(actual) if actual.len() == cases.len() &&
        actual.iter().zip(cases).all(|(case, &(name, arity))| case.name == name && case.fields.len() == arity))
}

pub(super) fn payload(module: &Module, row: TypeId, case: u32) -> Option<(Scalar, Vec<Step>)> {
    let ShapeBody::Variant(cases) = &module.types.get(row.index())?.body else {
        return None;
    };
    let [field] = cases.get(case as usize)?.fields.as_slice() else {
        return None;
    };
    let mut steps = vec![Step::CaseField { case, field: 0 }];
    let scalar = match field.ty {
        FieldTy::Scalar(s) => s,
        FieldTy::Inline(id) => {
            let row = module.types.get(id.0 as usize)?;
            let Carried::Value(Ty::Scalar(s)) = row.carried else {
                return None;
            };
            if !scalar_row(row, s) {
                return None;
            }
            steps.push(Step::Field(0));
            s
        }
        _ => return None,
    };
    Some((scalar, steps))
}
pub(super) fn error_row(module: &Module, row: TypeId) -> Option<TypeId> {
    let ShapeBody::Variant(cases) = &module.types.get(row.index())?.body else {
        return None;
    };
    let [error] = cases.get(1)?.fields.as_slice() else {
        return None;
    };
    let FieldTy::Inline(id) = error.ty else {
        return None;
    };
    let row = module.types.get(id.0 as usize)?;
    (row.name == "core@1/core/FloatError" && variant_row(row, &[("NaN", 0), ("OutOfRange", 0)]))
        .then_some(TypeId(id.0))
}

impl NumericOp {
    pub(super) fn accepts(
        self,
        args: &[Scalar],
        result: Option<Scalar>,
        words: &[(Scalar, u64)],
    ) -> bool {
        let int = |s| INTEGERS.contains(&s);
        let float = |s| FLOATS.contains(&s);
        if self != Self::Literal && !words.is_empty() {
            return false;
        }
        match (self, args, result) {
            (Self::Literal, [], Some(s)) => {
                let family: &[Scalar] = if int(s) {
                    &INTEGERS
                } else if float(s) {
                    &FLOATS
                } else {
                    return false;
                };
                words.len() == family.len()
                    && words.iter().zip(family).all(|(&(tag, bits), &expected)| {
                        tag == expected && bits <= u64::MAX >> (64 - tag.size() * 8)
                    })
            }
            (Self::Unary(UnaryOp::BitNot), [a], Some(r)) => *a == r && int(r),
            (Self::Unary(UnaryOp::Neg), [a], Some(r)) => *a == r && float(r),
            (Self::Binary(op), [a, b], Some(r)) => {
                *a == r
                    && *b == r
                    && match op {
                        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                            int(r) || float(r)
                        }
                        BinaryOp::Rem
                        | BinaryOp::Shl
                        | BinaryOp::Shr
                        | BinaryOp::BitAnd
                        | BinaryOp::BitOr
                        | BinaryOp::BitXor => int(r),
                        _ => false,
                    }
            }
            (Self::Arithmetic(mode, op), [a, b], Some(r)) => {
                *a == r && *b == r && int(r) && (op != ArithOp::Div || mode == ArithMode::Checked)
            }
            (Self::Compare(_), [a, b], Some(Scalar::Bool)) => a == b && (int(*a) || float(*a)),
            (Self::ScalarUnary(op), [a], Some(r)) => {
                *a == r
                    && (op.is_float() && float(r)
                        || op == hirsel_core_ir::ScalarUnaryOp::SwapBytes && int(r))
            }
            (Self::FloatBits, [a], Some(Scalar::U64)) => float(*a),
            (Self::MulAdd, [a, b, c], Some(r)) => *a == r && *b == r && *c == r && float(r),
            (Self::IntegerAbs | Self::WrappingNeg, [a], Some(r)) => *a == r && int(r),
            (Self::Shift(_), [a, Scalar::U32], Some(r)) => *a == r && int(r),
            (Self::Count(op), [a], Some(Scalar::U32)) => {
                int(*a)
                    && matches!(
                        op,
                        hirsel_core_ir::ScalarUnaryOp::LeadingZeros
                            | hirsel_core_ir::ScalarUnaryOp::TrailingZeros
                            | hirsel_core_ir::ScalarUnaryOp::CountOnes
                    )
            }
            (Self::Convert(ConvertMode::IntToFloat), [a], Some(r)) => int(*a) && float(r),
            (Self::Convert(mode @ (ConvertMode::Widen | ConvertMode::Truncate)), [a], Some(r)) => {
                let (Some((s, w)), Some((ts, b))) = (Ty::Scalar(*a).int(), Ty::Scalar(r).int())
                else {
                    return false;
                };
                if mode == ConvertMode::Truncate {
                    b <= w
                } else {
                    (s == ts && w <= b) || (!s && ts && w < b)
                }
            }
            (Self::Narrow | Self::TryNarrow, [a], Some(r)) => int(*a) && int(r),
            (Self::ToInt, [a], Some(r)) => float(*a) && int(r),
            (Self::TotalOrder, [a, b], None) => a == b && float(*a),
            _ => false,
        }
    }
}

impl Cx<'_, '_, '_> {
    /// Whether `n` has a type without an expected one (LANG-11): everything but a
    /// literal operand (LANG-21). Memoised per node, so
    /// operator chains stay linear.
    pub(super) fn synthesises(&mut self, n: NodeId) -> bool {
        self.out.counts.nodes += 1;
        match self.synth[(n.0 - self.item.range.nodes.start) as usize] {
            1 => return true,
            2 => return false,
            _ => {}
        }
        let c = self.kids(n);
        let r = match self.kind(n) {
            NodeKind::Literal => !self.unsuffixed_number(n),
            NodeKind::Group => self.synthesises(c[0]),
            // LANG-21: a literal operand is an unsuffixed number, or a unary `-` or `~`,
            // a binary operator or parentheses over literal operands only.
            NodeKind::Unary => !matches!(self.token_text(n), "-" | "~") || self.synthesises(c[0]),
            NodeKind::Binary => self.synthesises(c[0]) || self.synthesises(c[1]),
            _ => true,
        };
        self.synth[(n.0 - self.item.range.nodes.start) as usize] = if r { 1 } else { 2 };
        r
    }
}
