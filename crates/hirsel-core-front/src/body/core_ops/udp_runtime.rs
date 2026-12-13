use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn runtime_udp(
        &mut self,
        op: HostOp,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64_ = Ty::Scalar(Scalar::U64);
        let key = if matches!(
            op,
            HostOp::UdpRecv | HostOp::UdpTryRecv | HostOp::UdpSend | HostOp::UdpLocalAddr
        ) {
            self.runtime_key(vals[0]?, n)
        } else {
            vals[0]?
        };
        let mut operands = vec![key];
        match op {
            HostOp::UdpOpen | HostOp::UdpBind | HostOp::UdpBindGroup => {
                if op == HostOp::UdpOpen {
                    operands.push(vals[1]?);
                } else {
                    let ty = self.p.fns[f].params[1].ty;
                    let (_, at) = self.runtime_place(ty, vals[1], n)?;
                    let (_, ip) = self.net_field(ty, at, 0, n)?;
                    operands.extend(self.net_ip(ip, n)?);
                    operands.push(self.net_read_field(ty, at, 1, n)?);
                }
                let ty = self.p.fns[f].params[2].ty;
                let opts_ptr = self.pack_udp_options(ty, vals[2], n)?;
                operands.push(opts_ptr);
                if op == HostOp::UdpBindGroup {
                    let ty = self.p.fns[f].params[4].ty;
                    let (_, steer) = self.runtime_place(ty, vals[4], n)?;
                    operands.extend([vals[3]?, self.net_case(steer, n), vals[5]?]);
                }
            }
            HostOp::UdpRecv | HostOp::UdpSend => {
                operands.extend([vals[1]?, vals[2]?]);
                operands.extend(self.net_until(self.p.fns[f].params[3].ty, vals[3]?, n)?);
            }
            HostOp::UdpTryRecv => operands.extend([vals[1]?, vals[2]?]),
            HostOp::UdpLocalAddr => {}
            _ => unreachable!("UDP lowering receives a UDP host operation"),
        }
        let args = operands.into_iter().map(Arg::Value).collect::<Vec<_>>();
        let values = self.runtime_outputs::<8>(RtOp::Host(op), &args, n)?;
        let [value, error, code, ..] = values;
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| match op {
                HostOp::UdpRecv | HostOp::UdpTryRecv | HostOp::UdpSend => {
                    cx.runtime_case_payload(to, 0, ty, Some(value), n);
                }
                _ => {
                    let Some(payload) =
                        cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                    else {
                        return;
                    };
                    match op {
                        HostOp::UdpOpen => cx.runtime_store(payload, &[], u64_, value, n),
                        HostOp::UdpBind => {
                            cx.runtime_store(payload, &[Step::Field(0)], u64_, value, n);
                            if let Some((addr_ty, addr)) = cx.net_field(ty, payload, 1, n) {
                                cx.net_store_address(addr, addr_ty, &values[4..], n);
                            }
                        }
                        HostOp::UdpBindGroup | HostOp::UdpLocalAddr => {
                            cx.net_store_address(payload, ty, &values[4..], n);
                        }
                        _ => unreachable!("the successful result decoder is reached only for the UDP operations handled here"),
                    }
                }
            },
            |cx, to, ty| {
                if let Some(payload) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_net_error(payload, ty, error, code, n);
                }
            },
        )
    }

    fn pack_udp_options(
        &mut self,
        opts_ty: TyId,
        opts_val: Option<ValueId>,
        n: NodeId,
    ) -> Option<ValueId> {
        let u32_ = Ty::Scalar(Scalar::U32);
        let u64_ = Ty::Scalar(Scalar::U64);
        let (_, at) = self.runtime_place(opts_ty, opts_val, n)?;
        let mut scalars = Vec::with_capacity(5);
        for field in 0..5 {
            let (_, address) = self.net_case_field(opts_ty, at, 0, field, n)?;
            scalars.push(self.read_bits(address, u32_, n));
        }
        let (stamps_ty, stamps_at) = self.net_case_field(opts_ty, at, 0, 5, n)?;
        let (stamps_flags, clock_word) = self.pack_option_udp_stamps(stamps_ty, stamps_at, n)?;
        let w0 = self.tcp_pack_u32_pair(scalars[0], scalars[1], n)?;
        let w1 = self.tcp_pack_u32_pair(scalars[2], scalars[3], n)?;
        let w2 = self.tcp_pack_u32_pair(scalars[4], stamps_flags, n)?;
        let (slot, ptr) = self.new_u64_tuple_slot(4, n)?;
        for (i, w) in [w0, w1, w2, clock_word].into_iter().enumerate() {
            self.runtime_store(slot, &[Step::Field(i as u32)], u64_, w, n);
        }
        Some(ptr)
    }

    fn pack_option_udp_stamps(
        &mut self,
        opt_ty: TyId,
        opt_at: AddressId,
        n: NodeId,
    ) -> Option<(ValueId, ValueId)> {
        let u32_ = Ty::Scalar(Scalar::U32);
        let u64_ = Ty::Scalar(Scalar::U64);
        let tag = self.net_case(opt_at, n);
        let is_none = self.runtime_compare(u32_, tag, 0, n)?;
        let none_blk = self.new_block(&[]);
        let some_blk = self.new_block(&[]);
        let join = self.new_block(&[u32_, u64_]);
        self.runtime_branch(is_none, none_blk, some_blk, n);

        self.start(none_blk);
        let z32 = self.konst(u32_, 0, n)?;
        let z64 = self.konst(u64_, 0, n)?;
        self.jump(join, &[z32, z64], n);

        self.start(some_blk);
        let stamps_ty = self.option_inner_ty(opt_ty)?;
        let stamps_at = self.runtime_field(
            opt_at,
            &[Step::CaseField { case: 1, field: 0 }],
            stamps_ty,
            n,
        )?;
        let clock_addr = self.address(
            AddressBase::Address(stamps_at),
            &[Step::Field(0)],
            PlaceTy::Value(u64_),
            n,
        );
        let clock_word = self.read_bits(clock_addr, u64_, n);
        let (_, dom_at) = self.net_field(stamps_ty, stamps_at, 1, n)?;
        let dom_tag = self.net_case(dom_at, n);
        let dom_u64 = self.tcp_convert(dom_tag, Scalar::U64, ConvertMode::Widen, n);
        let dom_bit = self.tcp_shift_left(dom_u64, 1, n)?;
        let (mask_ty, mask_at) = self.net_field(stamps_ty, stamps_at, 2, n)?;
        let mut flags = self.konst(u64_, 1, n)?;
        flags = self.tcp_bit_or(flags, dom_bit, n);
        for i in 0..5 {
            let bit_val = self.net_read_field(mask_ty, mask_at, i, n)?;
            let bit = self.tcp_bool_bit(bit_val, 1u64 << (8 + i), n)?;
            flags = self.tcp_bit_or(flags, bit, n);
        }
        let flags_u32 = self.tcp_convert(flags, Scalar::U32, ConvertMode::Truncate, n);
        self.jump(join, &[flags_u32, clock_word], n);

        self.start(join);
        let params = self.block_params(join);
        Some((params[0], params[1]))
    }
}
