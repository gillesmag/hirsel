use super::sink::Cast as LlvmCast;
use super::*;

pub(super) fn vector_type(lanes: u64, bits: u32) -> Type {
    Type::Vector(lanes as u32, Box::new(Type::Int(bits)))
}

pub(super) fn static_vectors(body: &Body) -> Box<[(ValueId, StaticId)]> {
    let pointers = body
        .insts
        .iter()
        .filter_map(|i| match *i {
            Inst::ReadStatic { result, data } => Some((result, data)),
            _ => None,
        })
        .collect::<std::collections::HashMap<_, _>>();
    body.insts
        .iter()
        .filter_map(|i| match *i {
            Inst::Simd {
                result,
                op: SimdOp::From,
                first,
                ..
            } => pointers.get(&first).copied().map(|data| (result, data)),
            _ => None,
        })
        .collect()
}

/// SEM-11 integer packets and the dispatch of every `Simd` instruction, over
/// [`FloatPackets`]. A target supplies the packet load and the swizzle.
pub(super) trait Packets: FloatPackets {
    /// The packet of `bytes` bytes at pointer value `first` (From, Lanes).
    fn packet_load(&mut self, first: ValueId, packet: &Type, bytes: u64) -> Value;
    /// `table`'s bytes selected by each byte of `indices`; an index past the
    /// table selects zero.
    fn swizzle(
        &mut self,
        table: Vector,
        output: Vector,
        bytes: &Value,
        indices: &Value,
        index_value: ValueId,
    ) -> Value;

    /// `Bitmask`: lane `i`'s top bit as bit `i` of a `u64`.
    fn bitmask(&mut self, packet: &Type, a: &Value, count: u64) -> Value {
        let top = self.cmp(Predicate::Slt, packet, a, &Value::Zero);
        let compact = Type::Int(count as u32);
        let mask = self.cast(LlvmCast::Bitcast, &vector_type(count, 1), &top, &compact);
        self.zext(&compact, &mask, &Type::I64)
    }

    fn simd(
        &mut self,
        result: ValueId,
        op: SimdOp,
        first: ValueId,
        second: Option<ValueId>,
        fail: Option<BlockId>,
    ) -> Result<()> {
        use SimdOp::*;

        let first_ty = self.vty(first);
        let result_ty = self.vty(result);
        let shape = match (result_ty, first_ty) {
            (Ty::Vector(v), _) | (_, Ty::Vector(v)) => v,
            _ => unreachable!("CoreIR SIMD admission requires a vector input or result"),
        };
        let float_shape = [first_ty, result_ty].into_iter().find_map(|t| match t {
            Ty::Vector(v) if !v.is_integer() => Some(v),
            _ => None,
        });
        let packet = ty(Ty::Vector(shape));
        let lane_ty = ty(Ty::Scalar(shape.lane()));
        let count = shape.lanes();
        let value = match op {
            From | Lanes => self.packet_load(first, &packet, shape.size()),
            Splat => {
                let a = self.numeric(first);
                self.splat(&packet, &lane_ty, count, &a)
            }
            _ if let Some(float) = float_shape => self.float_simd(op, float, first, second, result),
            _ => return self.integer_simd(result, op, first, second, fail, shape),
        };
        self.put(result, &value);
        Ok(())
    }

    fn integer_simd(
        &mut self,
        result: ValueId,
        op: SimdOp,
        first: ValueId,
        second: Option<ValueId>,
        fail: Option<BlockId>,
        shape: Vector,
    ) -> Result<()> {
        use SimdOp::*;

        let first_ty = self.vty(first);
        let ty = ty(Ty::Vector(shape));
        let (signed, bits) = Ty::Scalar(shape.lane()).int().unwrap();
        let lane_ty = Type::Int(bits);
        let count = shape.lanes();
        let a = self.numeric(first);
        let b = second.map(|v| self.numeric(v));
        let value = match op {
            Cast => {
                let from = super::ty(first_ty);
                if from == ty {
                    a
                } else {
                    self.cast(LlvmCast::Bitcast, &from, &a, &ty)
                }
            }
            Swizzle => {
                let Ty::Vector(table) = first_ty else {
                    unreachable!("CoreIR swizzle admission requires a vector table")
                };
                self.swizzle(table, shape, &a, &b.unwrap(), second.unwrap())
            }
            Eq | Lt => {
                let predicate = match op {
                    Eq => Predicate::Eq,
                    Lt if signed => Predicate::Slt,
                    Lt => Predicate::Ult,
                    _ => {
                        unreachable!("the enclosing comparison arm selected equality or less-than")
                    }
                };
                let mask = self.cmp(predicate, &ty, &a, &b.unwrap());
                self.cast(LlvmCast::SExt, &vector_type(count, 1), &mask, &ty)
            }
            WrappingAdd | WrappingSub | WrappingMul | BitAnd | BitOr | BitXor => {
                let binary = match op {
                    WrappingAdd => Binary::Add,
                    WrappingSub => Binary::Sub,
                    WrappingMul => Binary::Mul,
                    BitAnd => Binary::And,
                    BitOr => Binary::Or,
                    BitXor => Binary::Xor,
                    _ => unreachable!(
                        "the enclosing arm selected wrapping arithmetic or bitwise operations"
                    ),
                };
                self.bin(binary, &ty, &a, &b.unwrap())
            }
            // pmulhw: the high 16 bits of each exact 32-bit product.
            MulhiI16 => {
                let wide = vector_type(count, 32);
                let a = self.cast(LlvmCast::SExt, &ty, &a, &wide);
                let b = self.cast(LlvmCast::SExt, &ty, &b.unwrap(), &wide);
                let product = self.bin(Binary::Mul, &wide, &a, &b);
                let sixteen = self.splat(&wide, &Type::Int(32), count, &int(16));
                let high = self.bin(Binary::AShr, &wide, &product, &sixteen);
                self.cast(LlvmCast::Trunc, &wide, &high, &ty)
            }
            // pmaddwd: exact 32-bit products, then adjacent pairs summed modulo 2^32.
            MaddI16 => {
                let Ty::Vector(from) = first_ty else {
                    unreachable!("MaddI16's admitted signature takes vector inputs")
                };
                let pairs = from.lanes();
                let narrow = vector_type(pairs, 16);
                let wide = vector_type(pairs, 32);
                let a = self.cast(LlvmCast::SExt, &narrow, &a, &wide);
                let b = self.cast(LlvmCast::SExt, &narrow, &b.unwrap(), &wide);
                let product = self.bin(Binary::Mul, &wide, &a, &b);
                let even: Vec<i32> = (0..count as i32).map(|i| 2 * i).collect();
                let odd: Vec<i32> = (0..count as i32).map(|i| 2 * i + 1).collect();
                let even = self.emit(Operation::Shuffle(&wide, &product, &Value::Poison, &even));
                let odd = self.emit(Operation::Shuffle(&wide, &product, &Value::Poison, &odd));
                self.bin(Binary::Add, &ty, &even, &odd)
            }
            // packss/packus: a's lanes then b's, each clamped to the result lane's range.
            PackSaturating => {
                let Ty::Vector(from) = first_ty else {
                    unreachable!("saturating packing's admitted signature takes vector inputs")
                };
                let in_bits = from.lane().size() as u32 * 8;
                let half = vector_type(from.lanes(), in_bits);
                let wide = vector_type(count, in_bits);
                let concatenate: Vec<i32> = (0..count as i32).collect();
                let both = self.emit(Operation::Shuffle(&half, &a, &b.unwrap(), &concatenate));
                let (min, max) = if signed {
                    (-(1_i64 << (bits - 1)), (1_i64 << (bits - 1)) - 1)
                } else {
                    (0, (1_i64 << bits) - 1)
                };
                let in_lane = Type::Int(in_bits);
                let min = self.splat(&wide, &in_lane, count, &int(min));
                let max = self.splat(&wide, &in_lane, count, &int(max));
                let low = self.intrinsic(
                    &format!("llvm.smax.v{count}i{in_bits}"),
                    wide.clone(),
                    &[arg(wide.clone(), both), arg(wide.clone(), min)],
                );
                let clamped = self.intrinsic(
                    &format!("llvm.smin.v{count}i{in_bits}"),
                    wide.clone(),
                    &[arg(wide.clone(), low), arg(wide.clone(), max)],
                );
                self.cast(LlvmCast::Trunc, &wide, &clamped, &ty)
            }
            BitNot => {
                let all = self.splat(&ty, &lane_ty, count, &int(-1));
                self.bin(Binary::Xor, &ty, &a, &all)
            }
            Shl | Shr => {
                let b = b.unwrap();
                let bad = self.cmp(Predicate::Uge, &lane_ty, &b, &int(bits));
                self.fail_if(&bad, fail, 0)?;
                let count_v = self.splat(&ty, &lane_ty, count, &b);
                let op = match op {
                    Shl => Binary::Shl,
                    Shr if signed => Binary::AShr,
                    Shr => Binary::LShr,
                    _ => unreachable!("the enclosing arm selected left or right shift"),
                };
                self.bin(op, &ty, &a, &count_v)
            }
            SaturatingAdd | SaturatingSub => {
                let sign = if signed { "s" } else { "u" };
                let op = if op == SaturatingAdd { "add" } else { "sub" };
                self.intrinsic(
                    &format!("llvm.{sign}{op}.sat.v{count}i{bits}"),
                    ty.clone(),
                    &[arg(ty.clone(), a), arg(ty, b.unwrap())],
                )
            }
            Any => {
                let max = self.intrinsic(
                    &format!("llvm.vector.reduce.umax.v{count}i{bits}"),
                    lane_ty.clone(),
                    &[arg(ty, a)],
                );
                let any = self.cmp(Predicate::Ne, &lane_ty, &max, &int(0));
                self.zext(&Type::I1, &any, &Type::I8)
            }
            Bitmask => self.bitmask(&ty, &a, count),
            _ => unreachable!("verified integer SIMD operation {op:?}"),
        };
        self.put(result, &value);
        Ok(())
    }
}

impl Packets for FunctionEmitter<'_> {
    fn packet_load(&mut self, first: ValueId, packet: &Type, bytes: u64) -> Value {
        let a = self.numeric(first);
        let memory = self.lane_load_memory(first, bytes);
        self.load_with(packet, &a, &memory)
    }

    fn swizzle(
        &mut self,
        table: Vector,
        output: Vector,
        bytes: &Value,
        indices: &Value,
        index_value: ValueId,
    ) -> Value {
        let table_ty = ty(Ty::Vector(table));
        let static_indices = self
            .static_vectors
            .as_deref()
            .and_then(|vectors| vectors.iter().find(|&&(value, _)| value == index_value));
        if let Some(&(_, data)) = static_indices {
            let (_, data) =
                self.module.statics[data.index()].native(&self.module.types, self.recipes);
            // The second operand is zeros. Out-of-range indices select its lane 0.
            let mask: Vec<_> = data
                .iter()
                .map(|&i| i32::from(i).min(table.lanes() as i32))
                .collect();
            return self.emit(Operation::Shuffle(&table_ty, bytes, &Value::Zero, &mask));
        }
        if output.lanes() == 32 && self.level.is_some_and(|level| level.number >= 3) {
            let wide = vector_type(32, 8);
            let broadcast = std::array::from_fn::<_, 32, _>(|lane| (lane % 16) as i32);
            let low = self.emit(Operation::Shuffle(
                &table_ty,
                bytes,
                &Value::Poison,
                &broadcast,
            ));
            let high = (table.lanes() == 32).then(|| {
                let broadcast = broadcast.map(|lane| lane + 16);
                self.emit(Operation::Shuffle(
                    &table_ty,
                    bytes,
                    &Value::Poison,
                    &broadcast,
                ))
            });
            return self.swizzle_pshufb(&wide, 32, &low, high.as_ref(), indices);
        }
        const LOW: [i32; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        const HIGH: [i32; 16] = [
            16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
        ];
        let half = vector_type(16, 8);
        let (low, high) = if table.lanes() == 16 {
            (bytes.clone(), None)
        } else {
            (
                self.emit(Operation::Shuffle(&table_ty, bytes, &Value::Poison, &LOW)),
                Some(self.emit(Operation::Shuffle(&table_ty, bytes, &Value::Poison, &HIGH))),
            )
        };
        if output.lanes() == 16 {
            return self.swizzle_half(&half, &low, high.as_ref(), indices);
        }
        let wide = vector_type(32, 8);
        let il = self.emit(Operation::Shuffle(&wide, indices, &Value::Poison, &LOW));
        let ih = self.emit(Operation::Shuffle(&wide, indices, &Value::Poison, &HIGH));
        let lo = self.swizzle_half(&half, &low, high.as_ref(), &il);
        let hi = self.swizzle_half(&half, &low, high.as_ref(), &ih);
        let concatenate = std::array::from_fn::<_, 32, _>(|i| i as i32);
        self.emit(Operation::Shuffle(&half, &lo, &hi, &concatenate))
    }
}

impl FunctionEmitter<'_> {
    fn lane_load_memory(&self, first: ValueId, bytes: u64) -> Memory {
        use storage::PointerOrigin;

        let origin = self.pointer_origins.get(first.index()).copied().flatten();
        let address = match origin {
            Some(PointerOrigin::Address(address)) => Some(address),
            _ => None,
        };
        // Scopes describe whole scalar buffers. For an Inline source, its
        // physical scalar array must cover the load. A static byte array is
        // immutable and covers the load when it holds at least this width.
        let data = address.is_some_and(|a| self.scalar_buffer(a))
            || self
                .inline_scalar_extent(AddressBase::Value(first))
                .is_some_and(|n| bytes <= n)
            || matches!(origin, Some(PointerOrigin::Static(id))
                if matches!(&self.module.statics[id.index()], Static::Bytes { bytes: data, .. }
                    if bytes <= data.len() as u64));
        Memory {
            align: 1,
            tbaa: data.then_some(alias::DATA_ACCESS),
            scopes: address
                .filter(|_| data)
                .and_then(|a| self.access_facts(&[a])),
            ..Memory::default()
        }
    }

    fn swizzle_half(
        &mut self,
        ty: &Type,
        low: &Value,
        high: Option<&Value>,
        indices: &Value,
    ) -> Value {
        match self.abi.target.arch() {
            hirsel_core_layout::Arch::X86_64 => self.swizzle_pshufb(ty, 16, low, high, indices),
            hirsel_core_layout::Arch::Aarch64 => self.neon_table(ty, low, high, indices),
        }
    }

    fn neon_table(
        &mut self,
        ty: &Type,
        low: &Value,
        high: Option<&Value>,
        indices: &Value,
    ) -> Value {
        let mut args = vec![arg(ty.clone(), low.clone())];
        if let Some(high) = high {
            args.push(arg(ty.clone(), high.clone()));
        }
        args.push(arg(ty.clone(), indices.clone()));
        let name = if high.is_some() {
            "llvm.aarch64.neon.tbl2.v16i8"
        } else {
            "llvm.aarch64.neon.tbl1.v16i8"
        };
        self.intrinsic(name, ty.clone(), &args)
    }

    fn swizzle_pshufb(
        &mut self,
        ty: &Type,
        width: u64,
        low: &Value,
        high: Option<&Value>,
        indices: &Value,
    ) -> Value {
        let shuffle = if width == 32 {
            "llvm.x86.avx2.pshuf.b"
        } else {
            "llvm.x86.ssse3.pshuf.b.128"
        };
        let Some(high) = high else {
            // 0..15 retains its low nibble. Every larger byte saturates into
            // 0x80..0xff, whose top bit makes PSHUFB zero that lane.
            let clamp = self.splat(ty, &Type::I8, width, &int(0x70));
            let indices = self.intrinsic(
                &format!("llvm.uadd.sat.v{width}i8"),
                ty.clone(),
                &[arg(ty.clone(), indices.clone()), arg(ty.clone(), clamp)],
            );
            return self.intrinsic(
                shuffle,
                ty.clone(),
                &[arg(ty.clone(), low.clone()), arg(ty.clone(), indices)],
            );
        };
        let nibble = self.splat(ty, &Type::I8, width, &int(15));
        let within = self.bin(Binary::And, ty, indices, &nibble);
        let lo = self.intrinsic(
            shuffle,
            ty.clone(),
            &[
                arg(ty.clone(), low.clone()),
                arg(ty.clone(), within.clone()),
            ],
        );
        let hi = self.intrinsic(
            shuffle,
            ty.clone(),
            &[arg(ty.clone(), high.clone()), arg(ty.clone(), within)],
        );
        let upper = self.cmp(Predicate::Ugt, ty, indices, &nibble);
        let mask = vector_type(width, 1);
        let selected = self.emit(Operation::VectorSelect(ty, &mask, &upper, &hi, &lo));
        let limit = self.splat(ty, &Type::I8, width, &int(32));
        let valid = self.cmp(Predicate::Ult, ty, indices, &limit);
        self.emit(Operation::VectorSelect(
            ty,
            &mask,
            &valid,
            &selected,
            &Value::Zero,
        ))
    }

    pub(super) fn put_lanes(&mut self, to: AddressId, vector: ValueId, count: ValueId) {
        let vector_ty = self.vty(vector);
        let ty = ty(vector_ty);
        let width = size(vector_ty);
        let constant = self.constants[count.index()];
        if constant == Some(0) {
            return;
        }
        let dest = self.address(to);
        let vector = self.numeric(vector);
        let count = self.numeric(count);
        // PutLanes reaches only the checked or reserved range in a scalar
        // buffer. Its prefix copy reads a fresh private LLVM stack temporary.
        let data = self.facts && self.scalar_buffer(to);
        let memory = Memory {
            align: 1,
            scopes: data.then(|| self.access_facts(&[to])).flatten(),
            tbaa: data.then_some(alias::DATA_ACCESS),
            ..Memory::default()
        };
        if let Some(constant) = constant {
            if constant == width {
                self.store_with(&ty, &vector, &dest, &memory);
            } else {
                self.put_lanes_prefix(&ty, &vector, &dest, count, &memory);
            }
            return;
        }
        let full = self.cmp(Predicate::Eq, &Type::I64, &count, &int(width));
        let id = self.counter();
        let wide = Label::new("put_lanes_full", id);
        let prefix = Label::new("put_lanes_prefix", id);
        let done = Label::new("put_lanes_done", id);
        self.cond(&full, wide, prefix);
        self.block(wide);
        self.store_with(&ty, &vector, &dest, &memory);
        self.br(done);
        self.block(prefix);
        self.put_lanes_prefix(&ty, &vector, &dest, count, &memory);
        self.br(done);
        self.block(done);
    }

    fn put_lanes_prefix(
        &mut self,
        ty: &Type,
        vector: &Value,
        dest: &Value,
        count: Value,
        memory: &Memory,
    ) {
        let scratch = self.temp(ty.clone());
        self.store(ty, vector, &scratch, 8);
        self.intrinsic_void_with_attrs(
            "llvm.memcpy.p0.p0.i64",
            &super::abi::memcpy(dest, &scratch, count),
            &CallAttrs {
                scopes: memory.scopes.clone(),
                tbaa: memory.tbaa,
                ..CallAttrs::default()
            },
        );
    }
}
