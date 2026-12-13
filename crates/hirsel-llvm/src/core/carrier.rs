use super::*;

impl FunctionEmitter<'_> {
    pub(super) fn write_carrier(&mut self, to: AddressId, kind: CarrierKind) {
        let dst = self.address(to);
        let (data, len, cap) = match kind {
            CarrierKind::Empty => {
                let zst = match carrier_edge(&self.module.types, self.body.addresses[to.index()].ty)
                {
                    Some(FieldTy::Seq(e)) => field_size(&self.module.types, self.recipes, e).0 == 0,
                    _ => false,
                };
                (Value::Null, int(0), int(if zst { u64::MAX } else { 0 }))
            }
            CarrierKind::MapStrongEmpty => {
                let one = self.cast(Cast::IntToPtr, &Type::I64, &int(1), &Type::Ptr);
                (one, int(0), int(0))
            }
            CarrierKind::Block {
                block,
                len,
                capacity,
            } => (
                self.numeric(block),
                self.numeric(len),
                self.numeric(capacity),
            ),
            CarrierKind::Slice { from, lo, hi } => {
                let fp = self.address(from);
                let lo = self.numeric(lo);
                let hi = self.numeric(hi);
                let stride =
                    match carrier_edge(&self.module.types, self.body.addresses[to.index()].ty) {
                        Some(FieldTy::Seq(e)) => field_size(&self.module.types, self.recipes, e).0,
                        _ => 0,
                    };
                let len = self.bin(Binary::Sub, &Type::I64, &hi, &lo);
                let data = if carrier_edge(&self.module.types, self.body.addresses[from.index()].ty)
                    .is_some()
                {
                    let src_data = self.load(&Type::Ptr, &fp, 8);
                    let is_null = self.cmp(Predicate::Eq, &Type::Ptr, &src_data, &Value::Null);
                    let shifted = self.gep(&Type::bytes(stride), &src_data, &lo, false);
                    self.select(&Type::Ptr, &is_null, &Value::Null, &shifted)
                } else {
                    self.gep(&Type::bytes(stride), &fp, &lo, false)
                };
                (data, len.clone(), len)
            }
            CarrierKind::Column { from, field } => {
                let fp = self.address(from);
                let src_data = self.load(&Type::Ptr, &fp, 8);
                let len_at = self.offset(&fp, 8);
                let cap_at = self.offset(&fp, 16);
                let src_len = self.load(&Type::I64, &len_at, 8);
                let src_cap = self.load(&Type::I64, &cap_at, 8);
                let mut off = int(0);
                if let Some(FieldTy::Columns(row)) =
                    carrier_edge(&self.module.types, self.body.addresses[from.index()].ty)
                {
                    let strides =
                        hirsel_core_layout::column_strides(&self.module.types, self.recipes, row);
                    for (_, stride) in strides.into_iter().take(field as usize) {
                        let bytes = self.bin(Binary::Mul, &Type::I64, &src_cap, &int(stride));
                        let rounded = self.bin(Binary::Add, &Type::I64, &bytes, &int(7));
                        let rounded = self.bin(Binary::And, &Type::I64, &rounded, &int(!7u64));
                        off = self.bin(Binary::Add, &Type::I64, &off, &rounded);
                    }
                }
                let is_null = self.cmp(Predicate::Eq, &Type::Ptr, &src_data, &Value::Null);
                let shifted = self.offset_by(&src_data, &off);
                let data = self.select(&Type::Ptr, &is_null, &Value::Null, &shifted);
                (data, src_len.clone(), src_len)
            }
            CarrierKind::StaticLocator { data, at } => {
                let (bytes, width) = self.module.statics[data.index()]
                    .compact_window()
                    .expect("checked frozen locator");
                let len = int(bytes.len() as u64);
                let pointer = self.offset(&Value::global(format!("s{}", data.0)), 16);
                let w = self.offset(&dst, 24);
                self.store(&Type::I64, &int(width.bytes()), &w, 8);
                (pointer, len, int(at))
            }
            CarrierKind::Static { data, len } => {
                (Value::global(format!("s{}", data.0)), int(len), int(0))
            }
            CarrierKind::StaticComputed { data } => {
                let base = Value::global(format!("s{}", data.0));
                let len = self.load(&Type::I64, &base, 8);
                let empty = self.cmp(Predicate::Eq, &Type::I64, &len, &int(0));
                let payload = self.offset(&base, 8);
                let data = self.select(&Type::Ptr, &empty, &Value::Null, &payload);
                (data, len, int(0))
            }
            CarrierKind::DescriptorIdentity { descriptor } => {
                let d = self.numeric(descriptor);
                let len_at = self.offset(&d, 8);
                let len = self.load(&Type::I64, &len_at, 8);
                let empty = self.cmp(Predicate::Eq, &Type::I64, &len, &int(0));
                let payload = self.offset(&d, 24);
                let data = self.select(&Type::Ptr, &empty, &Value::Null, &payload);
                (data, len, int(0))
            }
            CarrierKind::DescriptorRevision { descriptor } => {
                let d = self.numeric(descriptor);
                let rel_at = self.offset(&d, 16);
                let rel = self.load(&Type::I64, &rel_at, 8);
                let d_int = self.cast(Cast::PtrToInt, &Type::Ptr, &d, &Type::I64);
                let rev_int = self.bin(Binary::Add, &Type::I64, &d_int, &rel);
                let rev = self.cast(Cast::IntToPtr, &Type::I64, &rev_int, &Type::Ptr);
                let len = self.load(&Type::I64, &rev, 8);
                let empty = self.cmp(Predicate::Eq, &Type::I64, &len, &int(0));
                let payload = self.offset(&rev, 8);
                let data = self.select(&Type::Ptr, &empty, &Value::Null, &payload);
                (data, len, int(0))
            }
            CarrierKind::Frame {
                storage,
                len,
                capacity,
            } => (
                self.address(storage),
                self.numeric(len),
                self.numeric(capacity),
            ),
            CarrierKind::MapGroups { from } => {
                let fp = self.address(from);
                let src_data = self.load(&Type::Ptr, &fp, 8);
                let cap_at = self.offset(&fp, 16);
                let src_cap = self.load(&Type::I64, &cap_at, 8);
                let map_ft = carrier_edge(&self.module.types, self.body.addresses[from.index()].ty)
                    .expect("wf: map_groups source is map");
                let regions = hirsel_core_layout::storage::regions(
                    hirsel_core_layout::PhysicalLayout::Native64,
                    &self.module.types,
                    self.recipes,
                    map_ft,
                )
                .expect("map regions");
                let off = regions[2].lower_offset(&mut build::Steps(self), &src_cap);
                let bytes = regions[2].lower_count(&mut build::Steps(self), &src_cap);
                let cap_zero = self.cmp(Predicate::Eq, &Type::I64, &src_cap, &int(0));
                let data_zero = self.cmp(Predicate::Eq, &Type::Ptr, &src_data, &Value::Null);
                let empty = self.bin(Binary::Or, &Type::I1, &cap_zero, &data_zero);
                let shifted = self.offset_by(&src_data, &off);
                let data = self.select(&Type::Ptr, &empty, &Value::Null, &shifted);
                let len = self.select(&Type::I64, &empty, &int(0), &bytes);
                (data, len.clone(), len)
            }
            CarrierKind::LocatorWindow { from } => {
                let fp = self.address(from);
                let base = self.load(&Type::Ptr, &fp, 8);
                let len = self.load_native(&fp, 8, Type::I64);
                (base, len.clone(), len)
            }
            CarrierKind::FrozenView { from } => {
                let fp = self.address(from);
                let src_data = self.load(&Type::Ptr, &fp, 8);
                let meta = self.load_native(&fp, 8, Type::I64);
                let src_cap = self.load_native(&fp, 16, Type::I64);
                let tag = self.bin(Binary::And, &Type::I64, &meta, &int(1));
                let is_static = self.cmp(Predicate::Ne, &Type::I64, &tag, &int(0));
                let heap_len = self.bin(Binary::LShr, &Type::I64, &meta, &int(1));
                let len = self.select(&Type::I64, &is_static, &src_cap, &heap_len);
                let empty = self.cmp(Predicate::Eq, &Type::I64, &len, &int(0));
                let data = self.select(&Type::Ptr, &empty, &Value::Null, &src_data);
                let cap = self.select(&Type::I64, &empty, &int(0), &src_cap);
                (data, len, cap)
            }
        };
        let memory = Memory {
            align: 8,
            scopes: self.access_facts(&[to]),
            tbaa: (self.facts && !matches!(kind, CarrierKind::StaticLocator { .. }))
                .then_some(alias::SEQ_WORD_ACCESS),
            ..Memory::default()
        };
        self.store_with(&Type::Ptr, &data, &dst, &memory);
        let len_at = self.offset(&dst, 8);
        self.store_with(&Type::I64, &len, &len_at, &memory);
        let cap_at = self.offset(&dst, 16);
        self.store_with(&Type::I64, &cap, &cap_at, &memory);
    }
}
