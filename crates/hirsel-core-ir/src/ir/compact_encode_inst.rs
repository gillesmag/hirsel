use super::*;

impl FastVec<'_> {
    #[inline(always)]
    pub(super) fn inst(&mut self, inst: &Inst) {
        self.ensure(48);
        match inst {
            Inst::Const { result, bits } => {
                self.u8_u(0);
                self.var_u32_u(result.0);
                self.var_u64_u(*bits);
            }
            Inst::ReadStatic { result, data } => {
                self.u8_u(1);
                self.var_u32_u(result.0);
                self.var_u32_u(data.0);
            }
            Inst::FunctionRef { result, function } => {
                self.u8_u(2);
                self.var_u32_u(result.0);
                self.var_u32_u(function.0);
            }
            Inst::DescriptorRef {
                result,
                function,
                identity,
                spawn,
            } => {
                self.u8_u(3);
                self.var_u32_u(result.0);
                self.var_u32_u(function.0);
                self.var_u32_u(identity.0);
                match spawn {
                    None => self.u8_u(0),
                    Some(s) => {
                        self.u8_u(1);
                        self.var_u32_u(s.x.0);
                        self.var_u32_u(s.r.0);
                    }
                }
            }
            Inst::Unary {
                result,
                op,
                operand,
                fail,
            } => {
                self.u8_u(4);
                self.var_u32_u(result.0);
                self.u8_u(*op as u8);
                self.var_u32_u(operand.0);
                self.opt_u32_u(fail.map(|b| b.0));
            }
            Inst::Binary {
                result,
                op,
                left,
                right,
                fail,
            } => {
                self.u8_u(5);
                self.var_u32_u(result.0);
                self.u8_u(*op as u8);
                self.var_u32_u(left.0);
                self.var_u32_u(right.0);
                self.opt_u32_u(fail.map(|b| b.0));
            }
            Inst::Compare {
                result,
                op,
                left,
                right,
            } => {
                self.u8_u(6);
                self.var_u32_u(result.0);
                self.u8_u(*op as u8);
                self.var_u32_u(left.0);
                self.var_u32_u(right.0);
            }
            Inst::Convert {
                result,
                flag,
                operand,
                mode,
            } => {
                self.u8_u(7);
                self.var_u32_u(result.0);
                self.opt_u32_u(flag.map(|v| v.0));
                self.var_u32_u(operand.0);
                self.u8_u(*mode as u8);
            }
            Inst::IntArith {
                result,
                flag,
                op,
                mode,
                left,
                right,
            } => {
                self.u8_u(8);
                self.var_u32_u(result.0);
                self.opt_u32_u(flag.map(|v| v.0));
                self.u8_u(*op as u8);
                self.u8_u(*mode as u8);
                self.var_u32_u(left.0);
                self.var_u32_u(right.0);
            }
            Inst::MulAdd {
                result,
                left,
                right,
                addend,
            } => {
                self.u8_u(9);
                self.var_u32_u(result.0);
                self.var_u32_u(left.0);
                self.var_u32_u(right.0);
                self.var_u32_u(addend.0);
            }
            Inst::ScalarUnary {
                result,
                op,
                operand,
            } => {
                self.u8_u(10);
                self.var_u32_u(result.0);
                self.u8_u(*op as u8);
                self.var_u32_u(operand.0);
            }
            Inst::Address { address, fail } => {
                self.u8_u(11);
                self.var_u32_u(address.0);
                self.opt_u32_u(fail.map(|b| b.0));
            }
            Inst::Read {
                result,
                address,
                mode,
            } => {
                self.u8_u(12);
                self.var_u32_u(result.0);
                self.var_u32_u(address.0);
                self.u8_u(*mode as u8);
            }
            Inst::Store { address, value } => {
                self.u8_u(13);
                self.var_u32_u(address.0);
                self.var_u32_u(value.0);
            }
            Inst::StorageLive { slot } => {
                self.u8_u(14);
                self.var_u32_u(slot.0);
            }
            Inst::StorageDead { slot } => {
                self.u8_u(15);
                self.var_u32_u(slot.0);
            }
            Inst::UpdateMask {
                result,
                mask,
                field,
                initialized,
            } => {
                self.u8_u(16);
                self.var_u32_u(result.0);
                self.var_u32_u(mask.0);
                self.var_u32_u(*field);
                self.bool_u(*initialized);
            }
            Inst::Call { call } => {
                self.u8_u(17);
                self.var_u32_u(call.0);
            }
            Inst::Pointer { result, address } => {
                self.u8_u(18);
                self.var_u32_u(result.0);
                self.var_u32_u(address.0);
            }
            Inst::Alloc {
                result,
                available,
                region_entry,
                kind,
                place,
                charge,
                overflow,
                size,
                align,
            } => {
                self.u8_u(19);
                self.var_u32_u(result.0);
                self.var_u32_u(available.0);
                self.opt_u32_u(region_entry.map(|v| v.0));
                match kind {
                    AllocKind::Own { edge } => {
                        self.u8_u(0);
                        self.field_ty(edge);
                    }
                    AllocKind::Environment { ty } => {
                        self.u8_u(1);
                        self.var_u32_u(ty.0);
                    }
                    AllocKind::Region => self.u8_u(2),
                    AllocKind::Resource { grant, ty } => {
                        self.u8_u(3);
                        self.var_u64_u(*grant);
                        self.var_u32_u(ty.0);
                    }
                }
                self.ensure(36);
                match *place {
                    AllocPlace::Current => self.u8_u(0),
                    AllocPlace::Like(v) => {
                        self.u8_u(1);
                        self.var_u32_u(v.0);
                    }
                    AllocPlace::Region(v) => {
                        self.u8_u(2);
                        self.var_u32_u(v.0);
                    }
                    AllocPlace::LentFrame(v) => {
                        self.u8_u(3);
                        self.var_u32_u(v.0);
                    }
                    AllocPlace::ByteHead => self.u8_u(4),
                    AllocPlace::ByteTail(v) => {
                        self.u8_u(5);
                        self.var_u32_u(v.0);
                    }
                    AllocPlace::FileBuffer => self.u8_u(6),
                    AllocPlace::FilePartner(v) => {
                        self.u8_u(7);
                        self.var_u32_u(v.0);
                    }
                    AllocPlace::ConstantCharge => self.u8_u(8),
                }
                self.var_u32_u(charge.0);
                self.opt_u32_u(overflow.map(|v| v.0));
                match *size {
                    AllocSize::Bytes(v) => {
                        self.u8_u(0);
                        self.var_u32_u(v.0);
                    }
                    AllocSize::Capacity(v) => {
                        self.u8_u(1);
                        self.var_u32_u(v.0);
                    }
                }
                self.var_u64_u(*align);
            }
            Inst::Free { block, charge } => {
                self.u8_u(20);
                self.var_u32_u(block.0);
                self.var_u32_u(charge.0);
            }
            Inst::FrameAdmit {
                storage,
                admitted,
                available,
                charge,
                overflow,
                replace,
            } => {
                self.u8_u(21);
                self.var_u32_u(storage.0);
                self.var_u32_u(admitted.0);
                self.var_u32_u(available.0);
                self.var_u32_u(charge.0);
                self.opt_u32_u(overflow.map(|v| v.0));
                self.bool_u(*replace);
            }
            Inst::FrameActive { storage, result } => {
                self.u8_u(22);
                self.var_u32_u(storage.0);
                self.var_u32_u(result.0);
            }
            Inst::FrameRefund { storage } => {
                self.u8_u(23);
                self.var_u32_u(storage.0);
            }
            Inst::Copy { to, from, bytes } => {
                self.u8_u(24);
                self.var_u32_u(to.0);
                self.var_u32_u(from.0);
                self.var_u32_u(bytes.0);
            }
            Inst::Grow {
                result,
                available,
                carrier,
                charge,
                overflow,
                align,
                capacity,
                moved,
                refund,
            } => {
                self.ensure(64);
                self.u8_u(25);
                self.var_u32_u(result.0);
                self.var_u32_u(available.0);
                self.var_u32_u(carrier.0);
                self.var_u32_u(charge.0);
                self.opt_u32_u(overflow.map(|v| v.0));
                self.var_u64_u(*align);
                self.var_u32_u(capacity.0);
                self.var_u32_u(moved.0);
                self.var_u32_u(refund.0);
            }
            Inst::Case { result, address } => {
                self.u8_u(26);
                self.var_u32_u(result.0);
                self.var_u32_u(address.0);
            }
            Inst::SetCase { address, case } => {
                self.u8_u(27);
                self.var_u32_u(address.0);
                self.var_u32_u(*case);
            }
            Inst::RegionOpen { result } => {
                self.u8_u(28);
                self.var_u32_u(result.0);
            }
            Inst::RegionClose { region } => {
                self.u8_u(29);
                self.var_u32_u(region.0);
            }
            Inst::Trim {
                block,
                region,
                entry,
                previous,
                charge,
            } => {
                self.u8_u(30);
                self.var_u32_u(block.0);
                self.var_u32_u(region.0);
                self.var_u32_u(entry.0);
                self.var_u32_u(previous.0);
                self.var_u32_u(charge.0);
            }
            Inst::LimitEnter {
                admitted,
                available,
                bytes,
            } => {
                self.u8_u(31);
                self.var_u32_u(admitted.0);
                self.var_u32_u(available.0);
                self.var_u32_u(bytes.0);
            }
            Inst::LimitExit => self.u8_u(32),
            Inst::Drop { address, ty, fail } => {
                self.u8_u(33);
                self.var_u32_u(address.0);
                self.var_u32_u(ty.0);
                self.opt_u32_u(fail.map(|b| b.0));
            }
            Inst::Share { node, kind } => {
                self.u8_u(34);
                self.var_u32_u(node.0);
                self.u8_u(*kind as u8);
            }
            Inst::Release { node, kind, ty } => {
                self.u8_u(35);
                self.var_u32_u(node.0);
                self.u8_u(*kind as u8);
                self.var_u32_u(ty.0);
            }
            Inst::TryUnwrap { result, node, kind } => {
                self.u8_u(36);
                self.var_u32_u(result.0);
                self.var_u32_u(node.0);
                self.u8_u(*kind as u8);
            }
            Inst::Mark {
                address,
                count,
                live,
                ty,
            } => {
                self.u8_u(37);
                self.var_u32_u(address.0);
                self.var_u32_u(count.0);
                self.bool_u(*live);
                self.place_ty_u(*ty);
            }
            Inst::Unmark {
                address,
                count,
                live,
                ty,
            } => {
                self.u8_u(38);
                self.var_u32_u(address.0);
                self.var_u32_u(count.0);
                self.bool_u(*live);
                self.place_ty_u(*ty);
            }
            Inst::Step { fail } => {
                self.u8_u(39);
                self.opt_u32_u(fail.map(|b| b.0));
            }
            Inst::PromoteFrame { carrier } => {
                self.u8_u(40);
                self.var_u32_u(carrier.0);
            }
            Inst::LayoutConst { result, query } => {
                self.u8_u(41);
                self.var_u32_u(result.0);
                match query {
                    LayoutQuery::FieldSize(ft) => {
                        self.u8_u(0);
                        self.field_ty(ft);
                    }
                    LayoutQuery::HeldSize(ty) => {
                        self.u8_u(1);
                        self.var_u32_u(ty.0);
                    }
                    LayoutQuery::BlockSize { ty, prefix } => {
                        self.u8_u(2);
                        self.var_u32_u(ty.0);
                        self.var_u64_u(*prefix);
                    }
                    LayoutQuery::FrameCapacity(ft) => {
                        self.u8_u(3);
                        self.field_ty(ft);
                    }
                    LayoutQuery::Target => self.u8_u(4),
                }
            }
            Inst::CompactWidth { result, word, ty } => {
                self.u8_u(42);
                self.var_u32_u(result.0);
                self.var_u32_u(word.0);
                self.var_u32_u(ty.0);
            }
            Inst::Simd {
                result,
                op,
                first,
                second,
                fail,
            } => {
                self.u8_u(43);
                self.var_u32_u(result.0);
                self.u8_u(*op as u8);
                self.var_u32_u(first.0);
                self.opt_u32_u(second.map(|v| v.0));
                self.opt_u32_u(fail.map(|b| b.0));
            }
            Inst::SimdTernary {
                result,
                op,
                left,
                right,
                third,
            } => {
                self.u8_u(44);
                self.var_u32_u(result.0);
                self.u8_u(*op as u8);
                self.var_u32_u(left.0);
                self.var_u32_u(right.0);
                self.var_u32_u(third.0);
            }
            Inst::SimdShuffle {
                result,
                left,
                right,
                lanes,
            } => {
                self.u8_u(45);
                self.var_u32_u(result.0);
                self.var_u32_u(left.0);
                self.var_u32_u(right.0);
                match lanes {
                    LaneMap::Two(a) => {
                        self.u8_u(0);
                        for &b in a {
                            self.u8_u(b);
                        }
                    }
                    LaneMap::Four(a) => {
                        self.u8_u(1);
                        for &b in a {
                            self.u8_u(b);
                        }
                    }
                    LaneMap::Eight(a) => {
                        self.u8_u(2);
                        for &b in a {
                            self.u8_u(b);
                        }
                    }
                }
            }
            Inst::SimdExtract {
                result,
                operand,
                index,
            } => {
                self.u8_u(46);
                self.var_u32_u(result.0);
                self.var_u32_u(operand.0);
                self.u8_u(*index);
            }
            Inst::PutLanes { to, vector, count } => {
                self.u8_u(47);
                self.var_u32_u(to.0);
                self.var_u32_u(vector.0);
                self.var_u32_u(count.0);
            }
            Inst::BuiltinUse { definition } => {
                self.u8_u(48);
                self.def_path(definition);
            }
            Inst::LoopIteration => self.u8_u(49),
            Inst::Move { to, from, bytes } => {
                self.u8_u(50);
                self.var_u32_u(to.0);
                self.var_u32_u(from.0);
                self.var_u32_u(bytes.0);
            }
            Inst::Prefetch { data, offset } => {
                self.u8_u(51);
                self.var_u32_u(data.0);
                self.var_u32_u(offset.0);
            }
            Inst::StackCheck { fail } => {
                self.u8_u(52);
                self.opt_u32_u(fail.map(|b| b.0));
            }
            Inst::Closure { to, code, env } => {
                self.u8_u(53);
                self.var_u32_u(to.0);
                self.var_u32_u(code.0);
                self.var_u32_u(env.0);
            }
            Inst::Carrier { to, kind } => {
                self.u8_u(54);
                self.var_u32_u(to.0);
                match *kind {
                    CarrierKind::Empty => self.u8_u(0),
                    CarrierKind::Block {
                        block,
                        len,
                        capacity,
                    } => {
                        self.u8_u(1);
                        self.var_u32_u(block.0);
                        self.var_u32_u(len.0);
                        self.var_u32_u(capacity.0);
                    }
                    CarrierKind::Slice { from, lo, hi } => {
                        self.u8_u(2);
                        self.var_u32_u(from.0);
                        self.var_u32_u(lo.0);
                        self.var_u32_u(hi.0);
                    }
                    CarrierKind::Column { from, field } => {
                        self.u8_u(3);
                        self.var_u32_u(from.0);
                        self.var_u32_u(field);
                    }
                    CarrierKind::Static { data, len } => {
                        self.u8_u(4);
                        self.var_u32_u(data.0);
                        self.var_u64_u(len);
                    }
                    CarrierKind::StaticComputed { data } => {
                        self.u8_u(5);
                        self.var_u32_u(data.0);
                    }
                    CarrierKind::DescriptorIdentity { descriptor } => {
                        self.u8_u(6);
                        self.var_u32_u(descriptor.0);
                    }
                    CarrierKind::DescriptorRevision { descriptor } => {
                        self.u8_u(7);
                        self.var_u32_u(descriptor.0);
                    }
                    CarrierKind::Frame {
                        storage,
                        len,
                        capacity,
                    } => {
                        self.u8_u(8);
                        self.var_u32_u(storage.0);
                        self.var_u32_u(len.0);
                        self.var_u32_u(capacity.0);
                    }
                }
            }
        }
    }
}
