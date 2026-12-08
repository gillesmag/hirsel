//! PACK-16 `Held`, resource-origin, and loaded static-literal LLVM lowering.

use super::super::*;
use hirsel_core_ids::native_import::{self, *};
use hirsel_core_layout::Scalar;

const P: Ty = RAW_PTR;
const U: Ty = Ty::Scalar(Scalar::U64);
const B: Ty = Ty::Scalar(Scalar::Bool);

fn p(v: &Value) -> (Parameter, Value) {
    ptr(v.clone())
}
fn u(v: &Value) -> (Parameter, Value) {
    word(v.clone())
}

impl FunctionEmitter<'_> {
    pub(in crate::core) fn lower_held_op(
        &mut self,
        op: RtOp,
        args: &[Value],
    ) -> Option<Vec<Value>> {
        let out = match op {
            RtOp::ResourceOrigin { .. } if !self.module.track_pack_owners => vec![],
            RtOp::ResourceOrigin { item } => self.native_call(
                hirsel_core_resource_origin,
                &[],
                &[
                    p(&args[0]),
                    ptr(Value::global(format!("core_resource_{}", item.0))),
                ],
            ),
            RtOp::HeldNew { item } => {
                let descriptor = self.value_descriptors(&[item], false);
                if self.recipes[item.index()].drop.is_none() {
                    let clean = self.offset(&descriptor, 24);
                    self.store(&Type::Ptr, &Value::Null, &clean, 8);
                }
                self.native_call(
                    hirsel_core_held_new,
                    &[P, U],
                    &[
                        ptr(CONTEXT),
                        p(&args[0]),
                        p(&args[1]),
                        u(&args[2]),
                        ptr(descriptor),
                    ],
                )
            }
            RtOp::HeldTake { .. } => self.native_call(
                hirsel_core_held_take,
                &[B],
                &[p(&args[0]), p(&args[1]), p(&args[2])],
            ),
            RtOp::StaticString => {
                if self.module.pack_module {
                    self.native_call(
                        hirsel_core_static_string,
                        &[P, U],
                        &[p(&args[0]), u(&args[1])],
                    )
                } else {
                    vec![args[0].clone(), int(0)]
                }
            }
            RtOp::StaticFrozen => {
                if self.module.pack_module {
                    self.native_call(
                        hirsel_core_static_frozen,
                        &[P, U],
                        &[p(&args[0]), u(&args[2])],
                    )
                } else {
                    let token = self.cast(Cast::PtrToInt, &Type::Ptr, &args[1], &Type::I64);
                    vec![args[0].clone(), token]
                }
            }
            RtOp::ByteCapacity { carrier }
                if !(self.module.track_pack_owners
                    && hirsel_core_ir::byte_carrier(&self.module.types, carrier)) =>
            {
                vec![args[0].clone()]
            }
            RtOp::ByteCapacity { .. } => {
                let masked = self.bin(
                    Binary::And,
                    &Type::I64,
                    &args[0],
                    &int(hirsel_core_layout::STRING_LITERAL_TAG_MASK),
                );
                let tagged = self.cmp(
                    Predicate::Eq,
                    &Type::I64,
                    &masked,
                    &int(hirsel_core_layout::STRING_LITERAL_TAG),
                );
                vec![self.select(&Type::I64, &tagged, &int(0), &args[0])]
            }
            RtOp::ShareStaticFrozen if !self.module.track_pack_owners => {
                let shareable = self.cmp(
                    Predicate::Eq,
                    &Type::I64,
                    &args[0],
                    &int(hirsel_core_layout::FROZEN_STATIC_UNCHARGED),
                );
                vec![self.zext(&Type::I1, &shareable, &Type::I8)]
            }
            RtOp::ShareStaticFrozen => {
                self.native_call(hirsel_core_share_static_frozen, &[B], &[u(&args[0])])
            }
            RtOp::ReleaseStaticBytes if !self.module.track_pack_owners => vec![],
            RtOp::ReleaseStaticBytes => {
                self.native_call(hirsel_core_release_static_bytes, &[], &[u(&args[0])])
            }
            RtOp::DropStaticStrings if !self.module.pack_module => vec![],
            RtOp::DropStaticStrings => self.native_call(
                hirsel_core_drop_static_strings,
                &[],
                &[p(&args[0]), u(&args[1])],
            ),
            // Telemetry rows lower in their own module.
            _ => return self.telemetry(op, args),
        };
        Some(out)
    }
}
