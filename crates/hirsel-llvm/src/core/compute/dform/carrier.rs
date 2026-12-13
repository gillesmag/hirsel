use super::*;

impl Dfn<'_, '_> {
    pub(super) fn write_carrier(&mut self, to: AddressId, kind: CarrierKind) {
        let dst = self.addr(to);
        let (data, len, cap) = match kind {
            CarrierKind::Empty => {
                let zst =
                    match carrier_edge(&self.module().types, self.body.addresses[to.index()].ty) {
                        Some(FieldTy::Seq(e)) => {
                            PHYSICAL
                                .held_size(&self.module().types, self.input.recipes, Repr::Own, e)
                                .0
                                == 0
                        }
                        _ => false,
                    };
                (int(0), int(0), int(if zst { u64::MAX } else { 0 }))
            }
            CarrierKind::MapStrongEmpty => (int(1), int(0), int(0)),
            CarrierKind::Block {
                block,
                len,
                capacity,
            } => (self.pointer(block), self.word(len), self.word(capacity)),
            CarrierKind::Slice { from, lo, hi } => {
                let fp = self.addr(from);
                let lo = self.word(lo);
                let hi = self.word(hi);
                let stride =
                    match carrier_edge(&self.module().types, self.body.addresses[to.index()].ty) {
                        Some(FieldTy::Seq(e)) => {
                            PHYSICAL
                                .held_size(&self.module().types, self.input.recipes, Repr::Own, e)
                                .0
                        }
                        _ => 0,
                    };
                let len = self.bin(Binary::Sub, &Type::I64, &hi, &lo);
                let off = self.bin(Binary::Mul, &Type::I64, &lo, &int(stride));
                let data =
                    if carrier_edge(&self.module().types, self.body.addresses[from.index()].ty)
                        .is_some()
                    {
                        let src_data_32 = self.load_at(&Type::I32, &fp, 4);
                        let src_data = self.zext(&Type::I32, &src_data_32, &Type::I64);
                        let is_null = self.cmp(Predicate::Eq, &Type::I64, &src_data, &int(0));
                        let shifted = self.bin(Binary::Add, &Type::I64, &src_data, &off);
                        self.select(&Type::I64, &is_null, &int(0), &shifted)
                    } else {
                        self.bin(Binary::Add, &Type::I64, &fp, &off)
                    };
                (data, len.clone(), len)
            }
            CarrierKind::Column { from, field } => {
                let fp = self.addr(from);
                let src_data_32 = self.load_at(&Type::I32, &fp, 4);
                let src_data = self.zext(&Type::I32, &src_data_32, &Type::I64);
                let len_at = self.offset_word(&fp, 8);
                let cap_at = self.offset_word(&fp, 16);
                let src_len = self.load_at(&Type::I64, &len_at, 8);
                let src_cap = self.load_at(&Type::I64, &cap_at, 8);
                let mut off = int(0);
                let strides: Vec<u64> = if let Some(FieldTy::Columns(row)) =
                    carrier_edge(&self.module().types, self.body.addresses[from.index()].ty)
                {
                    hirsel_core_layout::columns(&self.module().types, row)
                        .into_iter()
                        .take(field as usize)
                        .map(|col| {
                            PHYSICAL
                                .held_size(
                                    &self.module().types,
                                    self.input.recipes,
                                    Repr::Own,
                                    &col,
                                )
                                .0
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                for stride in strides {
                    let bytes = self.bin(Binary::Mul, &Type::I64, &src_cap, &int(stride));
                    let rounded = self.bin(Binary::Add, &Type::I64, &bytes, &int(7));
                    let rounded = self.bin(Binary::And, &Type::I64, &rounded, &int(!7u64));
                    off = self.bin(Binary::Add, &Type::I64, &off, &rounded);
                }
                let is_null = self.cmp(Predicate::Eq, &Type::I64, &src_data, &int(0));
                let shifted = self.bin(Binary::Add, &Type::I64, &src_data, &off);
                let data = self.select(&Type::I64, &is_null, &int(0), &shifted);
                (data, src_len.clone(), src_len)
            }
            CarrierKind::StaticLocator { data, at } => {
                let (bytes, width) = self.module().statics[data.index()]
                    .compact_window()
                    .expect("checked frozen locator");
                let len = int(bytes.len() as u64);
                let p = Value::global(self.code.unit.data(data));
                let base = self.code.coerce(&p, &Type::Ptr, &Type::I64);
                let pointer = self.offset_word(&base, 16);
                let w = self.offset_word(&dst, 24);
                self.store_at(&Type::I64, &int(width.bytes()), &w, 8);
                (pointer, len, int(at))
            }
            CarrierKind::Static { data, len } => {
                let p = Value::global(self.code.unit.data(data));
                let p = self.code.coerce(&p, &Type::Ptr, &Type::I64);
                (p, int(len), int(0))
            }
            CarrierKind::StaticComputed { data } => {
                let p = Value::global(self.code.unit.data(data));
                let base = self.code.coerce(&p, &Type::Ptr, &Type::I64);
                let len = self.load_at(&Type::I64, &base, 8);
                let empty = self.cmp(Predicate::Eq, &Type::I64, &len, &int(0));
                let payload = self.offset_word(&base, 8);
                let data = self.select(&Type::I64, &empty, &int(0), &payload);
                (data, len, int(0))
            }
            CarrierKind::DescriptorIdentity { descriptor } => {
                let d = self.pointer(descriptor);
                let len_at = self.offset_word(&d, 8);
                let len = self.load_at(&Type::I64, &len_at, 8);
                let empty = self.cmp(Predicate::Eq, &Type::I64, &len, &int(0));
                let payload = self.offset_word(&d, 24);
                let data = self.select(&Type::I64, &empty, &int(0), &payload);
                (data, len, int(0))
            }
            CarrierKind::DescriptorRevision { descriptor } => {
                let d = self.pointer(descriptor);
                let rel_at = self.offset_word(&d, 16);
                let rel = self.load_at(&Type::I64, &rel_at, 8);
                let rev = self.bin(Binary::Add, &Type::I64, &d, &rel);
                let len = self.load_at(&Type::I64, &rev, 8);
                let empty = self.cmp(Predicate::Eq, &Type::I64, &len, &int(0));
                let payload = self.offset_word(&rev, 8);
                let data = self.select(&Type::I64, &empty, &int(0), &payload);
                (data, len, int(0))
            }
            CarrierKind::Frame {
                storage,
                len,
                capacity,
            } => (self.addr(storage), self.word(len), self.word(capacity)),
            CarrierKind::MapGroups { from } => {
                let fp = self.addr(from);
                let src_data_32 = self.load_at(&Type::I32, &fp, 4);
                let src_data = self.zext(&Type::I32, &src_data_32, &Type::I64);
                let cap_at = self.offset_word(&fp, 16);
                let src_cap = self.load_at(&Type::I64, &cap_at, 8);
                let map_ft =
                    carrier_edge(&self.module().types, self.body.addresses[from.index()].ty)
                        .expect("wf: map_groups source is map");
                let regions = hirsel_core_layout::storage::regions(
                    PHYSICAL,
                    &self.module().types,
                    self.input.recipes,
                    map_ft,
                )
                .expect("map regions");
                let off = regions[2].lower_offset(&mut crate::core::build::Steps(self), &src_cap);
                let bytes = regions[2].lower_count(&mut crate::core::build::Steps(self), &src_cap);
                let cap_zero = self.cmp(Predicate::Eq, &Type::I64, &src_cap, &int(0));
                let data_zero = self.cmp(Predicate::Eq, &Type::I64, &src_data, &int(0));
                let empty = self.bin(Binary::Or, &Type::I1, &cap_zero, &data_zero);
                let shifted = self.bin(Binary::Add, &Type::I64, &src_data, &off);
                let data = self.select(&Type::I64, &empty, &int(0), &shifted);
                let len = self.select(&Type::I64, &empty, &int(0), &bytes);
                (data, len.clone(), len)
            }
            CarrierKind::LocatorWindow { from } => {
                let fp = self.addr(from);
                let base = self.load_at(&Type::I32, &fp, 4);
                let base = self.zext(&Type::I32, &base, &Type::I64);
                let len = self.load_word(&fp, 8);
                (base, len.clone(), len)
            }
            CarrierKind::FrozenView { from } => {
                let fp = self.addr(from);
                let src_data_32 = self.load_at(&Type::I32, &fp, 4);
                let src_data = self.zext(&Type::I32, &src_data_32, &Type::I64);
                let meta = self.load_word(&fp, 8);
                let src_cap = self.load_word(&fp, 16);
                let tag = self.bin(Binary::And, &Type::I64, &meta, &int(1));
                let is_static = self.cmp(Predicate::Ne, &Type::I64, &tag, &int(0));
                let heap_len = self.bin(Binary::LShr, &Type::I64, &meta, &int(1));
                let len = self.select(&Type::I64, &is_static, &src_cap, &heap_len);
                let empty = self.cmp(Predicate::Eq, &Type::I64, &len, &int(0));
                let data = self.select(&Type::I64, &empty, &int(0), &src_data);
                let cap = self.select(&Type::I64, &empty, &int(0), &src_cap);
                (data, len, cap)
            }
        };
        let data_32 = self.cast(Cast::Trunc, &Type::I64, &data, &Type::I32);
        self.store_at(&Type::I32, &data_32, &dst, 4);
        let len_at = self.offset_word(&dst, 8);
        self.store_at(&Type::I64, &len, &len_at, 8);
        let cap_at = self.offset_word(&dst, 16);
        self.store_at(&Type::I64, &cap, &cap_at, 8);
    }
}
