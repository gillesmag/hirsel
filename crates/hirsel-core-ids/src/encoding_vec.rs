use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct VecError;

type VecResult<T = ()> = std::result::Result<T, VecError>;

thread_local! {
    static VEC_ERROR: std::cell::RefCell<Option<io::Error>> = const { std::cell::RefCell::new(None) };
}

#[cold]
#[inline(never)]
fn set_vec_error(err: io::Error) -> VecError {
    VEC_ERROR.with_borrow_mut(|slot| *slot = Some(err));
    VecError
}

#[cold]
#[inline(never)]
pub(super) fn take_vec_error() -> io::Error {
    VEC_ERROR
        .with_borrow_mut(Option::take)
        .unwrap_or_else(|| io::Error::other("record encoding failed"))
}

impl std::fmt::Display for VecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("record encoding failed")
    }
}

impl std::error::Error for VecError {}

impl ser::Error for VecError {
    #[cold]
    #[inline(never)]
    fn custom<T: std::fmt::Display>(message: T) -> Self {
        set_vec_error(io::Error::other(message.to_string()))
    }
}

#[cold]
#[inline(never)]
fn write_varint_u16_slow(out: &mut Vec<u8>, value: u16) {
    let b = value.to_le_bytes();
    out.extend_from_slice(&[251, b[0], b[1]]);
}

#[cold]
#[inline(never)]
fn write_varint_u32_slow(out: &mut Vec<u8>, value: u32) {
    let b = value.to_le_bytes();
    out.extend_from_slice(&[252, b[0], b[1], b[2], b[3]]);
}

#[cold]
#[inline(never)]
fn write_varint_u64_slow(out: &mut Vec<u8>, value: u64) {
    if value <= u16::MAX as u64 {
        let b = (value as u16).to_le_bytes();
        out.extend_from_slice(&[251, b[0], b[1]]);
    } else if value <= u32::MAX as u64 {
        let b = (value as u32).to_le_bytes();
        out.extend_from_slice(&[252, b[0], b[1], b[2], b[3]]);
    } else {
        let b = value.to_le_bytes();
        out.extend_from_slice(&[253, b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    }
}

#[cold]
#[inline(never)]
fn write_varint_u128_slow(out: &mut Vec<u8>, value: u128) {
    out.push(254);
    out.extend_from_slice(&value.to_le_bytes());
}

pub(super) struct VecEncoder<'a, const COMPACT: bool, const RELOCATE: bool>(
    pub(super) &'a mut Vec<u8>,
);

impl<const COMPACT: bool, const RELOCATE: bool> VecEncoder<'_, COMPACT, RELOCATE> {
    #[inline(always)]
    fn write_varint_u16(&mut self, value: u16) {
        if value <= 250 {
            self.0.push(value as u8);
        } else {
            write_varint_u16_slow(self.0, value);
        }
    }

    #[inline(always)]
    fn write_varint_u32(&mut self, value: u32) {
        if value <= 250 {
            self.0.push(value as u8);
        } else if value <= u16::MAX as u32 {
            let b = (value as u16).to_le_bytes();
            self.0.extend_from_slice(&[251, b[0], b[1]]);
        } else {
            write_varint_u32_slow(self.0, value);
        }
    }

    #[inline(always)]
    fn write_varint_u64(&mut self, value: u64) {
        if value <= 250 {
            self.0.push(value as u8);
        } else {
            write_varint_u64_slow(self.0, value);
        }
    }

    #[inline(always)]
    fn write_varint_u128(&mut self, value: u128) {
        if value <= u64::MAX as u128 {
            self.write_varint_u64(value as u64);
        } else {
            write_varint_u128_slow(self.0, value);
        }
    }
}

impl<const COMPACT: bool, const RELOCATE: bool> ser::Serializer
    for &mut VecEncoder<'_, COMPACT, RELOCATE>
{
    type Ok = ();
    type Error = VecError;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    #[inline(always)]
    fn serialize_u8(self, value: u8) -> VecResult {
        self.0.push(value);
        Ok(())
    }

    #[inline(always)]
    fn serialize_i8(self, value: i8) -> VecResult {
        self.0.push(value as u8);
        Ok(())
    }

    #[inline(always)]
    fn serialize_u16(self, value: u16) -> VecResult {
        if COMPACT {
            self.write_varint_u16(value);
        } else {
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }

    #[inline(always)]
    fn serialize_u32(self, value: u32) -> VecResult {
        if COMPACT {
            self.write_varint_u32(value);
        } else {
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }

    #[inline(always)]
    fn serialize_u64(self, value: u64) -> VecResult {
        if COMPACT {
            self.write_varint_u64(value);
        } else {
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }

    #[inline(always)]
    fn serialize_u128(self, value: u128) -> VecResult {
        if COMPACT {
            self.write_varint_u128(value);
        } else {
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }

    #[inline(always)]
    fn serialize_i16(self, value: i16) -> VecResult {
        if COMPACT {
            let zigzag = ((value << 1) ^ (value >> 15)) as u16;
            self.write_varint_u16(zigzag);
        } else {
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }

    #[inline(always)]
    fn serialize_i32(self, value: i32) -> VecResult {
        if COMPACT {
            let zigzag = ((value << 1) ^ (value >> 31)) as u32;
            self.write_varint_u32(zigzag);
        } else {
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }

    #[inline(always)]
    fn serialize_i64(self, value: i64) -> VecResult {
        if COMPACT {
            let zigzag = ((value << 1) ^ (value >> 63)) as u64;
            self.write_varint_u64(zigzag);
        } else {
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }

    #[inline(always)]
    fn serialize_i128(self, value: i128) -> VecResult {
        if COMPACT {
            let zigzag = ((value << 1) ^ (value >> 127)) as u128;
            self.write_varint_u128(zigzag);
        } else {
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }

    #[inline(always)]
    fn serialize_f32(self, value: f32) -> VecResult {
        self.0.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }

    #[inline(always)]
    fn serialize_f64(self, value: f64) -> VecResult {
        self.0.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }

    #[inline(always)]
    fn serialize_bool(self, value: bool) -> VecResult {
        self.0.push(u8::from(value));
        Ok(())
    }

    fn serialize_char(self, value: char) -> VecResult {
        self.0
            .extend_from_slice(value.encode_utf8(&mut [0; 4]).as_bytes());
        Ok(())
    }

    #[inline(always)]
    fn serialize_str(self, value: &str) -> VecResult {
        self.serialize_bytes(value.as_bytes())
    }

    #[inline(always)]
    fn serialize_bytes(self, value: &[u8]) -> VecResult {
        self.serialize_u64(value.len() as u64)?;
        self.0.extend_from_slice(value);
        Ok(())
    }

    #[inline(always)]
    fn serialize_none(self) -> VecResult {
        self.0.push(0);
        Ok(())
    }

    #[inline(always)]
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> VecResult {
        self.0.push(1);
        value.serialize(self)
    }

    #[inline(always)]
    fn serialize_unit(self) -> VecResult {
        Ok(())
    }

    #[inline(always)]
    fn serialize_unit_struct(self, _: &'static str) -> VecResult {
        Ok(())
    }

    #[inline(always)]
    fn serialize_unit_variant(self, _: &'static str, index: u32, _: &'static str) -> VecResult {
        self.serialize_u32(index)
    }

    #[inline(always)]
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> VecResult {
        if RELOCATE {
            let ordinal = || {
                let mut bytes = [0u8; 4];
                let mut rest = &mut bytes[..];
                write_fixed(&mut rest, value)?;
                if !rest.is_empty() {
                    return Err(invalid("a row ordinal is not a u32").0);
                }
                Ok(u32::from_le_bytes(bytes))
            };
            if let Some(ordinal) = crate::relocate::relocated(name, ordinal) {
                return self.serialize_u32(ordinal.map_err(set_vec_error)?);
            }
        }
        value.serialize(self)
    }

    #[inline(always)]
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        value: &T,
    ) -> VecResult {
        self.serialize_u32(index)?;
        value.serialize(self)
    }

    #[inline(always)]
    fn serialize_seq(self, len: Option<usize>) -> VecResult<Self> {
        let len = len.ok_or_else(|| ser::Error::custom("record sequence or map needs a length"))?;
        self.serialize_u64(len as u64)?;
        Ok(self)
    }

    #[inline(always)]
    fn serialize_map(self, len: Option<usize>) -> VecResult<Self> {
        self.serialize_seq(len)
    }

    #[inline(always)]
    fn serialize_tuple(self, _: usize) -> VecResult<Self> {
        Ok(self)
    }

    #[inline(always)]
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> VecResult<Self> {
        Ok(self)
    }

    #[inline(always)]
    fn serialize_struct(self, _: &'static str, _: usize) -> VecResult<Self> {
        Ok(self)
    }

    #[inline(always)]
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        _: usize,
    ) -> VecResult<Self> {
        self.serialize_u32(index)?;
        Ok(self)
    }

    #[inline(always)]
    fn serialize_struct_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        _: usize,
    ) -> VecResult<Self> {
        self.serialize_u32(index)?;
        Ok(self)
    }

    #[inline(always)]
    fn is_human_readable(&self) -> bool {
        false
    }
}

macro_rules! vec_serialize_fields {
    ($trait:ident, $($method:ident($($field:ident: $ty:ty)?)),+) => {
        impl<const COMPACT: bool, const RELOCATE: bool> ser::$trait
            for &mut VecEncoder<'_, COMPACT, RELOCATE>
        {
            type Ok = ();
            type Error = VecError;

            $(
                #[inline(always)]
                fn $method<T: Serialize + ?Sized>(&mut self, $($field: $ty,)? value: &T) -> VecResult {
                    value.serialize(&mut **self)
                }
            )+

            #[inline(always)]
            fn end(self) -> VecResult {
                Ok(())
            }
        }
    };
}

vec_serialize_fields!(SerializeSeq, serialize_element());
vec_serialize_fields!(SerializeTuple, serialize_element());
vec_serialize_fields!(SerializeTupleStruct, serialize_field());
vec_serialize_fields!(SerializeTupleVariant, serialize_field());
vec_serialize_fields!(SerializeMap, serialize_key(), serialize_value());
vec_serialize_fields!(SerializeStruct, serialize_field(_name: &'static str));
vec_serialize_fields!(SerializeStructVariant, serialize_field(_name: &'static str));
