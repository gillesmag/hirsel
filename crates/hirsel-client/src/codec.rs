//! The std.codec value and key encodings the generated types read and write.

use std::convert::Infallible;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodecError {
    Truncated,
    TrailingBytes,
    InvalidTag,
    InvalidScalar,
    InvalidUtf8,
    InvalidEscape,
    NoncanonicalNan,
    DuplicateMapKey,
    CountOverflow,
}

impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for CodecError {}

pub struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    key: bool,
    inverted: bool,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], key: bool) -> Self {
        Self {
            data,
            at: 0,
            key,
            inverted: false,
        }
    }

    pub fn position(&self) -> usize {
        self.at
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], CodecError> {
        if count > self.data.len() - self.at {
            return Err(CodecError::Truncated);
        }
        let bytes = &self.data[self.at..self.at + count];
        self.at += count;
        Ok(bytes)
    }

    fn byte(&mut self) -> Result<u8, CodecError> {
        let mask = if self.inverted { 255 } else { 0 };
        Ok(self.take(1)?[0] ^ mask)
    }

    /// `N` bytes as a little-endian integer, or big-endian when `ordered`.
    fn word<const N: usize>(&mut self, ordered: bool) -> Result<[u8; N], CodecError> {
        let mask = if self.inverted { 255 } else { 0 };
        let mut bytes: [u8; N] = self.take(N)?.try_into().unwrap();
        for byte in &mut bytes {
            *byte ^= mask;
        }
        if ordered {
            bytes.reverse();
        }
        Ok(bytes)
    }

    /// A list length or a variant tag.
    pub fn count(&mut self) -> Result<usize, CodecError> {
        Ok(u32::from_le_bytes(self.word(false)?) as usize)
    }
}

pub struct Writer {
    data: Vec<u8>,
    key: bool,
    inverted: bool,
}

impl Writer {
    pub fn new(key: bool) -> Self {
        Self::into(Vec::new(), key)
    }

    /// Appends to `data`, so a caller can reuse one allocation across frames.
    pub fn into(data: Vec<u8>, key: bool) -> Self {
        Self {
            data,
            key,
            inverted: false,
        }
    }

    pub fn finish(self) -> Vec<u8> {
        self.data
    }

    fn byte(&mut self, byte: u8) {
        self.data.push(byte ^ if self.inverted { 255 } else { 0 });
    }

    fn word<const N: usize>(&mut self, mut little: [u8; N], ordered: bool) {
        if ordered {
            little.reverse();
        }
        for byte in little {
            self.byte(byte);
        }
    }

    pub fn tag(&mut self, tag: u32) {
        self.word(tag.to_le_bytes(), false);
    }

    pub fn count(&mut self, count: usize) -> Result<(), CodecError> {
        self.tag(u32::try_from(count).map_err(|_| CodecError::CountOverflow)?);
        Ok(())
    }
}

pub trait Wire: Sized {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError>;
    fn write(&self, writer: &mut Writer) -> Result<(), CodecError>;

    /// A list of this type. A list of bytes has its own encoding.
    fn read_list(reader: &mut Reader<'_>) -> Result<Vec<Self>, CodecError> {
        let count = reader.count()?;
        // A hostile count cannot reserve more than the bytes that remain.
        let mut values = Vec::with_capacity(count.min(reader.data.len() - reader.at));
        for _ in 0..count {
            values.push(Self::read(reader)?);
        }
        Ok(values)
    }

    fn write_list(values: &[Self], writer: &mut Writer) -> Result<(), CodecError> {
        writer.count(values.len())?;
        values.iter().try_for_each(|value| value.write(writer))
    }
}

pub fn decode<T: Wire>(bytes: &[u8]) -> Result<T, CodecError> {
    decode_with(bytes, false)
}

pub fn decode_key<T: Wire>(bytes: &[u8]) -> Result<T, CodecError> {
    decode_with(bytes, true)
}

fn decode_with<T: Wire>(bytes: &[u8], key: bool) -> Result<T, CodecError> {
    let mut reader = Reader::new(bytes, key);
    let value = T::read(&mut reader)?;
    if reader.at != bytes.len() {
        return Err(CodecError::TrailingBytes);
    }
    Ok(value)
}

/// Decodes one key from the front of `bytes` and returns it with the bytes it took.
pub fn decode_key_prefix<T: Wire>(bytes: &[u8]) -> Result<(T, usize), CodecError> {
    let mut reader = Reader::new(bytes, true);
    let value = T::read(&mut reader)?;
    Ok((value, reader.at))
}

pub fn encode<T: Wire>(value: &T) -> Result<Vec<u8>, CodecError> {
    let mut writer = Writer::new(false);
    value.write(&mut writer)?;
    Ok(writer.data)
}

pub fn encode_key<T: Wire>(value: &T) -> Result<Vec<u8>, CodecError> {
    let mut writer = Writer::new(true);
    value.write(&mut writer)?;
    Ok(writer.data)
}

macro_rules! integer {
    ($($ty:ty),*) => {$(
        impl Wire for $ty {
            fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
                let value = <$ty>::from_le_bytes(reader.word(reader.key)?);
                // An ordered signed integer flips its sign bit so bytes compare like values.
                Ok(if reader.key { value ^ signed_bias::<$ty>() } else { value })
            }

            fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
                let value = if writer.key { *self ^ signed_bias::<$ty>() } else { *self };
                writer.word(value.to_le_bytes(), writer.key);
                Ok(())
            }
        }
    )*};
}

trait Bias {
    const BIAS: Self;
}
macro_rules! bias {
    ($($ty:ty = $bias:expr),*) => {$(impl Bias for $ty { const BIAS: Self = $bias; })*};
}
bias!(
    u16 = 0,
    u32 = 0,
    u64 = 0,
    i8 = i8::MIN,
    i16 = i16::MIN,
    i32 = i32::MIN,
    i64 = i64::MIN
);

fn signed_bias<T: Bias>() -> T {
    T::BIAS
}

integer!(u16, u32, u64, i8, i16, i32, i64);

impl Wire for u8 {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        reader.byte()
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        writer.byte(*self);
        Ok(())
    }

    fn read_list(reader: &mut Reader<'_>) -> Result<Vec<Self>, CodecError> {
        if !reader.key {
            let count = reader.count()?;
            return Ok(reader.take(count)?.to_vec());
        }
        // An ordered byte string ends with 00 00 and escapes each 00 as 00 FF.
        let mut bytes = Vec::new();
        loop {
            let byte = reader.byte()?;
            if byte != 0 {
                bytes.push(byte);
                continue;
            }
            match reader.byte()? {
                0 => return Ok(bytes),
                255 => bytes.push(0),
                _ => return Err(CodecError::InvalidEscape),
            }
        }
    }

    fn write_list(values: &[Self], writer: &mut Writer) -> Result<(), CodecError> {
        if !writer.key {
            writer.count(values.len())?;
            writer.data.extend_from_slice(values);
            return Ok(());
        }
        for &byte in values {
            writer.byte(byte);
            if byte == 0 {
                writer.byte(255);
            }
        }
        writer.byte(0);
        writer.byte(0);
        Ok(())
    }
}

impl Wire for () {
    fn read(_: &mut Reader<'_>) -> Result<Self, CodecError> {
        Ok(())
    }

    fn write(&self, _: &mut Writer) -> Result<(), CodecError> {
        Ok(())
    }
}

impl Wire for Infallible {
    fn read(_: &mut Reader<'_>) -> Result<Self, CodecError> {
        Err(CodecError::InvalidTag)
    }

    fn write(&self, _: &mut Writer) -> Result<(), CodecError> {
        match *self {}
    }
}

impl Wire for bool {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        match reader.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(CodecError::InvalidTag),
        }
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        writer.byte(u8::from(*self));
        Ok(())
    }
}

impl Wire for char {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        char::from_u32(u32::from_le_bytes(reader.word(false)?)).ok_or(CodecError::InvalidScalar)
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        writer.word(u32::from(*self).to_le_bytes(), false);
        Ok(())
    }
}

const F32_NAN: u32 = 0x7fc0_0000;
const F64_NAN: u64 = 0x7ff8_0000_0000_0000;

impl Wire for f32 {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        let bits = u32::from_le_bytes(reader.word(false)?);
        let value = Self::from_bits(bits);
        if value.is_nan() && bits != F32_NAN {
            return Err(CodecError::NoncanonicalNan);
        }
        Ok(value)
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        let bits = if self.is_nan() {
            F32_NAN
        } else {
            self.to_bits()
        };
        writer.word(bits.to_le_bytes(), false);
        Ok(())
    }
}

impl Wire for f64 {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        let bits = u64::from_le_bytes(reader.word(false)?);
        let value = Self::from_bits(bits);
        if value.is_nan() && bits != F64_NAN {
            return Err(CodecError::NoncanonicalNan);
        }
        Ok(value)
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        let bits = if self.is_nan() {
            F64_NAN
        } else {
            self.to_bits()
        };
        writer.word(bits.to_le_bytes(), false);
        Ok(())
    }
}

impl Wire for String {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        Self::from_utf8(u8::read_list(reader)?).map_err(|_| CodecError::InvalidUtf8)
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        u8::write_list(self.as_bytes(), writer)
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        T::read_list(reader)
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        T::write_list(self, writer)
    }
}

/// A recursive nominal type holds itself through a box.
impl<T: Wire> Wire for Box<T> {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        T::read(reader).map(Self::new)
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        T::write(self, writer)
    }
}

impl<T: Wire> Wire for Option<T> {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        match reader.count()? {
            0 => Ok(None),
            1 => T::read(reader).map(Some),
            _ => Err(CodecError::InvalidTag),
        }
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        match self {
            None => writer.tag(0),
            Some(value) => {
                writer.tag(1);
                value.write(writer)?;
            }
        }
        Ok(())
    }
}

impl<T: Wire, E: Wire> Wire for Result<T, E> {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        match reader.count()? {
            0 => T::read(reader).map(Ok),
            1 => E::read(reader).map(Err),
            _ => Err(CodecError::InvalidTag),
        }
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        match self {
            Ok(value) => {
                writer.tag(0);
                value.write(writer)
            }
            Err(error) => {
                writer.tag(1);
                error.write(writer)
            }
        }
    }
}

/// A std Map in its encoded order. Two entries never share a key encoding.
#[derive(Clone, Debug, PartialEq)]
pub struct Map<K, V>(pub Vec<(K, V)>);

impl<K: Wire, V: Wire> Wire for Map<K, V> {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        let count = reader.count()?;
        let mut entries = Vec::with_capacity(count.min(reader.data.len() - reader.at));
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..count {
            let start = reader.at;
            let key = K::read(reader)?;
            if !seen.insert(&reader.data[start..reader.at]) {
                return Err(CodecError::DuplicateMapKey);
            }
            entries.push((key, V::read(reader)?));
        }
        Ok(Self(entries))
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        writer.count(self.0.len())?;
        let mut seen = std::collections::BTreeSet::new();
        for (key, value) in &self.0 {
            let start = writer.data.len();
            key.write(writer)?;
            if !seen.insert(writer.data[start..].to_vec()) {
                return Err(CodecError::DuplicateMapKey);
            }
            value.write(writer)?;
        }
        Ok(())
    }
}

/// A key component that sorts in reverse: every byte of its encoding is inverted.
#[derive(Clone, Debug, PartialEq)]
pub struct Descending<T>(pub T);

impl<T: Wire> Wire for Descending<T> {
    fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
        reader.inverted = !reader.inverted;
        let value = T::read(reader);
        reader.inverted = !reader.inverted;
        value.map(Self)
    }

    fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
        writer.inverted = !writer.inverted;
        let written = self.0.write(writer);
        writer.inverted = !writer.inverted;
        written
    }
}

macro_rules! tuple {
    ($($name:ident $index:tt),+) => {
        impl<$($name: Wire),+> Wire for ($($name,)+) {
            fn read(reader: &mut Reader<'_>) -> Result<Self, CodecError> {
                Ok(($($name::read(reader)?,)+))
            }

            fn write(&self, writer: &mut Writer) -> Result<(), CodecError> {
                $(self.$index.write(writer)?;)+
                Ok(())
            }
        }
    };
}
tuple!(A 0);
tuple!(A 0, B 1);
tuple!(A 0, B 1, C 2);
tuple!(A 0, B 1, C 2, D 3);
tuple!(A 0, B 1, C 2, D 3, E 4);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11);

/// A generated type's encoding: a value, or a key whose bytes sort like its values.
pub struct Codec<T> {
    key: bool,
    marker: std::marker::PhantomData<fn(T) -> T>,
}

impl<T> Clone for Codec<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Codec<T> {}

impl<T: Wire> Codec<T> {
    pub const fn value() -> Self {
        Self {
            key: false,
            marker: std::marker::PhantomData,
        }
    }

    pub const fn key() -> Self {
        Self {
            key: true,
            marker: std::marker::PhantomData,
        }
    }

    pub fn decode(&self, bytes: &[u8]) -> Result<T, CodecError> {
        decode_with(bytes, self.key)
    }

    pub fn encode(&self, value: &T) -> Result<Vec<u8>, CodecError> {
        let mut writer = Writer::new(self.key);
        value.write(&mut writer)?;
        Ok(writer.data)
    }

    /// Fails unless `bytes` is exactly one encoding of `T`.
    pub fn check(&self, bytes: &[u8]) -> Result<(), CodecError> {
        self.decode(bytes).map(drop)
    }
}

/// Declares one nominal type of a reflected schema with its encoding. The generators write its
/// input: a record's fields in wire order, or a sum's variants each with its wire tag.
#[macro_export]
macro_rules! wire {
    (struct $name:ident { $($field:ident: $ty:ty,)* }) => {
        #[allow(non_camel_case_types, non_snake_case)]
        #[derive(Clone, Debug, PartialEq)]
        pub struct $name {
            $(pub $field: $ty,)*
        }

        impl $crate::codec::Wire for $name {
            fn read(
                reader: &mut $crate::codec::Reader<'_>,
            ) -> Result<Self, $crate::codec::CodecError> {
                let _ = &reader;
                Ok(Self {
                    $($field: <$ty as $crate::codec::Wire>::read(reader)?,)*
                })
            }

            fn write(
                &self,
                writer: &mut $crate::codec::Writer,
            ) -> Result<(), $crate::codec::CodecError> {
                let _ = &writer;
                $($crate::codec::Wire::write(&self.$field, writer)?;)*
                Ok(())
            }
        }
    };
    (enum $name:ident {
        $($tag:literal => $variant:ident $(($($bind:ident: $ty:ty),+))?,)+
    }) => {
        #[allow(non_camel_case_types, clippy::large_enum_variant)]
        #[derive(Clone, Debug, PartialEq)]
        pub enum $name {
            $($variant $(($($ty),+))?,)+
        }

        impl $name {
            /// The variant's name, without its fields.
            pub const fn case(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => stringify!($variant),)+
                }
            }
        }

        impl $crate::codec::Wire for $name {
            fn read(
                reader: &mut $crate::codec::Reader<'_>,
            ) -> Result<Self, $crate::codec::CodecError> {
                match reader.count()? {
                    $($tag => Ok(Self::$variant $((
                        $(<$ty as $crate::codec::Wire>::read(reader)?),+
                    ))?),)+
                    _ => Err($crate::codec::CodecError::InvalidTag),
                }
            }

            fn write(
                &self,
                writer: &mut $crate::codec::Writer,
            ) -> Result<(), $crate::codec::CodecError> {
                match self {
                    $(Self::$variant $(($($bind),+))? => {
                        writer.tag($tag);
                        $($($crate::codec::Wire::write($bind, writer)?;)+)?
                    })+
                }
                Ok(())
            }
        }
    };
    (type $name:ident = $ty:ty;) => {
        #[allow(non_camel_case_types)]
        pub type $name = $ty;
    };
}
