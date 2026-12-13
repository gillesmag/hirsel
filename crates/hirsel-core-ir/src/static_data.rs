use crate::Static;
use hirsel_core_ids::ContentHash;
use hirsel_core_layout::{
    FieldTy, Layout, PhysicalLayout, RecipeRow, Repr, Row, TypeRef, case_word, field_size,
};
use std::borrow::Cow;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum StaticValue {
    Bits(u64),
    Fields {
        case: Option<u32>,
        fields: Vec<StaticValue>,
    },
    Bytes(Vec<u8>),
}

impl Static {
    pub fn literal_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes { bytes, .. } => Some(bytes),
            Self::Aggregate { .. } | Self::Computed { .. } => None,
        }
    }

    pub fn compact_window(&self) -> Option<(&[u8], hirsel_core_layout::Width)> {
        let bytes = self.literal_bytes()?;
        let (header, data) = bytes.split_at_checked(16)?;
        let used = u64::from_le_bytes(header[..8].try_into().ok()?);
        let width = u64::from_le_bytes(header[8..].try_into().ok()?);
        let width = hirsel_core_layout::Width::ALL
            .into_iter()
            .find(|w| w.bytes() == width)?;
        if used > width.max_blob() {
            return None;
        }
        Some((data.get(..usize::try_from(used).ok()?)?, width))
    }

    pub fn native<'a>(&'a self, shapes: &[Row], recipes: &[RecipeRow]) -> (u32, Cow<'a, [u8]>) {
        self.physical(PhysicalLayout::Native64, shapes, recipes)
    }

    pub fn physical<'a>(
        &'a self,
        physical: PhysicalLayout,
        shapes: &[Row],
        recipes: &[RecipeRow],
    ) -> (u32, Cow<'a, [u8]>) {
        match self {
            Self::Bytes { align, bytes } => (*align, Cow::Borrowed(bytes)),
            Self::Aggregate { ty, value } => {
                let Layout::Fixed(layout) = &recipes[ty.index()].layout else {
                    unreachable!("an aggregate constant has a fixed layout");
                };
                let mut bytes = vec![0; layout.size as usize];
                write(
                    physical,
                    value,
                    &FieldTy::Inline(TypeRef(ty.0)),
                    &mut bytes,
                    shapes,
                    recipes,
                );
                (layout.align as u32, Cow::Owned(bytes))
            }
            Self::Computed { constant, .. } => {
                unreachable!("computed constant {constant} reached emission unbound")
            }
        }
    }
}

pub fn bound_static(ty: &FieldTy, value: StaticValue) -> Static {
    match (ty, value) {
        (_, StaticValue::Bytes(bytes)) => Static::Bytes {
            align: 8,
            bytes: static_bytes(&bytes),
        },
        (FieldTy::Inline(t), value) => Static::Aggregate {
            ty: crate::TypeId(t.0),
            value,
        },
        (FieldTy::Scalar(s), StaticValue::Bits(bits)) => {
            let size = s.size() as usize;
            Static::Bytes {
                align: size as u32,
                bytes: bits.to_le_bytes()[..size].to_vec(),
            }
        }
        (FieldTy::Vector(v), StaticValue::Fields { case: None, fields }) => {
            let lane = v.lane().size() as usize;
            let mut bytes = Vec::with_capacity(v.size() as usize);
            for field in fields {
                let StaticValue::Bits(bits) = field else {
                    unreachable!("a vector constant holds scalar lane bits");
                };
                bytes.extend_from_slice(&bits.to_le_bytes()[..lane]);
            }
            Static::Bytes {
                align: lane as u32,
                bytes,
            }
        }
        _ => unreachable!("a computed constant is a scalar, vector or declared row"),
    }
}

impl crate::Module {
    pub fn bind_constants(
        &mut self,
        mut value: impl FnMut(&hirsel_core_ids::DefPath) -> Option<StaticValue>,
    ) -> Result<(), hirsel_core_ids::DefPath> {
        for data in &mut self.statics {
            if let Static::Computed { ty, constant } = data {
                let Some(v) = value(constant) else {
                    return Err(constant.clone());
                };
                *data = bound_static(ty, v);
            }
        }
        Ok(())
    }
}

pub fn read_value(
    ty: &FieldTy,
    bytes: &[u8],
    shapes: &[Row],
    recipes: &[RecipeRow],
) -> StaticValue {
    match ty {
        FieldTy::Inline(t) => {
            let shape = &shapes[t.index()];
            if let Some(array @ FieldTy::Array(..)) = &shape.held {
                return read_value(array, bytes, shapes, recipes);
            }
            let Layout::Fixed(layout) = &recipes[t.index()].layout else {
                unreachable!("a computed constant has a fixed layout");
            };
            let case = match &layout.tag {
                Some(tag) => {
                    let at = tag.offset as usize;
                    let mut word = [0u8; 8];
                    word[..tag.width as usize].copy_from_slice(&bytes[at..at + tag.width as usize]);
                    Some(hirsel_core_layout::case_of(tag, u64::from_le_bytes(word)))
                }
                None => matches!(shape.body, hirsel_core_layout::Body::Variant(_)).then_some(0),
            };
            let offsets = &layout.offsets[case.unwrap_or(0) as usize];
            let fields = shape
                .fields(case)
                .unwrap()
                .iter()
                .zip(offsets)
                .map(|(field, &offset)| {
                    read_value(&field.ty, &bytes[offset as usize..], shapes, recipes)
                })
                .collect();
            StaticValue::Fields { case, fields }
        }
        FieldTy::Array(item, n) => {
            let stride = field_size(shapes, recipes, item).0 as usize;
            StaticValue::Fields {
                case: None,
                fields: (0..*n as usize)
                    .map(|i| read_value(item, &bytes[i * stride..], shapes, recipes))
                    .collect(),
            }
        }
        FieldTy::Vector(v) => {
            let lane = FieldTy::Scalar(v.lane());
            let stride = v.lane().size() as usize;
            StaticValue::Fields {
                case: None,
                fields: (0..v.lanes() as usize)
                    .map(|i| read_value(&lane, &bytes[i * stride..], shapes, recipes))
                    .collect(),
            }
        }
        _ => {
            let size = field_size(shapes, recipes, ty).0 as usize;
            let mut word = [0u8; 8];
            word[..size].copy_from_slice(&bytes[..size]);
            StaticValue::Bits(u64::from_le_bytes(word))
        }
    }
}

pub fn static_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + bytes.len());
    out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(bytes);
    out
}

pub fn value_bytes(
    ty: &FieldTy,
    value: &StaticValue,
    shapes: &[Row],
    recipes: &[RecipeRow],
    out: &mut Vec<u8>,
) {
    match (ty, value) {
        (_, StaticValue::Bytes(bytes)) => out.extend_from_slice(&static_bytes(bytes)),
        (FieldTy::Inline(t), _) if matches!(&shapes[t.index()].held, Some(FieldTy::Array(..))) => {
            let array = shapes[t.index()].held.as_ref().unwrap();
            value_bytes(array, value, shapes, recipes, out);
        }
        (FieldTy::Inline(t), StaticValue::Fields { case, fields }) => {
            if let Some(case) = case {
                out.extend_from_slice(&case.to_le_bytes());
            }
            let shape = &shapes[t.index()];
            for (field, value) in shape.fields(*case).unwrap().iter().zip(fields) {
                value_bytes(&field.ty, value, shapes, recipes, out);
            }
        }
        (FieldTy::Array(item, _), StaticValue::Fields { fields, .. }) => {
            for value in fields {
                value_bytes(item, value, shapes, recipes, out);
            }
        }
        (FieldTy::Vector(v), StaticValue::Fields { fields, .. }) => {
            let lane = FieldTy::Scalar(v.lane());
            for value in fields {
                value_bytes(&lane, value, shapes, recipes, out);
            }
        }
        (ty, StaticValue::Bits(bits)) => {
            let size = field_size(shapes, recipes, ty).0 as usize;
            out.extend_from_slice(&bits.to_le_bytes()[..size]);
        }
        _ => unreachable!("a computed constant has its type's shape"),
    }
}

pub fn write(
    physical: PhysicalLayout,
    value: &StaticValue,
    ty: &FieldTy,
    bytes: &mut [u8],
    shapes: &[Row],
    recipes: &[RecipeRow],
) {
    match (value, ty) {
        (StaticValue::Bits(bits), _) => {
            let size = physical.held_size(shapes, recipes, Repr::Own, ty).0 as usize;
            bytes[..size].copy_from_slice(&bits.to_le_bytes()[..size]);
        }
        (StaticValue::Fields { case, fields }, FieldTy::Inline(t)) => {
            let shape = &shapes[t.index()];
            if let Some(array @ FieldTy::Array(..)) = &shape.held {
                write(physical, value, array, bytes, shapes, recipes);
                return;
            }
            let Layout::Fixed(layout) = &recipes[t.index()].layout else {
                unreachable!("an aggregate constant has a fixed layout");
            };
            if let Some(case) = case {
                let tag = layout.tag.unwrap();
                if let Some(word) = case_word(&tag, *case) {
                    let at = tag.offset as usize;
                    let width = tag.width as usize;
                    bytes[at..at + width].copy_from_slice(&word.to_le_bytes()[..width]);
                }
            }
            let offsets = &layout.offsets[case.unwrap_or(0) as usize];
            for ((value, field), &offset) in
                fields.iter().zip(shape.fields(*case).unwrap()).zip(offsets)
            {
                write(
                    physical,
                    value,
                    &field.ty,
                    &mut bytes[offset as usize..],
                    shapes,
                    recipes,
                );
            }
        }
        (StaticValue::Fields { fields, .. }, FieldTy::Array(item, _)) => {
            let stride = physical.held_size(shapes, recipes, Repr::Own, item).0 as usize;
            for (i, value) in fields.iter().enumerate() {
                write(
                    physical,
                    value,
                    item,
                    &mut bytes[i * stride..],
                    shapes,
                    recipes,
                );
            }
        }
        (StaticValue::Fields { fields, .. }, FieldTy::Vector(v)) => {
            let lane = FieldTy::Scalar(v.lane());
            let stride = v.lane().size() as usize;
            for (i, value) in fields.iter().enumerate() {
                write(
                    physical,
                    value,
                    &lane,
                    &mut bytes[i * stride..],
                    shapes,
                    recipes,
                );
            }
        }
        _ => unreachable!("a checked constant has its type's shape"),
    }
}

pub const VALUE_HASH_DOMAIN: &str = "hirsel.code-value.v1";
pub const SCALAR_CLOSURE_DOMAIN: &str = "hirsel.core-closure.v4";
pub const VALUE_OBJECT_DOMAIN: &str = "hirsel.code-value-object.v1";
const VALUE_MAGIC: &[u8] = b"HIRVALUE\0\x01\x00";

pub fn value_closure(module: &crate::Module, ty: &FieldTy) -> Option<ContentHash> {
    match ty {
        FieldTy::Inline(t) if t.index() < module.types.len() => {
            Some(module.abi_closure_hash(crate::TypeId(t.0)))
        }
        FieldTy::Scalar(s) => Some(ContentHash::of_parts(
            SCALAR_CLOSURE_DOMAIN,
            [s.name().as_bytes()],
        )),
        FieldTy::Vector(v) => {
            let name = format!("Simd[{}, {}]", v.lane().name(), v.lanes());
            Some(ContentHash::of_parts(
                SCALAR_CLOSURE_DOMAIN,
                [name.as_bytes()],
            ))
        }
        _ => None,
    }
}

pub fn value_hash(
    closure: ContentHash,
    ty: &FieldTy,
    value: &StaticValue,
    shapes: &[Row],
    recipes: &[RecipeRow],
) -> ContentHash {
    if let StaticValue::Bytes(bytes) = value {
        let len = bytes.len() as u64;
        return ContentHash::of_parts_stream(VALUE_HASH_DOMAIN, |hash| {
            hash.part_with(32, |w| w.write_all(&closure.0))?;
            hash.part_with(8 + len, |w| {
                w.write_all(&len.to_le_bytes())?;
                w.write_all(bytes)
            })
        })
        .expect("fixed-size hash parts");
    }
    let mut bytes = Vec::new();
    value_bytes(ty, value, shapes, recipes, &mut bytes);
    ContentHash::of_parts(VALUE_HASH_DOMAIN, [closure.0.as_slice(), &bytes])
}

pub fn fits(ty: &FieldTy, value: &StaticValue, shapes: &[Row], recipes: &[RecipeRow]) -> bool {
    match (ty, value) {
        (FieldTy::Scalar(_), StaticValue::Bits(_)) => true,
        (FieldTy::Inline(t), _) if t.index() >= shapes.len() || t.index() >= recipes.len() => false,
        (FieldTy::Inline(_), StaticValue::Bytes(_)) => true,
        (FieldTy::Inline(t), _) => {
            let shape = &shapes[t.index()];
            if let Some(array @ FieldTy::Array(..)) = &shape.held {
                return fits(array, value, shapes, recipes);
            }
            let (Layout::Fixed(layout), StaticValue::Fields { case, fields }) =
                (&recipes[t.index()].layout, value)
            else {
                return false;
            };
            let Some(declared) = shape.fields(*case) else {
                return false;
            };
            layout.offsets.len() > case.unwrap_or(0) as usize
                && declared.len() == fields.len()
                && declared
                    .iter()
                    .zip(fields)
                    .all(|(field, value)| fits(&field.ty, value, shapes, recipes))
        }
        (FieldTy::Array(item, n), StaticValue::Fields { case: None, fields }) => {
            fields.len() as u64 == *n && fields.iter().all(|v| fits(item, v, shapes, recipes))
        }
        (FieldTy::Vector(v), StaticValue::Fields { case: None, fields }) => {
            fields.len() as u64 == v.lanes()
                && fields.iter().all(|f| matches!(f, StaticValue::Bits(_)))
        }
        _ => false,
    }
}

pub fn encode_value_object(hash: ContentHash, value: &StaticValue) -> Vec<u8> {
    fn tree(value: &StaticValue, out: &mut Vec<u8>) {
        match value {
            StaticValue::Bits(bits) => {
                out.push(0);
                out.extend_from_slice(&bits.to_le_bytes());
            }
            StaticValue::Fields { case, fields } => {
                out.push(1);
                match case {
                    None => out.push(0),
                    Some(case) => {
                        out.push(1);
                        out.extend_from_slice(&case.to_le_bytes());
                    }
                }
                crate::normal::uleb(out, fields.len() as u64);
                for field in fields {
                    tree(field, out);
                }
            }
            StaticValue::Bytes(bytes) => {
                out.push(2);
                crate::normal::uleb(out, bytes.len() as u64);
                out.extend_from_slice(bytes);
            }
        }
    }
    let mut bytes = VALUE_MAGIC.to_vec();
    bytes.extend_from_slice(&hash.0);
    tree(value, &mut bytes);
    bytes
}

pub fn decode_value_object(
    bytes: &[u8],
    budget: &crate::decode::Debit<'_>,
) -> crate::decode::DecodeResult<(ContentHash, StaticValue)> {
    use crate::normal::wire::{Read, Wire, invalid};
    fn tree(input: &mut Read<'_, '_>) -> crate::decode::DecodeResult<StaticValue> {
        match u8::read(input)? {
            0 => Ok(StaticValue::Bits(u64::read(input)?)),
            1 => {
                let case = Option::<u32>::read(input)?;
                let count = input.count()?;
                let fields = input.read_vec(count, tree)?;
                Ok(StaticValue::Fields { case, fields })
            }
            2 => {
                let count = input.count()?;
                input.budget.allocation::<u8>(count)?;
                Ok(StaticValue::Bytes(input.take(count)?.to_vec()))
            }
            _ => Err(invalid("unknown value tag")),
        }
    }
    let mut input = Read::new(bytes, VALUE_MAGIC, budget)?;
    let hash = ContentHash::read(&mut input)?;
    let value = input.nested(tree)?;
    input.end()?;
    Ok((hash, value))
}
