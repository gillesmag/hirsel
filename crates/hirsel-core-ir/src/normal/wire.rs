use super::*;

pub(crate) struct Write<'order, 'm, 'b> {
    pub(super) bytes: Vec<u8>,
    pub(super) module: &'order mut ModuleOrder<'m>,
    pub(super) local: Option<BodyOrder<'b>>,
    pub(super) closure: bool,
    pub(super) abi: bool,
    pub(super) raw_ids: bool,
    pub(super) type_map: Option<&'m dyn Fn(u32) -> Option<u32>>,
    pub(super) unmapped: bool,
    pub(super) raw_limit: Option<usize>,
    pub(super) raw_overflow: bool,
    pub(super) abi_closures: Option<&'m [Option<ContentHash>]>,
    pub(super) site_files: std::collections::BTreeMap<(std::sync::Arc<str>, ContentHash), usize>,
}

impl<'order, 'm, 'b> Write<'order, 'm, 'b> {
    pub(super) fn module(module: &'order mut ModuleOrder<'m>) -> Self {
        Self {
            bytes: Vec::new(),
            module,
            local: None,
            closure: false,
            abi: false,
            raw_ids: false,
            type_map: None,
            unmapped: false,
            raw_limit: None,
            raw_overflow: false,
            abi_closures: None,
            site_files: Default::default(),
        }
    }

    pub(super) fn raw_writer(module: &'order mut ModuleOrder<'m>) -> Self {
        Self {
            raw_ids: true,
            ..Self::module(module)
        }
    }

    pub(super) fn local(&self) -> &BodyOrder<'b> {
        self.local
            .as_ref()
            .expect("a local reference is inside a body")
    }

    pub(super) fn local_mut(&mut self) -> &mut BodyOrder<'b> {
        self.local
            .as_mut()
            .expect("a local reference is inside a body")
    }

    pub(super) fn raw(&mut self, bytes: &[u8]) {
        if self.raw_overflow
            || self
                .raw_limit
                .is_some_and(|limit| bytes.len() > limit - self.bytes.len())
        {
            self.raw_overflow = true;
            return;
        }
        if !self.module.planning && reserve(self.module.meter, &mut self.bytes, bytes.len()) {
            self.bytes.extend_from_slice(bytes);
        }
    }

    pub(crate) fn count(&mut self, value: usize) {
        if self.module.planning {
            return;
        }
        if self.closure {
            (value as u64).write(self);
        } else {
            let mut scratch = [0u8; 10];
            let mut n = value as u64;
            let mut i = 0;
            while n >= 128 {
                scratch[i] = n as u8 | 128;
                n >>= 7;
                i += 1;
            }
            scratch[i] = n as u8;
            self.raw(&scratch[..=i]);
        }
    }

    fn local_row(&mut self, kind: LocalRow, row: usize) {
        if !self.module.planning {
            let number = self.local_mut().table(kind).get(row);
            self.count(number as usize);
            return;
        }
        let meter = self.module.meter;
        if self.local_mut().table(kind).number_metered(row, meter).1 {
            if let Some(meter) = meter {
                meter.descend(|| self.write_local_row(kind, row));
            } else {
                self.write_local_row(kind, row);
            }
        }
    }

    pub(super) fn write_local_row(&mut self, kind: LocalRow, row: usize) {
        let body = self.local().body;
        match kind {
            LocalRow::Slot => body.slots[row].write(self),
            LocalRow::Address => body.addresses[row].write(self),
            LocalRow::Call => body.calls[row].write(self),
            LocalRow::Edge => body.edges[row].write(self),
        }
    }

    pub(super) fn static_data(&mut self, data: &'m Static) {
        match data {
            Static::Bytes { align, bytes } => {
                0u8.write(self);
                align.write(self);
                bytes.write(self);
            }
            Static::Aggregate { ty, value } => {
                1u8.write(self);
                ty.write(self);
                value.write(self);
            }
            Static::Computed { ty, constant } => {
                2u8.write(self);
                ty.write(self);
                if self.module.planning {
                    let slots = &mut self.module.constant_slots;
                    if !slots.contains(&constant) && reserve(self.module.meter, slots, 1) {
                        slots.push(constant);
                    }
                } else {
                    constant.write(self);
                }
            }
        }
    }
}

pub(crate) struct Read<'a, 'b> {
    pub(crate) budget: &'b Debit<'b>,
    depth: usize,
    bytes: &'a [u8],
    pub(super) pools: Pools,
    last_file: Option<std::sync::Arc<str>>,
    pub(super) site_files: Vec<(std::sync::Arc<str>, ContentHash)>,
    pub(super) instance_closures: Vec<Vec<ContentHash>>,
    global_refs: [Option<u32>; 5],
    local_refs: [Option<u32>; 6],
}

impl<'a, 'b> Read<'a, 'b> {
    pub(super) fn static_data(&mut self) -> DecodeResult<Static> {
        match u8::read(self)? {
            0 => Ok(Static::Bytes {
                align: Wire::read(self)?,
                bytes: Wire::read(self)?,
            }),
            1 => Ok(Static::Aggregate {
                ty: Wire::read(self)?,
                value: Wire::read(self)?,
            }),
            2 => Ok(Static::Computed {
                ty: Wire::read(self)?,
                constant: Wire::read(self)?,
            }),
            _ => Err(invalid("unknown Static tag")),
        }
    }

    pub(crate) fn new(bytes: &'a [u8], magic: &[u8], budget: &'b Debit<'b>) -> DecodeResult<Self> {
        budget.check_depth(1)?;
        let header_len = magic.len() - 2;
        if bytes.get(..header_len) == Some(&magic[..header_len])
            && bytes
                .get(header_len..magic.len())
                .is_some_and(|version| version != &magic[header_len..])
        {
            return Err(DecodeError::Unsupported("code frame version"));
        }
        let bytes = bytes
            .strip_prefix(magic)
            .ok_or_else(|| invalid("normal form header"))?;
        Ok(Self::raw(bytes, budget))
    }

    pub(crate) fn raw(bytes: &'a [u8], budget: &'b Debit<'b>) -> Self {
        Self {
            budget,
            depth: 1,
            bytes,
            pools: Pools::default(),
            last_file: None,
            site_files: Vec::new(),
            instance_closures: Vec::new(),
            global_refs: [None; 5],
            local_refs: [None; 6],
        }
    }

    pub(crate) fn take(&mut self, n: usize) -> DecodeResult<&'a [u8]> {
        self.budget.poll()?;
        let (head, tail) = self
            .bytes
            .split_at_checked(n)
            .ok_or_else(|| invalid("truncated normal form"))?;
        self.bytes = tail;
        Ok(head)
    }

    pub(crate) fn remaining(&self) -> &'a [u8] {
        self.bytes
    }

    pub(crate) fn unsigned(&mut self) -> DecodeResult<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = u8::read(self)?;
            if shift == 63 && byte > 1 {
                break;
            }
            value |= u64::from(byte & 127) << shift;
            if byte < 128 {
                if shift == 0 || byte != 0 {
                    return Ok(value);
                }
                break;
            }
        }
        Err(invalid("invalid unsigned LEB128"))
    }

    pub(crate) fn index(&mut self) -> DecodeResult<u32> {
        self.unsigned()?
            .try_into()
            .map_err(|_| invalid("index exceeds u32"))
    }

    pub(crate) fn count(&mut self) -> DecodeResult<usize> {
        let count =
            usize::try_from(self.unsigned()?).map_err(|_| invalid("count exceeds usize"))?;
        if count > self.bytes.len() {
            return Err(invalid("count exceeds remaining bytes"));
        }
        Ok(count)
    }

    pub(crate) fn read_vec<T>(
        &mut self,
        len: usize,
        mut item: impl FnMut(&mut Self) -> DecodeResult<T>,
    ) -> DecodeResult<Vec<T>> {
        self.nested(|input| {
            let mut vec = Vec::new();
            for _ in 0..len {
                let value = item(input)?;
                input.budget.reserve(&mut vec, 1)?;
                vec.push(value);
            }
            Ok(vec)
        })
    }

    pub(crate) fn nested<T>(
        &mut self,
        decode: impl FnOnce(&mut Self) -> DecodeResult<T>,
    ) -> DecodeResult<T> {
        self.budget.check_depth(self.depth + 1)?;
        self.depth += 1;
        let result = decode(self);
        self.depth -= 1;
        result
    }

    /// Decode a sub-item against an independent `Debit` (e.g. a per-row scratch
    /// debit that can be refunded on deduplication or absorbed on retention).
    pub(crate) fn with_budget<'d, T>(
        &mut self,
        budget: &'d Debit<'d>,
        decode: impl FnOnce(&mut Read<'a, 'd>) -> DecodeResult<T>,
    ) -> DecodeResult<T> {
        let mut sub = Read {
            budget,
            depth: self.depth,
            bytes: self.bytes,
            pools: std::mem::take(&mut self.pools),
            last_file: self.last_file.take(),
            site_files: std::mem::take(&mut self.site_files),
            instance_closures: std::mem::take(&mut self.instance_closures),
            global_refs: self.global_refs,
            local_refs: self.local_refs,
        };
        let result = decode(&mut sub);
        self.bytes = sub.bytes;
        self.pools = sub.pools;
        self.last_file = sub.last_file;
        self.site_files = sub.site_files;
        self.instance_closures = sub.instance_closures;
        self.global_refs = sub.global_refs;
        self.local_refs = sub.local_refs;
        result
    }

    pub(crate) fn charge_members(&mut self, len: usize) -> DecodeResult<()> {
        self.budget.charge_members(len)
    }

    pub(crate) fn charge_slots(&mut self, len: usize) -> DecodeResult<()> {
        self.budget.charge_slots(len)
    }

    fn reference(&mut self, global: bool, kind: usize) -> DecodeResult<u32> {
        let id = self.index()?;
        let max = if global {
            &mut self.global_refs[kind]
        } else {
            &mut self.local_refs[kind]
        };
        *max = (*max).max(Some(id));
        Ok(id)
    }

    fn check_refs<const N: usize>(refs: [Option<u32>; N], limits: [usize; N]) -> DecodeResult<()> {
        if refs
            .into_iter()
            .zip(limits)
            .all(|(max, len)| max.is_none_or(|id| (id as usize) < len))
        {
            Ok(())
        } else {
            Err(invalid("reference outside normal form table"))
        }
    }

    pub(super) fn check_globals(&self, module: &Module) -> DecodeResult<()> {
        Self::check_refs(
            self.global_refs,
            [
                module.types.len(),
                module.signatures.len(),
                module.statics.len(),
                module.instances.len(),
                module.functions.len(),
            ],
        )
    }

    pub(super) fn check_locals(&mut self, body: &Body) -> DecodeResult<()> {
        Self::check_refs(
            std::mem::take(&mut self.local_refs),
            [
                body.blocks.len(),
                body.values.len(),
                body.slots.len(),
                body.addresses.len(),
                body.calls.len(),
                body.edges.len(),
            ],
        )
    }

    pub(crate) fn end(self) -> DecodeResult<()> {
        self.budget.check()?;
        if self.bytes.is_empty() {
            Ok(())
        } else {
            Err(invalid("trailing normal form bytes"))
        }
    }
}

pub(crate) fn invalid(message: &'static str) -> DecodeError {
    DecodeError::Malformed(message)
}

pub(crate) trait Wire: Sized {
    fn write(&self, out: &mut Write<'_, '_, '_>);
    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self>;
}

macro_rules! integers {
    ($($ty:ty),*) => {$(
        impl Wire for $ty {
            fn write(&self, out: &mut Write<'_, '_, '_>) {
                out.raw(&self.to_le_bytes());
            }

            fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
                Ok(Self::from_le_bytes(input.take(std::mem::size_of::<Self>())?.try_into().unwrap()))
            }
        }
    )*};
}
integers!(u8, u16, u32, u64);

impl Wire for LaneMap {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        out.count(self.indices().len());
        out.raw(self.indices());
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let count = input.count()?;
        if !matches!(count, 2 | 4 | 8) {
            return Err(invalid("invalid vector shuffle length"));
        }
        Self::new(input.take(count)?).ok_or_else(|| invalid("invalid vector shuffle index"))
    }
}

impl Wire for bool {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        u8::from(*self).write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        match u8::read(input)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(invalid("invalid boolean")),
        }
    }
}

impl<T: Wire> Wire for Option<T> {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        self.is_some().write(out);
        if let Some(value) = self {
            value.write(out);
        }
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        bool::read(input)?.then(|| T::read(input)).transpose()
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        write_slice(self, out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let len = input.count()?;
        input.read_vec(len, T::read)
    }
}

/// A shared row is written as the row it shares, and read as its own allocation.
impl<T: Wire> Wire for std::sync::Arc<T> {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        (**self).write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let item = T::read(input)?;
        input.budget.allocation::<T>(1)?;
        Ok(std::sync::Arc::new(item))
    }
}

impl<T: Wire> Wire for Box<T> {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        (**self).write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        input.nested(|input| {
            let item = T::read(input)?;
            input.budget.allocation::<T>(1)?;
            Ok(Box::new(item))
        })
    }
}

impl Wire for String {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        out.count(self.len());
        out.raw(self.as_bytes());
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let n = input.count()?;
        let bytes = input.take(n)?;
        let value = std::str::from_utf8(bytes).map_err(|_| invalid("invalid UTF-8"))?;
        input.budget.charge_bytes(n)?;
        Ok(value.to_owned())
    }
}

impl Wire for std::sync::Arc<str> {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        out.count(self.len());
        out.raw(self.as_bytes());
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let n = input.count()?;
        let bytes = input.take(n)?;
        let value = std::str::from_utf8(bytes).map_err(|_| invalid("invalid UTF-8"))?;
        if let Some(file) = &input.last_file
            && file.as_ref() == value
        {
            return Ok(file.clone());
        }
        input.budget.charge_bytes(n)?;
        input.budget.allocation::<[usize; 2]>(1)?;
        let file = Self::from(value);
        input.last_file = Some(file.clone());
        Ok(file)
    }
}

pub(super) fn write_slice<T: Wire>(values: &[T], out: &mut Write<'_, '_, '_>) {
    out.count(values.len());
    for value in values {
        value.write(out);
    }
}

macro_rules! rows {
    ($($ty:ident : $global:literal, $kind:literal => $visit:expr),* $(,)?) => {$(
        impl Wire for $ty {
            fn write(&self, out: &mut Write<'_, '_, '_>) {
                let mut id = self.0;
                if $global && $kind == 0 && let Some(map) = out.type_map {
                    let Some(mapped) = map(id) else {
                        out.unmapped = true;
                        return;
                    };
                    id = mapped;
                }
                if out.closure {
                    id.write(out);
                } else if out.raw_ids {
                    out.count(id as usize);
                } else if out.abi {
                    let hash = match out.abi_closures {
                        Some(closures) => closures[self.0 as usize].expect("ABI shape hash"),
                        None => super::metered_closure_hash(
                            out.module.module, TypeId(self.0), ClosureKind::Abi, &Debit::unlimited()
                        ).expect("unmetered ABI closure"),
                    };
                    hash.write(out);
                } else {
                    let number = ($visit)(out, self.0 as usize);
                    out.count(number as usize);
                }
            }

            fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
                input.reference($global, $kind).map(Self)
            }
        }
    )*};
}
rows! {
    TypeId: true, 0 => |out: &mut Write<'_, '_, '_>, row| out.module.row(GlobalRow::Type, row),
    TypeRef: true, 0 => |out: &mut Write<'_, '_, '_>, row| out.module.row(GlobalRow::Type, row),
    SigId: true, 1 => |out: &mut Write<'_, '_, '_>, row| out.module.row(GlobalRow::Signature, row),
    StaticId: true, 2 => |out: &mut Write<'_, '_, '_>, row| out.module.row(GlobalRow::Static, row),
    InstanceId: true, 3 => |out: &mut Write<'_, '_, '_>, row| out.module.row(GlobalRow::Instance, row),
    FuncId: true, 4 => |out: &mut Write<'_, '_, '_>, row| out.module.function(row),
    FuncRef: true, 4 => |out: &mut Write<'_, '_, '_>, row| out.module.function(row),
    BlockId: false, 0 => |out: &mut Write<'_, '_, '_>, row| out.local().blocks.get(row),
    ValueId: false, 1 => |out: &mut Write<'_, '_, '_>, row| out.local().values.get(row),
}

macro_rules! local_rows {
    ($($ty:ident => $row:ident, $kind:literal),*) => {$(
        impl Wire for $ty {
            fn write(&self, out: &mut Write<'_, '_, '_>) {
                out.local_row(LocalRow::$row, self.index());
            }

            fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
                input.reference(false, $kind).map(Self)
            }
        }
    )*};
}
local_rows!(SlotId => Slot, 2, AddressId => Address, 3, CallId => Call, 4, EdgeId => Edge, 5);

macro_rules! pools {
    ($($ty:ty => $pool:ident),*) => {$(
        impl Wire for PoolRange<$ty> {
            fn write(&self, out: &mut Write<'_, '_, '_>) {
                let pool = &out.local().body.pools.$pool;
                write_slice(self.get(pool).expect("checked pool range"), out);
            }

            fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
                let len = input.count()?;
                let start = input.pools.$pool.len();
                input.nested(|input| {
                    for _ in 0..len {
                        let item = <$ty>::read(input)?;
                        input.budget.reserve(&mut input.pools.$pool, 1)?;
                        input.pools.$pool.push(item);
                    }
                    Ok(())
                })?;
                Ok(Self::new(start as u32, len as u32))
            }
        }
    )*};
}
pools!(ValueId => values, Step => steps, Arg => args, SwitchArm => arms);

macro_rules! record {
    ($ty:ty { $($field:ident),* $(,)? }) => {
        impl Wire for $ty {
            fn write(&self, out: &mut Write<'_, '_, '_>) {
                let Self { $($field),* } = self;
                $($field.write(out);)*
            }

            fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
                Ok(Self { $($field: Wire::read(input)?),* })
            }
        }
    };
}

macro_rules! wire_field {
    (write $out:ident, $field:ident) => {
        $field.write($out)
    };
    (write $out:ident, $field:ident @ index) => {
        $out.count(*$field as usize)
    };
    (write $out:ident, $field:ident @ optional_index) => {{
        $field.is_some().write($out);
        if let Some(index) = $field {
            $out.count(*index as usize);
        }
    }};
    (read $input:ident, $field:ident) => {
        Wire::read($input)
    };
    (read $input:ident, $field:ident @ index) => {
        $input.index()
    };
    (read $input:ident, $field:ident @ optional_index) => {{ bool::read($input)?.then(|| $input.index()).transpose() }};
}

pub(super) trait Tagged {
    fn tag(&self) -> u8;
    fn defines_tag(tag: u8) -> bool;
}

macro_rules! tags {
    (@ignore $field:ident) => { _ };
    ($ty:ty { $($tag:literal => $name:ident $( ( $($part:ident $(@ $part_kind:ident)?),+ ) )? $( { $($field:ident $(@ $field_kind:ident)?),+ } )?),* $(,)? }) => {
        const _: () = {
            let mut used = [false; 256];
            $(
                assert!(!used[$tag], concat!("duplicate ", stringify!($ty), " tag ", stringify!($tag)));
                used[$tag] = true;
            )*
        };

        impl Tagged for $ty {
            fn tag(&self) -> u8 {
                match self {
                    $(Self::$name $(( $(tags!(@ignore $part)),+ ))? $({ $($field: _),+ })? => $tag),*
                }
            }

            fn defines_tag(tag: u8) -> bool {
                matches!(tag, $($tag)|*)
            }
        }

        impl Wire for $ty {
            fn write(&self, out: &mut Write<'_, '_, '_>) {
                match self {
                    $(Self::$name $(( $($part),+ ))? $({ $($field),+ })? => {
                        if out.closure {
                            ($tag as u32).write(out);
                        } else {
                            ($tag as u8).write(out);
                        }
                        $($(wire_field!(write out, $part $(@ $part_kind)?);)+)?
                        $($(wire_field!(write out, $field $(@ $field_kind)?);)+)?
                    }),*
                }
            }

            fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
                match u8::read(input)? {
                    $($tag => Ok(Self::$name $(( $(wire_field!(read input, $part $(@ $part_kind)?)?),+ ))? $({ $($field: wire_field!(read input, $field $(@ $field_kind)?)?),+ })?)),*,
                    _ => Err(invalid(concat!("unknown ", stringify!($ty), " tag"))),
                }
            }
        }
    };
}

impl Wire for DefPath {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        if out.module.planning {
            return;
        }
        if out.closure {
            self.0.write(out);
        } else {
            self.definition_identity().write(out);
        }
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let text = String::read(input)?;
        // The package name splits at the first `@` (PROG-1); escaped, it holds no `/`.
        let (package, rest) = text
            .split_once('@')
            .ok_or_else(|| invalid("missing package version"))?;
        let mut parts = rest.split('/');
        let version = parts.next().unwrap_or_default();
        fn component(text: &str, budget: &Debit<'_>) -> DecodeResult<String> {
            budget.charge_bytes(text.len())?;
            let mut input = text.as_bytes().iter().copied();
            let mut bytes = Vec::with_capacity(text.len());
            while let Some(byte) = input.next() {
                match byte {
                    b'%' => {
                        let high = input.next().and_then(|b| (b as char).to_digit(16));
                        let low = input.next().and_then(|b| (b as char).to_digit(16));
                        let value = high.zip(low).ok_or_else(|| invalid("bad path escape"))?;
                        bytes.push((value.0 * 16 + value.1) as u8);
                    }
                    b => bytes.push(b),
                }
            }
            String::from_utf8(bytes).map_err(|_| invalid("invalid path UTF-8"))
        }
        let mut modules = Vec::new();
        for part in parts {
            input.budget.reserve(&mut modules, 1)?;
            modules.push(component(part, input.budget)?);
        }
        let name = modules.pop().ok_or_else(|| invalid("missing item name"))?;
        input.budget.charge_bytes(version.len())?;
        let path = Self::from(ItemPath {
            package: PackageId {
                name: component(package, input.budget)?,
                version: version.to_owned(),
            },
            modules,
            name,
        });
        // The canonical spelling may grow its output buffer geometrically.
        let spelling = input.budget.scratch();
        spelling.charge_bytes(text.len().saturating_mul(4).saturating_add(8))?;
        if path.definition_identity() != text
            || !version.bytes().all(|b| b.is_ascii_digit())
            || version.is_empty()
            || (version.len() > 1 && version.starts_with('0'))
        {
            return Err(invalid("noncanonical definition identity"));
        }
        Ok(path)
    }
}

impl Wire for ContentHash {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        out.raw(&self.0);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self(input.take(32)?.try_into().unwrap()))
    }
}

record!(Identity {
    definition,
    dictionaries,
    closures
});

impl Wire for InstanceKey {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        self.definition.write(out);
        self.dictionaries.write(out);
        out.count(self.arguments.len());
        if !out.module.planning {
            for (arg_idx, &arg) in self.arguments.iter().enumerate() {
                let kind = out.module.module.instance_arg_closure_kind(self, arg_idx);
                out.module.closure_hash(arg, kind).write(out);
            }
        }
        let prior = std::mem::replace(&mut out.module.metadata, true);
        self.arguments.write(out);
        out.module.metadata = prior;
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let Identity {
            definition,
            dictionaries,
            closures,
        } = Wire::read(input)?;
        let arguments: Vec<TypeId> = Wire::read(input)?;
        if arguments.len() != closures.len() {
            return Err(invalid("instance argument and closure counts differ"));
        }
        input.budget.reserve(&mut input.instance_closures, 1)?;
        input.instance_closures.push(closures);
        Ok(Self {
            definition,
            dictionaries,
            arguments,
        })
    }
}

pub(super) fn encode_closure(rows: &[ClosureRow], out: &mut Write<'_, '_, '_>) {
    out.closure = true;
    out.count(rows.len());
    for row in rows {
        row.shape.write(out);
        let [finalizer, clone, codec, key_codec] = &row.hooks;
        finalizer.write(out);
        clone.write(out);
        write_codecs(codec, key_codec, out);
    }
}

record!(ClosureHook {
    definition,
    dictionaries,
    arguments,
    signature
});
record!(PackageId { name, version });
record!(ItemPath {
    package,
    modules,
    name
});
/// `dest` is a tag: 0 none, 1 an owned result's type, 2 a view's type and its
/// anchors (OWN-20), never empty; a signature with no anchors has the bytes it had
/// before they existed.
impl Wire for Signature {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        let Self {
            params,
            results,
            dest,
            anchors,
            never,
        } = self;
        params.write(out);
        results.write(out);
        match (dest, anchors.is_empty()) {
            (None, _) => 0u8.write(out),
            (Some(t), true) => {
                1u8.write(out);
                t.write(out);
            }
            (Some(t), false) => {
                2u8.write(out);
                t.write(out);
                anchors.write(out);
            }
        }
        never.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let params = Wire::read(input)?;
        let results = Wire::read(input)?;
        let (dest, anchors) = match u8::read(input)? {
            0 => (None, vec![]),
            1 => (Some(Wire::read(input)?), vec![]),
            2 => {
                let dest = Some(Wire::read(input)?);
                let anchors: Vec<u32> = Wire::read(input)?;
                if anchors.is_empty() {
                    return Err(invalid("a dest view with no anchors"));
                }
                (dest, anchors)
            }
            _ => return Err(invalid("invalid dest tag")),
        };
        Ok(Self {
            params,
            results,
            dest,
            anchors,
            never: Wire::read(input)?,
        })
    }
}
record!(Field { name, ty });
record!(SpawnTypes { x, r });
record!(Case { name, fields });
record!(AddressInfo { base, steps, ty });

impl Wire for CallSite {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        let Self {
            callee,
            signature,
            args,
            results,
            fail,
            cold: _,
        } = self;
        callee.write(out);
        signature.write(out);
        args.write(out);
        results.write(out);
        fail.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self {
            callee: Wire::read(input)?,
            signature: Wire::read(input)?,
            args: Wire::read(input)?,
            results: Wire::read(input)?,
            fail: Wire::read(input)?,
            cold: false,
        })
    }
}

impl Wire for Edge {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        let Self {
            target,
            args,
            cold: _,
        } = self;
        target.write(out);
        args.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self {
            target: Wire::read(input)?,
            args: Wire::read(input)?,
            cold: false,
        })
    }
}

record!(SwitchArm { value, edge });

impl Wire for CompactRoot {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        self.ty.write(out);
        self.width.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        Ok(Self {
            ty: Wire::read(input)?,
            width: Wire::read(input)?,
        })
    }
}

use shape::write_codecs;
pub(super) mod shape;

impl Wire for Site {
    fn write(&self, out: &mut Write<'_, '_, '_>) {
        out.count(out.site_files[&(self.file.clone(), self.digest)]);
        self.line.write(out);
        self.column.write(out);
    }

    fn read(input: &mut Read<'_, '_>) -> DecodeResult<Self> {
        let index = input.count()?;
        let (file, digest) = input
            .site_files
            .get(index)
            .cloned()
            .ok_or_else(|| invalid("invalid annex file index"))?;
        Ok(Self {
            file,
            digest,
            line: Wire::read(input)?,
            column: Wire::read(input)?,
        })
    }
}

mod tags {
    use super::*;
    include!("tags.rs");
}
