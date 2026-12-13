use super::{RtPtr, is_byte_carrier_row, is_plain_field};
use crate::ir::{Module, PlaceTy, Pointee, Scalar, TypeId};
use hirsel_core_layout::{Body as ShapeBody, FieldTy, Handle};

pub(super) fn admits(module: &Module, pred: RtPtr, pt: &Pointee) -> bool {
    let Pointee::Place(PlaceTy::Declared(id)) = *pt else {
        return false;
    };
    if pred == RtPtr::ExecRuleArgument && is_byte_carrier_row(module, id) {
        return true;
    }
    let Some(FieldTy::Seq(elem)) =
        super::super::sequence_edge(&module.types, PlaceTy::Declared(id))
    else {
        return false;
    };
    match pred {
        RtPtr::CarrierOfPlain => is_plain_field(module, elem, 0),
        RtPtr::CarrierOfByteCarriers => is_byte_carrier_elem(module, elem),
        RtPtr::CarrierOfSecrets => is_secret_elem(module, elem),
        RtPtr::CarrierOfSockets => **elem == FieldTy::Handle(Handle::Socket),
        RtPtr::ExecRuleArgument => is_byte_token(module, elem),
        _ => unreachable!("admits is called only for carrier predicates"),
    }
}

fn is_byte_token(module: &Module, field: &FieldTy) -> bool {
    let FieldTy::Inline(id) = field else {
        return false;
    };
    let Some(ShapeBody::Variant(cases)) = module.types.get(id.index()).map(|s| &s.body) else {
        return false;
    };
    cases.iter().all(|c| match c.fields.as_slice() {
        [] => true,
        [f] => match &f.ty {
            FieldTy::Inline(b) => is_byte_carrier_row(module, TypeId(b.0)),
            FieldTy::Seq(inner) => **inner == FieldTy::Scalar(Scalar::U8),
            _ => false,
        },
        _ => false,
    })
}

fn is_secret_elem(module: &Module, field: &FieldTy) -> bool {
    match field {
        FieldTy::Handle(Handle::Secret) => true,
        FieldTy::Inline(id) => {
            let Some(shape) = module.types.get(id.index()) else {
                return false;
            };
            let ShapeBody::Record(fields) = &shape.body else {
                return false;
            };
            !fields.is_empty()
                && fields.iter().all(|f| {
                    matches!(f.ty, FieldTy::Handle(Handle::Secret))
                        || is_plain_field(module, &f.ty, 0)
                })
        }
        _ => false,
    }
}

fn is_byte_carrier_elem(module: &Module, field: &FieldTy) -> bool {
    match field {
        FieldTy::Seq(inner) if **inner == FieldTy::Scalar(Scalar::U8) => true,
        FieldTy::Inline(id) => {
            if is_byte_carrier_row(module, TypeId(id.0)) {
                return true;
            }
            let Some(shape) = module.types.get(id.index()) else {
                return false;
            };
            let ShapeBody::Record(fields) = &shape.body else {
                return false;
            };
            !fields.is_empty()
                && fields.iter().all(|f| match &f.ty {
                    FieldTy::Inline(inner) => is_byte_carrier_row(module, TypeId(inner.0)),
                    FieldTy::Seq(inner) => **inner == FieldTy::Scalar(Scalar::U8),
                    _ => false,
                })
        }
        _ => false,
    }
}
