use super::*;

pub(super) struct Cut {
    pub edge: FieldTy,
    pub entry: Option<hirsel_core_layout::MapEntry>,
    pub columns: Vec<(FieldTy, u64, u64)>,
    pub base: u64,
    pub stride: u64,
    pub from: u64,
    pub to: u64,
}

impl<'m, H: Host<'m>> Machine<'m, H> {
    fn column_parts(&self, row: &FieldTy) -> Vec<(u64, u64)> {
        if let FieldTy::Inline(t) = row
            && let hirsel_core_layout::Body::Record(fields) = &self.m.types[t.index()].body
            && !fields.is_empty()
        {
            let fixed = self.fixed(*t);
            return fields
                .iter()
                .enumerate()
                .map(|(k, f)| (fixed.offsets[0][k], self.stride(&f.ty)))
                .collect();
        }
        vec![(0, self.stride(row))]
    }

    fn seq_carrier(
        &mut self,
        b: &Body,
        places: &[(u64, At)],
        carrier: AddressId,
    ) -> (u64, u64, u64, u64, FieldTy, u64) {
        let at = places[carrier.index()].0;
        let edge = closed_edge(&self.m.types, b.addresses[carrier.index()].ty)
            .expect("wf: a closed instruction names a sequence, columns or map carrier")
            .clone();
        let stride = match &edge {
            FieldTy::Seq(element) => self.stride(element),
            FieldTy::Columns(_) => 0,
            FieldTy::Map(k, v) => map_entry(&self.m.types, &self.recipes, k, v).stride,
            _ => unreachable!("a closed edge is a sequence, columns or a map"),
        };
        self.touch(carrier, at, hirsel_core_layout::SEQ_CARRIER as usize, true);
        let (data, len, cap) = (
            self.load(at, 8),
            self.load(at + 8, 8),
            self.load(at + 16, 8),
        );
        (at, data, len, cap, edge, stride)
    }

    pub(super) fn closed(&mut self, b: &Body, places: &[(u64, At)], inst: &Inst) {
        match *inst {
            Inst::SeqPush { carrier, from } => {
                let (at, data, len, cap, edge, n) = self.seq_carrier(b, places, carrier);
                assert!(len < cap, "push onto a full carrier");
                if let FieldTy::Columns(row) = &edge {
                    let f = places[from.index()].0;
                    let mut base = data;
                    for (field_off, stride) in self.column_parts(row) {
                        if stride > 0 {
                            self.touch(from, f + field_off, stride as usize, false);
                            self.copy_bytes(f + field_off, base + len * stride, stride as usize);
                        }
                        base += (cap * stride).next_multiple_of(8);
                    }
                } else if n > 0 {
                    let f = places[from.index()].0;
                    self.touch(from, f, n as usize, false);
                    self.copy_bytes(f, data + len * n, n as usize);
                }
                self.store(at + 8, 8, len + 1);
            }
            Inst::SeqPop { carrier, to } => {
                let (at, data, len, cap, edge, n) = self.seq_carrier(b, places, carrier);
                assert!(len > 0, "pop from an empty carrier");
                let new_len = len - 1;
                self.store(at + 8, 8, new_len);
                if let FieldTy::Columns(row) = &edge {
                    let t = places[to.index()].0;
                    let mut base = data;
                    for (field_off, stride) in self.column_parts(row) {
                        if stride > 0 {
                            self.touch(to, t + field_off, stride as usize, true);
                            self.copy_bytes(
                                base + new_len * stride,
                                t + field_off,
                                stride as usize,
                            );
                        }
                        base += (cap * stride).next_multiple_of(8);
                    }
                } else if n > 0 {
                    let t = places[to.index()].0;
                    self.touch(to, t, n as usize, true);
                    self.copy_bytes(data + new_len * n, t, n as usize);
                }
            }
            Inst::Exchange { a, b: other } => {
                let n = self.place_size(b.addresses[a.index()].ty) as usize;
                let (pa, pb) = (places[a.index()].0, places[other.index()].0);
                if n == 0 {
                    return;
                }
                self.touch(a, pa, n, true);
                self.touch(other, pb, n, true);
                let (block, offset) = split(pa);
                assert!(self.mem[block].live, "use of a freed block");
                let saved = self.mem[block].bytes[offset..offset + n].to_vec();
                self.copy_bytes(pb, pa, n);
                self.put(pb, &saved);
            }
            _ => unreachable!("not a closed instruction"),
        }
    }

    pub(super) fn truncate(
        &mut self,
        b: &Body,
        vals: &[u64],
        places: &[(u64, At)],
        carrier: AddressId,
        to: ValueId,
    ) -> Cut {
        let (at, data, len, cap, edge, stride) = self.seq_carrier(b, places, carrier);
        let to = vals[to.index()];
        assert!(to <= len, "truncate past the carrier's length");
        self.store(at + 8, 8, to);
        let entry = match &edge {
            FieldTy::Map(k, v) => Some(map_entry(&self.m.types, &self.recipes, k, v)),
            _ => None,
        };
        let columns = match &edge {
            FieldTy::Columns(row) => {
                let mut cols = Vec::new();
                let mut base = data;
                for (col, col_stride) in
                    hirsel_core_layout::column_strides(&self.m.types, &self.recipes, row)
                {
                    cols.push((col, base, col_stride));
                    base += (cap * col_stride).next_multiple_of(8);
                }
                cols
            }
            _ => Vec::new(),
        };
        Cut {
            edge,
            entry,
            columns,
            base: data,
            stride,
            from: to,
            to: len,
        }
    }

    pub(super) fn entry_field(&self, idx: usize, f: u32, entry: u64) -> (u64, At) {
        let FieldTy::Map(ref k, ref v) = self.carriers[idx] else {
            unreachable!("MapEntry carrier is Map")
        };
        let me = map_entry(&self.m.types, &self.recipes, k, v);
        assert!(
            f == 0 || self.load(entry + me.meta, 8) != 0,
            "reach into a vacant map entry"
        );
        match f {
            0 => (entry + me.meta, At::Other),
            1 => (entry + me.key, self.at_field(k)),
            2 => (entry + me.value, self.at_field(v)),
            _ => panic!("map entry has only fields 0, 1, and 2"),
        }
    }
}
