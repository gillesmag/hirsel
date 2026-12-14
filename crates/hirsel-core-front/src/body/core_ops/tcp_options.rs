use super::*;

const WORD: Ty = Ty::Scalar(Scalar::U64);

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn runtime_tcp_p3_dispatch(
        &mut self,
        op: HostOp,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        match op {
            HostOp::ConnectWith | HostOp::ListenWith => {
                Some(self.runtime_tcp_open_with(op, f, vals, result, n))
            }
            HostOp::TcpSetOption => Some(self.runtime_tcp_set_option(f, vals, result, n)),
            HostOp::TcpQuickAck => Some(self.runtime_tcp_quick_ack(vals, result, n)),
            HostOp::TcpOptions => Some(self.runtime_tcp_options(vals, result, n)),
            HostOp::TcpInfo | HostOp::ReadInfo | HostOp::WriteInfo | HostOp::SharedInfo => {
                Some(self.runtime_tcp_info(op, vals, result, n))
            }
            HostOp::RecvStamped => Some(self.runtime_recv_stamped(f, vals, result, n)),
            HostOp::SharedTakeStamped => Some(self.runtime_shared_take_stamped(vals, result, n)),
            HostOp::SharedSendStamped => Some(self.runtime_shared_send_stamped(vals, result, n)),
            HostOp::SharedTxStamp => Some(self.runtime_shared_tx_stamp(vals, result, n)),
            HostOp::SharedTxStampsDropped => Some(self.runtime_shared_tx_stamps_dropped(vals, n)),
            _ => None,
        }
    }

    pub(super) fn runtime_narrow_ceiling_or_resolve(
        &mut self,
        builder: ValueId,
        ty: TyId,
        at: AddressId,
        tag: ValueId,
        join: BlockId,
        n: NodeId,
    ) -> Option<()> {
        let is_ceiling = self.runtime_compare(Ty::Scalar(Scalar::U32), tag, 5, n)?;
        let ceiling_rule = self.new_block(&[]);
        let resolve_check = self.new_block(&[]);
        self.runtime_branch(is_ceiling, ceiling_rule, resolve_check, n);
        self.start(ceiling_rule);
        self.runtime_narrow_ceiling(builder, ty, at, n)?;
        self.jump(join, &[], n);
        self.start(resolve_check);
        let is_resolve = self.runtime_compare(Ty::Scalar(Scalar::U32), tag, 2, n)?;
        let resolve_ok = self.new_block(&[]);
        let resolve_dead = self.new_block(&[]);
        self.runtime_branch(is_resolve, resolve_ok, resolve_dead, n);
        self.start(resolve_dead);
        self.end(Terminator::Unreachable, Some(n));
        self.start(resolve_ok);
        let names = self.net_read_case(ty, at, 2, 0, n)?;
        self.runtime_row(
            RtOp::Host(HostOp::NetNarrowResolve),
            &[Arg::Value(builder), Arg::Value(names)],
            n,
        )?;
        self.jump(join, &[], n);
        Some(())
    }

    pub(super) fn runtime_narrow_ceiling(
        &mut self,
        builder: ValueId,
        ty: TyId,
        at: AddressId,
        n: NodeId,
    ) -> Option<()> {
        let max_recv = self.net_read_case(ty, at, 5, 0, n)?;
        let max_send = self.net_read_case(ty, at, 5, 1, n)?;
        let max_busy_poll = self.net_read_case(ty, at, 5, 2, n)?;
        let allow_tuning = self.net_read_case(ty, at, 5, 3, n)?;
        let allow_sw = self.net_read_case(ty, at, 5, 4, n)?;
        let allow_hw = self.net_read_case(ty, at, 5, 5, n)?;
        let allowed_dscp = self.net_read_case(ty, at, 5, 6, n)?;
        let b0 = self.tcp_bool_bit(allow_tuning, 1, n)?;
        let b1 = self.tcp_bool_bit(allow_sw, 2, n)?;
        let b2 = self.tcp_bool_bit(allow_hw, 4, n)?;
        let b01 = self.tcp_bit_or(b0, b1, n);
        let flags64 = self.tcp_bit_or(b01, b2, n);
        let flags = self.tcp_convert(flags64, Scalar::U8, ConvertMode::Truncate, n);
        self.runtime_row(
            RtOp::Host(HostOp::NetNarrowCeiling),
            &[
                builder,
                max_recv,
                max_send,
                max_busy_poll,
                flags,
                allowed_dscp,
            ]
            .map(Arg::Value),
            n,
        )?;
        Some(())
    }

    fn runtime_tcp_open_with(
        &mut self,
        op: HostOp,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let mut operands = vec![vals[0]?];
        let addr_ty = self.p.fns[f].params[1].ty;
        operands.extend(self.net_address(addr_ty, vals[1], n)?);
        if op == HostOp::ConnectWith {
            let opts_ptr = self.pack_tcp_options(self.p.fns[f].params[2].ty, vals[2], n)?;
            operands.push(opts_ptr);
            operands.extend(self.net_until(self.p.fns[f].params[3].ty, vals[3]?, n)?);
        } else {
            operands.push(vals[2]?);
            let opts_ptr = self.pack_tcp_options(self.p.fns[f].params[3].ty, vals[3], n)?;
            operands.push(opts_ptr);
        }
        let args: Vec<_> = operands.into_iter().map(Arg::Value).collect();
        let values = self.runtime_outputs::<8>(RtOp::Host(op), &args, n)?;
        let (value, error, code) = (values[0], values[1], values[2]);
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                let Some(payload) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                else {
                    return;
                };
                if op == HostOp::ConnectWith {
                    cx.runtime_store(payload, &[], WORD, value, n);
                } else {
                    cx.runtime_store(payload, &[Step::Field(0)], WORD, value, n);
                    if let Some((bound_ty, bound_at)) = cx.net_field(ty, payload, 1, n) {
                        cx.net_store_address(bound_at, bound_ty, &values[4..], n);
                    }
                }
            },
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_net_error(at, ty, error, code, n);
                }
            },
        )
    }

    fn runtime_tcp_set_option(
        &mut self,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let key = self.runtime_key(vals[0]?, n);
        let opt_ty = self.p.fns[f].params[1].ty;
        let (_, opt_at) = self.runtime_place(opt_ty, vals[1], n)?;
        let [kind, a0, a1, a2] = self.pack_tcp_option_update(opt_ty, opt_at, n)?;
        let [_, error, code, _] = self.runtime_row(
            RtOp::Host(HostOp::TcpSetOption),
            &[key, kind, a0, a1, a2].map(Arg::Value),
            n,
        )?;
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |_, _, _| {},
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_net_error(at, ty, error, code, n);
                }
            },
        )
    }

    fn runtime_tcp_quick_ack(
        &mut self,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let key = self.runtime_key(vals[0]?, n);
        let [_, error, code, _] =
            self.runtime_row(RtOp::Host(HostOp::TcpQuickAck), &[Arg::Value(key)], n)?;
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |_, _, _| {},
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_net_error(at, ty, error, code, n);
                }
            },
        )
    }

    fn runtime_tcp_options(
        &mut self,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let key = self.runtime_key(vals[0]?, n);
        let (abi_slot, abi_ptr) = self.new_u64_tuple_slot(6, n)?;
        let [_, error, code, _] = self.runtime_row(
            RtOp::Host(HostOp::TcpOptions),
            &[Arg::Value(key), Arg::Value(abi_ptr)],
            n,
        )?;
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                if let Some(payload) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                {
                    let _ = cx.unpack_tcp_effective_options(ty, payload, abi_slot, n);
                }
            },
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_net_error(at, ty, error, code, n);
                }
            },
        )
    }

    fn runtime_tcp_info(
        &mut self,
        op: HostOp,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let handle = self.runtime_key(vals[0]?, n);
        let (abi_slot, abi_ptr) = self.new_u64_tuple_slot(13, n)?;
        let args = if op == HostOp::SharedInfo {
            vec![
                Arg::Value(handle),
                Arg::Value(vals[1]?),
                Arg::Value(abi_ptr),
            ]
        } else {
            vec![Arg::Value(handle), Arg::Value(abi_ptr)]
        };
        let [_, error, code, _] = self.runtime_row(RtOp::Host(op), &args, n)?;
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                if let Some(payload) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                {
                    let _ = cx.unpack_tcp_info(ty, payload, abi_slot, n);
                }
            },
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_net_error(at, ty, error, code, n);
                }
            },
        )
    }

    fn runtime_recv_stamped(
        &mut self,
        f: usize,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let key = self.runtime_key(vals[0]?, n);
        let (stamp_slot, stamp_ptr) = self.new_u64_tuple_slot(2, n)?;
        let mut operands = vec![key, vals[1]?, vals[2]?];
        operands.extend(self.net_until(self.p.fns[f].params[3].ty, vals[3]?, n)?);
        operands.push(stamp_ptr);
        let args: Vec<_> = operands.into_iter().map(Arg::Value).collect();
        let [value, error, code, _] =
            self.runtime_row(RtOp::Host(HostOp::RecvStamped), &args, n)?;
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                let Some(pair) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                else {
                    return;
                };
                cx.runtime_store(pair, &[Step::Field(0)], WORD, value, n);
                if let Some((opt_ty, opt_at)) = cx.net_field(ty, pair, 1, n) {
                    let _ = cx.unpack_rx_stamp_option(opt_ty, opt_at, stamp_slot, n);
                }
            },
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_net_error(at, ty, error, code, n);
                }
            },
        )
    }

    fn runtime_shared_take_stamped(
        &mut self,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let shared = self.runtime_key(vals[0]?, n);
        let (stamp_slot, stamp_ptr) = self.new_u64_tuple_slot(2, n)?;
        let [value, error, code, written] = self.runtime_row(
            RtOp::Host(HostOp::SharedTakeStamped),
            &[
                Arg::Value(shared),
                Arg::Value(vals[1]?),
                Arg::Value(stamp_ptr),
            ],
            n,
        )?;
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                let Some(triple) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                else {
                    return;
                };
                cx.runtime_store(triple, &[Step::Field(0)], WORD, value, n);
                cx.runtime_store(triple, &[Step::Field(1)], WORD, written, n);
                if let Some((opt_ty, opt_at)) = cx.net_field(ty, triple, 2, n) {
                    let _ = cx.unpack_rx_stamp_option(opt_ty, opt_at, stamp_slot, n);
                }
            },
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_net_error(at, ty, error, code, n);
                }
            },
        )
    }

    fn runtime_shared_send_stamped(
        &mut self,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let shared = self.runtime_key(vals[0]?, n);
        let [value, error, code, written] = self.runtime_row(
            RtOp::Host(HostOp::SharedSendStamped),
            &[shared, vals[1]?, vals[2]?, vals[3]?].map(Arg::Value),
            n,
        )?;
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                let Some(pair) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                else {
                    return;
                };
                let seq = cx.tcp_convert(written, Scalar::U32, ConvertMode::Truncate, n);
                cx.runtime_store(pair, &[Step::Field(0)], WORD, value, n);
                cx.runtime_store(pair, &[Step::Field(1)], Ty::Scalar(Scalar::U32), seq, n);
            },
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_net_error(at, ty, error, code, n);
                }
            },
        )
    }

    fn runtime_shared_tx_stamp(
        &mut self,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let shared = self.runtime_key(vals[0]?, n);
        let (abi_slot, abi_ptr) = self.new_u64_tuple_slot(3, n)?;
        let [_, error, code, _] = self.runtime_row(
            RtOp::Host(HostOp::SharedTxStamp),
            &[Arg::Value(shared), Arg::Value(abi_ptr)],
            n,
        )?;
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), error, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                if let Some(payload) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], ty, n)
                {
                    let _ = cx.unpack_tx_stamp(ty, payload, abi_slot, n);
                }
            },
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_net_error(at, ty, error, code, n);
                }
            },
        )
    }

    fn runtime_shared_tx_stamps_dropped(
        &mut self,
        vals: &[Option<ValueId>],
        n: NodeId,
    ) -> Option<ValueId> {
        let shared = self.runtime_key(vals[0]?, n);
        let [value, ..] = self.runtime_row(
            RtOp::Host(HostOp::SharedTxStampsDropped),
            &[Arg::Value(shared)],
            n,
        )?;
        Some(value)
    }

    pub(super) fn option_inner_ty(&self, option_ty: TyId) -> Option<TyId> {
        let TyKind::Adt(_, args) = self.t.kind(option_ty) else {
            return None;
        };
        args.first().copied()
    }

    pub(super) fn new_u64_tuple_slot(
        &mut self,
        count: usize,
        n: NodeId,
    ) -> Option<(AddressId, ValueId)> {
        let u64_ty = self.t.mk(TyKind::Scalar(Scalar::U64));
        let tuple_ty = self.t.mk(TyKind::Tuple(vec![u64_ty; count]));
        let id = self.runtime_type(tuple_ty, n)?;
        let slot = self.new_slot(PlaceTy::Declared(id), n);
        let ptr = self.pointer(slot, n);
        Some((slot, ptr))
    }

    pub(super) fn read_u64_slot(&mut self, slot: AddressId, field: u32, n: NodeId) -> ValueId {
        let addr = self.address(
            AddressBase::Address(slot),
            &[Step::Field(field)],
            PlaceTy::Value(WORD),
            n,
        );
        self.read_bits(addr, WORD, n)
    }

    fn pack_tcp_options(
        &mut self,
        opts_ty: TyId,
        opts_val: Option<ValueId>,
        n: NodeId,
    ) -> Option<ValueId> {
        let (_, at) = self.runtime_place(opts_ty, opts_val, n)?;
        let nodelay = self.net_read_field(opts_ty, at, 0, n)?;
        let quick_ack = self.net_read_field(opts_ty, at, 1, n)?;
        let (ka_ty, ka_at) = self.net_field(opts_ty, at, 2, n)?;
        let (ka_flag, ka_idle, ka_interval, ka_count) =
            self.pack_option_keepalive(ka_ty, ka_at, n)?;
        let user_timeout = self.net_read_field(opts_ty, at, 3, n)?;
        let notsent_lowat = self.net_read_field(opts_ty, at, 4, n)?;
        let recv_bytes = self.net_read_field(opts_ty, at, 5, n)?;
        let send_bytes = self.net_read_field(opts_ty, at, 6, n)?;
        let busy_poll_us = self.net_read_field(opts_ty, at, 7, n)?;
        let (stamps_ty, stamps_at) = self.net_field(opts_ty, at, 8, n)?;
        let (stamps_flags, clock_word) = self.pack_option_stamps(stamps_ty, stamps_at, n)?;

        let f0 = self.tcp_bool_bit(nodelay, 1 << 0, n)?;
        let f1 = self.tcp_bool_bit(quick_ack, 1 << 1, n)?;
        let f01 = self.tcp_bit_or(f0, f1, n);
        let f012 = self.tcp_bit_or(f01, ka_flag, n);
        let flags = self.tcp_bit_or(f012, stamps_flags, n);
        let w1 = self.tcp_pack_u32_pair(recv_bytes, send_bytes, n)?;
        let w2 = self.tcp_pack_u32_pair(user_timeout, notsent_lowat, n)?;
        let w3 = self.tcp_pack_u32_pair(busy_poll_us, ka_idle, n)?;
        let w4 = self.tcp_pack_u32_pair(ka_interval, ka_count, n)?;

        let (slot, ptr) = self.new_u64_tuple_slot(6, n)?;
        for (i, w) in [flags, w1, w2, w3, w4, clock_word].into_iter().enumerate() {
            self.runtime_store(slot, &[Step::Field(i as u32)], WORD, w, n);
        }
        Some(ptr)
    }

    fn pack_option_keepalive(
        &mut self,
        opt_ty: TyId,
        opt_at: AddressId,
        n: NodeId,
    ) -> Option<(ValueId, ValueId, ValueId, ValueId)> {
        let u32_ty = Ty::Scalar(Scalar::U32);
        let tag = self.net_case(opt_at, n);
        let is_none = self.runtime_compare(u32_ty, tag, 0, n)?;
        let none_blk = self.new_block(&[]);
        let some_blk = self.new_block(&[]);
        let join = self.new_block(&[WORD, u32_ty, u32_ty, u32_ty]);
        self.runtime_branch(is_none, none_blk, some_blk, n);

        self.start(none_blk);
        let z64 = self.konst(WORD, 0, n)?;
        let z32 = self.konst(u32_ty, 0, n)?;
        self.jump(join, &[z64, z32, z32, z32], n);

        self.start(some_blk);
        let ka_ty = self.option_inner_ty(opt_ty)?;
        let ka_at =
            self.runtime_field(opt_at, &[Step::CaseField { case: 1, field: 0 }], ka_ty, n)?;
        let idle = self.net_read_field(ka_ty, ka_at, 0, n)?;
        let interval = self.net_read_field(ka_ty, ka_at, 1, n)?;
        let count = self.net_read_field(ka_ty, ka_at, 2, n)?;
        let flag = self.konst(WORD, 1 << 2, n)?;
        self.jump(join, &[flag, idle, interval, count], n);

        self.start(join);
        let params = self.block_params(join);
        Some((params[0], params[1], params[2], params[3]))
    }

    fn pack_option_stamps(
        &mut self,
        opt_ty: TyId,
        opt_at: AddressId,
        n: NodeId,
    ) -> Option<(ValueId, ValueId)> {
        let tag = self.net_case(opt_at, n);
        let is_none = self.runtime_compare(Ty::Scalar(Scalar::U32), tag, 0, n)?;
        let none_blk = self.new_block(&[]);
        let some_blk = self.new_block(&[]);
        let join = self.new_block(&[WORD, WORD]);
        self.runtime_branch(is_none, none_blk, some_blk, n);

        self.start(none_blk);
        let z = self.konst(WORD, 0, n)?;
        self.jump(join, &[z, z], n);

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
            PlaceTy::Value(WORD),
            n,
        );
        let clock_word = self.read_bits(clock_addr, WORD, n);
        let (_, dom_at) = self.net_field(stamps_ty, stamps_at, 1, n)?;
        let dom_tag = self.net_case(dom_at, n);
        let dom_u64 = self.tcp_convert(dom_tag, Scalar::U64, ConvertMode::Widen, n);
        let dom_bit = self.tcp_shift_left(dom_u64, 4, n)?;
        let (mask_ty, mask_at) = self.net_field(stamps_ty, stamps_at, 2, n)?;
        let mut flags = self.konst(WORD, 1 << 3, n)?;
        flags = self.tcp_bit_or(flags, dom_bit, n);
        for i in 0..5 {
            let bit_val = self.net_read_field(mask_ty, mask_at, i, n)?;
            let bit = self.tcp_bool_bit(bit_val, 1u64 << (5 + i), n)?;
            flags = self.tcp_bit_or(flags, bit, n);
        }
        self.jump(join, &[flags, clock_word], n);

        self.start(join);
        let params = self.block_params(join);
        Some((params[0], params[1]))
    }

    fn pack_tcp_option_update(
        &mut self,
        ty: TyId,
        at: AddressId,
        n: NodeId,
    ) -> Option<[ValueId; 4]> {
        let u8_ty = Ty::Scalar(Scalar::U8);
        let u32_ty = Ty::Scalar(Scalar::U32);
        let tag = self.net_case(at, n);
        let join = self.new_block(&[u8_ty, u32_ty, u32_ty, u32_ty]);

        let is_0 = self.runtime_compare(u32_ty, tag, 0, n)?;
        let b0 = self.new_block(&[]);
        let next = self.new_block(&[]);
        self.runtime_branch(is_0, b0, next, n);
        self.start(b0);
        let nodelay = self.net_read_case(ty, at, 0, 0, n)?;
        let nd64 = self.tcp_bool_bit(nodelay, 1, n)?;
        let nd32 = self.tcp_convert(nd64, Scalar::U32, ConvertMode::Truncate, n);
        let k0 = self.konst(u8_ty, 0, n)?;
        let z = self.konst(u32_ty, 0, n)?;
        self.jump(join, &[k0, nd32, z, z], n);

        self.start(next);
        let is_1 = self.runtime_compare(u32_ty, tag, 1, n)?;
        let b1 = self.new_block(&[]);
        let next = self.new_block(&[]);
        self.runtime_branch(is_1, b1, next, n);
        self.start(b1);
        let k1 = self.konst(u8_ty, 1, n)?;
        let z = self.konst(u32_ty, 0, n)?;
        self.jump(join, &[k1, z, z, z], n);

        self.start(next);
        let is_2 = self.runtime_compare(u32_ty, tag, 2, n)?;
        let b2 = self.new_block(&[]);
        let next = self.new_block(&[]);
        self.runtime_branch(is_2, b2, next, n);
        self.start(b2);
        let (opt_ty, opt_at) = self.net_case_field(ty, at, 2, 0, n)?;
        let ka_tag = self.net_case(opt_at, n);
        let ka_none = self.runtime_compare(u32_ty, ka_tag, 0, n)?;
        let ka_none_blk = self.new_block(&[]);
        let ka_some_blk = self.new_block(&[]);
        self.runtime_branch(ka_none, ka_none_blk, ka_some_blk, n);
        self.start(ka_none_blk);
        let k2 = self.konst(u8_ty, 2, n)?;
        let z = self.konst(u32_ty, 0, n)?;
        self.jump(join, &[k2, z, z, z], n);
        self.start(ka_some_blk);
        let ka_ty = self.option_inner_ty(opt_ty)?;
        let ka_at =
            self.runtime_field(opt_at, &[Step::CaseField { case: 1, field: 0 }], ka_ty, n)?;
        let idle = self.net_read_field(ka_ty, ka_at, 0, n)?;
        let interval = self.net_read_field(ka_ty, ka_at, 1, n)?;
        let count = self.net_read_field(ka_ty, ka_at, 2, n)?;
        let k3 = self.konst(u8_ty, 3, n)?;
        self.jump(join, &[k3, idle, interval, count], n);

        self.start(next);
        let is_3 = self.runtime_compare(u32_ty, tag, 3, n)?;
        let b3 = self.new_block(&[]);
        let b4 = self.new_block(&[]);
        self.runtime_branch(is_3, b3, b4, n);
        self.start(b3);
        let ms = self.net_read_case(ty, at, 3, 0, n)?;
        let k4 = self.konst(u8_ty, 4, n)?;
        let z = self.konst(u32_ty, 0, n)?;
        self.jump(join, &[k4, ms, z, z], n);

        self.start(b4);
        let lowat = self.net_read_case(ty, at, 4, 0, n)?;
        let k5 = self.konst(u8_ty, 5, n)?;
        let z = self.konst(u32_ty, 0, n)?;
        self.jump(join, &[k5, lowat, z, z], n);

        self.start(join);
        let p = self.block_params(join);
        Some([p[0], p[1], p[2], p[3]])
    }
}
