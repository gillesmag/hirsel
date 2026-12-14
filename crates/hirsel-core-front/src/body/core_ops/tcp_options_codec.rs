use super::*;

const WORD: Ty = Ty::Scalar(Scalar::U64);

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn unpack_rx_stamp_option(
        &mut self,
        opt_ty: TyId,
        opt_at: AddressId,
        abi_slot: AddressId,
        n: NodeId,
    ) -> Option<()> {
        let w0 = self.read_u64_slot(abi_slot, 0, n);
        let w1 = self.read_u64_slot(abi_slot, 1, n);
        let present = self.tcp_test_bit(w0, 1, n)?;
        let some_blk = self.new_block(&[]);
        let none_blk = self.new_block(&[]);
        let join = self.new_block(&[]);
        self.runtime_branch(present, some_blk, none_blk, n);

        self.start(none_blk);
        self.inst(
            Inst::SetCase {
                address: opt_at,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);

        self.start(some_blk);
        self.inst(
            Inst::SetCase {
                address: opt_at,
                case: 1,
            },
            n,
        );
        let stamp_ty = self.option_inner_ty(opt_ty)?;
        let stamp_at = self.runtime_field(
            opt_at,
            &[Step::CaseField { case: 1, field: 0 }],
            stamp_ty,
            n,
        )?;
        let (_, dom_at) = self.net_field(stamp_ty, stamp_at, 0, n)?;
        let dom_shifted = self.tcp_shift_right(w0, 8, n)?;
        let dom = self.tcp_bit_and(dom_shifted, 0xff, n)?;
        self.store_enum_case(dom_at, dom, 2, n)?;
        let (_, qual_at) = self.net_field(stamp_ty, stamp_at, 1, n)?;
        let qual_shifted = self.tcp_shift_right(w0, 16, n)?;
        let qual = self.tcp_bit_and(qual_shifted, 0xff, n)?;
        self.store_enum_case(qual_at, qual, 3, n)?;
        self.runtime_store(stamp_at, &[Step::Field(2)], WORD, w1, n);
        self.jump(join, &[], n);

        self.start(join);
        Some(())
    }

    pub(super) fn unpack_tx_stamp(
        &mut self,
        tx_ty: TyId,
        tx_at: AddressId,
        abi_slot: AddressId,
        n: NodeId,
    ) -> Option<()> {
        let key = self.read_u64_slot(abi_slot, 0, n);
        let meta = self.read_u64_slot(abi_slot, 1, n);
        let ns = self.read_u64_slot(abi_slot, 2, n);
        let seq = self.tcp_convert(meta, Scalar::U32, ConvertMode::Truncate, n);
        let stage_shifted = self.tcp_shift_right(meta, 32, n)?;
        let stage = self.tcp_bit_and(stage_shifted, 0xff, n)?;
        let domain_shifted = self.tcp_shift_right(meta, 40, n)?;
        let domain = self.tcp_bit_and(domain_shifted, 0xff, n)?;
        self.runtime_store(tx_at, &[Step::Field(0)], WORD, key, n);
        self.runtime_store(tx_at, &[Step::Field(1)], Ty::Scalar(Scalar::U32), seq, n);
        let (_, stage_at) = self.net_field(tx_ty, tx_at, 2, n)?;
        self.store_enum_case(stage_at, stage, 4, n)?;
        let (_, dom_at) = self.net_field(tx_ty, tx_at, 3, n)?;
        self.store_enum_case(dom_at, domain, 2, n)?;
        self.runtime_store(tx_at, &[Step::Field(4)], WORD, ns, n);
        Some(())
    }

    pub(super) fn unpack_tcp_effective_options(
        &mut self,
        eff_ty: TyId,
        eff_at: AddressId,
        abi_slot: AddressId,
        n: NodeId,
    ) -> Option<()> {
        let u32_ty = Ty::Scalar(Scalar::U32);
        let bool_ty = Ty::Scalar(Scalar::Bool);
        let flags = self.read_u64_slot(abi_slot, 0, n);
        let w1 = self.read_u64_slot(abi_slot, 1, n);
        let w2 = self.read_u64_slot(abi_slot, 2, n);
        let w3 = self.read_u64_slot(abi_slot, 3, n);
        let w4 = self.read_u64_slot(abi_slot, 4, n);
        let w5 = self.read_u64_slot(abi_slot, 5, n);

        let nodelay = self.tcp_test_bit(flags, 1 << 0, n)?;
        let quick_ack = self.tcp_test_bit(flags, 1 << 1, n)?;
        self.runtime_store(eff_at, &[Step::Field(0)], bool_ty, nodelay, n);
        self.runtime_store(eff_at, &[Step::Field(1)], bool_ty, quick_ack, n);

        let (ka_opt_ty, ka_opt_at) = self.net_field(eff_ty, eff_at, 2, n)?;
        let has_ka = self.tcp_test_bit(flags, 1 << 2, n)?;
        let ka_some = self.new_block(&[]);
        let ka_none = self.new_block(&[]);
        let ka_join = self.new_block(&[]);
        self.runtime_branch(has_ka, ka_some, ka_none, n);
        self.start(ka_none);
        self.inst(
            Inst::SetCase {
                address: ka_opt_at,
                case: 0,
            },
            n,
        );
        self.jump(ka_join, &[], n);
        self.start(ka_some);
        self.inst(
            Inst::SetCase {
                address: ka_opt_at,
                case: 1,
            },
            n,
        );
        let ka_ty = self.option_inner_ty(ka_opt_ty)?;
        let ka_at = self.runtime_field(
            ka_opt_at,
            &[Step::CaseField { case: 1, field: 0 }],
            ka_ty,
            n,
        )?;
        let idle = self.tcp_hi_u32(w4, n)?;
        let interval = self.tcp_lo_u32(w5, n);
        let count = self.tcp_hi_u32(w5, n)?;
        self.runtime_store(ka_at, &[Step::Field(0)], u32_ty, idle, n);
        self.runtime_store(ka_at, &[Step::Field(1)], u32_ty, interval, n);
        self.runtime_store(ka_at, &[Step::Field(2)], u32_ty, count, n);
        self.jump(ka_join, &[], n);
        self.start(ka_join);

        let user_timeout = self.tcp_lo_u32(w3, n);
        let notsent_lowat = self.tcp_hi_u32(w3, n)?;
        let recv_req = self.tcp_lo_u32(w1, n);
        let recv_act = self.tcp_hi_u32(w1, n)?;
        let send_req = self.tcp_lo_u32(w2, n);
        let send_act = self.tcp_hi_u32(w2, n)?;
        let busy_poll = self.tcp_lo_u32(w4, n);
        for (idx, val) in [
            (3, user_timeout),
            (4, notsent_lowat),
            (5, recv_req),
            (6, recv_act),
            (7, send_req),
            (8, send_act),
            (9, busy_poll),
        ] {
            self.runtime_store(eff_at, &[Step::Field(idx)], u32_ty, val, n);
        }

        let (st_opt_ty, st_opt_at) = self.net_field(eff_ty, eff_at, 10, n)?;
        let has_st = self.tcp_test_bit(flags, 1 << 3, n)?;
        let st_some = self.new_block(&[]);
        let st_none = self.new_block(&[]);
        let st_join = self.new_block(&[]);
        self.runtime_branch(has_st, st_some, st_none, n);
        self.start(st_none);
        self.inst(
            Inst::SetCase {
                address: st_opt_at,
                case: 0,
            },
            n,
        );
        self.jump(st_join, &[], n);
        self.start(st_some);
        self.inst(
            Inst::SetCase {
                address: st_opt_at,
                case: 1,
            },
            n,
        );
        let cfg_ty = self.option_inner_ty(st_opt_ty)?;
        let cfg_at = self.runtime_field(
            st_opt_at,
            &[Step::CaseField { case: 1, field: 0 }],
            cfg_ty,
            n,
        )?;
        let (_, dom_at) = self.net_field(cfg_ty, cfg_at, 0, n)?;
        let dom_shifted = self.tcp_shift_right(flags, 4, n)?;
        let dom = self.tcp_bit_and(dom_shifted, 1, n)?;
        self.store_enum_case(dom_at, dom, 2, n)?;
        let (_, mask_at) = self.net_field(cfg_ty, cfg_at, 1, n)?;
        for i in 0..5 {
            let bit = self.tcp_test_bit(flags, 1u64 << (5 + i), n)?;
            self.runtime_store(mask_at, &[Step::Field(i)], bool_ty, bit, n);
        }
        self.jump(st_join, &[], n);
        self.start(st_join);
        Some(())
    }

    pub(super) fn unpack_tcp_info(
        &mut self,
        info_ty: TyId,
        info_at: AddressId,
        abi_slot: AddressId,
        n: NodeId,
    ) -> Option<()> {
        let u32_ty = Ty::Scalar(Scalar::U32);
        let bool_ty = Ty::Scalar(Scalar::Bool);
        let header = self.read_u64_slot(abi_slot, 0, n);
        let w1 = self.read_u64_slot(abi_slot, 1, n);
        let w2 = self.read_u64_slot(abi_slot, 2, n);
        let w3 = self.read_u64_slot(abi_slot, 3, n);
        let retransmits = self.read_u64_slot(abi_slot, 4, n);
        let w5 = self.read_u64_slot(abi_slot, 5, n);
        let w6 = self.read_u64_slot(abi_slot, 6, n);
        let bytes_acked = self.read_u64_slot(abi_slot, 7, n);
        let bytes_sent = self.read_u64_slot(abi_slot, 8, n);
        let bytes_received = self.read_u64_slot(abi_slot, 9, n);
        let pacing_rate = self.read_u64_slot(abi_slot, 10, n);
        let delivery_rate = self.read_u64_slot(abi_slot, 11, n);
        let w12 = self.read_u64_slot(abi_slot, 12, n);

        let (_, state_at) = self.net_field(info_ty, info_at, 0, n)?;
        let state_code = self.tcp_bit_and(header, 0xff, n)?;
        self.store_enum_case(state_at, state_code, 12, n)?;

        let rtt_us = self.tcp_lo_u32(w1, n);
        let rttvar_us = self.tcp_hi_u32(w1, n)?;
        self.runtime_store(info_at, &[Step::Field(1)], u32_ty, rtt_us, n);
        self.runtime_store(info_at, &[Step::Field(2)], u32_ty, rttvar_us, n);

        let min_rtt = self.tcp_lo_u32(w2, n);
        self.store_option_scalar(info_ty, info_at, 3, header, 1 << 8, u32_ty, min_rtt, n)?;

        let snd_mss = self.tcp_hi_u32(w2, n)?;
        let snd_cwnd = self.tcp_lo_u32(w3, n);
        let snd_ssthresh = self.tcp_hi_u32(w3, n)?;
        self.runtime_store(info_at, &[Step::Field(4)], u32_ty, snd_mss, n);
        self.runtime_store(info_at, &[Step::Field(5)], u32_ty, snd_cwnd, n);
        self.runtime_store(info_at, &[Step::Field(6)], u32_ty, snd_ssthresh, n);
        self.runtime_store(info_at, &[Step::Field(7)], WORD, retransmits, n);

        let reordering = self.tcp_lo_u32(w5, n);
        let lost = self.tcp_hi_u32(w5, n)?;
        let unacked = self.tcp_lo_u32(w6, n);
        self.store_option_scalar(info_ty, info_at, 8, header, 1 << 9, u32_ty, reordering, n)?;
        self.store_option_scalar(info_ty, info_at, 9, header, 1 << 10, u32_ty, lost, n)?;
        self.store_option_scalar(info_ty, info_at, 10, header, 1 << 11, u32_ty, unacked, n)?;

        self.store_option_scalar(info_ty, info_at, 11, header, 1 << 12, WORD, bytes_acked, n)?;
        self.store_option_scalar(info_ty, info_at, 12, header, 1 << 13, WORD, bytes_sent, n)?;
        self.store_option_scalar(
            info_ty,
            info_at,
            13,
            header,
            1 << 14,
            WORD,
            bytes_received,
            n,
        )?;
        self.store_option_scalar(info_ty, info_at, 14, header, 1 << 15, WORD, pacing_rate, n)?;
        self.store_option_scalar(
            info_ty,
            info_at,
            15,
            header,
            1 << 16,
            WORD,
            delivery_rate,
            n,
        )?;

        let app_limited = self.tcp_test_bit(header, 1 << 18, n)?;
        self.store_option_scalar(
            info_ty,
            info_at,
            16,
            header,
            1 << 17,
            bool_ty,
            app_limited,
            n,
        )?;

        let unsent = self.tcp_lo_u32(w12, n);
        let peer_window = self.tcp_hi_u32(w12, n)?;
        self.store_option_scalar(info_ty, info_at, 17, header, 1 << 19, u32_ty, unsent, n)?;
        self.store_option_scalar(
            info_ty,
            info_at,
            18,
            header,
            1 << 20,
            u32_ty,
            peer_window,
            n,
        )?;
        Some(())
    }

    #[allow(clippy::too_many_arguments)]
    fn store_option_scalar(
        &mut self,
        parent_ty: TyId,
        parent_at: AddressId,
        field_index: usize,
        header: ValueId,
        bit_mask: u64,
        scalar_ty: Ty,
        val: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let (_, opt_at) = self.net_field(parent_ty, parent_at, field_index, n)?;
        let present = self.tcp_test_bit(header, bit_mask, n)?;
        let some_blk = self.new_block(&[]);
        let none_blk = self.new_block(&[]);
        let join = self.new_block(&[]);
        self.runtime_branch(present, some_blk, none_blk, n);
        self.start(none_blk);
        self.inst(
            Inst::SetCase {
                address: opt_at,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(some_blk);
        self.inst(
            Inst::SetCase {
                address: opt_at,
                case: 1,
            },
            n,
        );
        self.runtime_store(
            opt_at,
            &[Step::CaseField { case: 1, field: 0 }],
            scalar_ty,
            val,
            n,
        );
        self.jump(join, &[], n);
        self.start(join);
        Some(())
    }

    fn store_enum_case(
        &mut self,
        address: AddressId,
        code: ValueId,
        cases: u32,
        n: NodeId,
    ) -> Option<()> {
        let join = self.new_block(&[]);
        for case in 0..cases.saturating_sub(1) {
            let on = self.runtime_compare(WORD, code, u64::from(case), n)?;
            let yes = self.new_block(&[]);
            let no = self.new_block(&[]);
            self.runtime_branch(on, yes, no, n);
            self.start(yes);
            self.inst(Inst::SetCase { address, case }, n);
            self.jump(join, &[], n);
            self.start(no);
        }
        self.inst(
            Inst::SetCase {
                address,
                case: cases.saturating_sub(1),
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(join);
        Some(())
    }

    pub(super) fn tcp_convert(
        &mut self,
        operand: ValueId,
        scalar: Scalar,
        mode: ConvertMode,
        n: NodeId,
    ) -> ValueId {
        let result = self.value(Ty::Scalar(scalar));
        self.inst(
            Inst::Convert {
                result,
                flag: None,
                operand,
                mode,
            },
            n,
        );
        result
    }

    pub(super) fn tcp_bit_or(&mut self, left: ValueId, right: ValueId, n: NodeId) -> ValueId {
        let result = self.value(WORD);
        self.inst(
            Inst::Binary {
                result,
                op: BinaryOp::BitOr,
                left,
                right,
                fail: None,
            },
            n,
        );
        result
    }

    pub(super) fn tcp_bit_and(&mut self, left: ValueId, mask: u64, n: NodeId) -> Option<ValueId> {
        let right = self.konst(WORD, mask, n)?;
        let result = self.value(WORD);
        self.inst(
            Inst::Binary {
                result,
                op: BinaryOp::BitAnd,
                left,
                right,
                fail: None,
            },
            n,
        );
        Some(result)
    }

    pub(super) fn tcp_shift_left(
        &mut self,
        left: ValueId,
        shift: u64,
        n: NodeId,
    ) -> Option<ValueId> {
        if shift == 0 {
            return Some(left);
        }
        let right = self.konst(WORD, shift, n)?;
        let result = self.value(WORD);
        let fail = self.fail_to(n);
        self.inst(
            Inst::Binary {
                result,
                op: BinaryOp::Shl,
                left,
                right,
                fail,
            },
            n,
        );
        Some(result)
    }

    pub(super) fn tcp_shift_right(
        &mut self,
        left: ValueId,
        shift: u64,
        n: NodeId,
    ) -> Option<ValueId> {
        if shift == 0 {
            return Some(left);
        }
        let right = self.konst(WORD, shift, n)?;
        let result = self.value(WORD);
        let fail = self.fail_to(n);
        self.inst(
            Inst::Binary {
                result,
                op: BinaryOp::Shr,
                left,
                right,
                fail,
            },
            n,
        );
        Some(result)
    }

    pub(super) fn tcp_bool_bit(&mut self, cond: ValueId, bit: u64, n: NodeId) -> Option<ValueId> {
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let join = self.new_block(&[WORD]);
        self.runtime_branch(cond, yes, no, n);
        self.start(yes);
        let one = self.konst(WORD, bit, n)?;
        self.jump(join, &[one], n);
        self.start(no);
        let zero = self.konst(WORD, 0, n)?;
        self.jump(join, &[zero], n);
        self.start(join);
        Some(self.block_params(join)[0])
    }

    pub(super) fn tcp_test_bit(&mut self, word: ValueId, mask: u64, n: NodeId) -> Option<ValueId> {
        let masked = self.tcp_bit_and(word, mask, n)?;
        self.runtime_nonzero(WORD, masked, n)
    }

    pub(super) fn tcp_pack_u32_pair(
        &mut self,
        lo: ValueId,
        hi: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let lo64 = self.tcp_convert(lo, Scalar::U64, ConvertMode::Widen, n);
        let hi64 = self.tcp_convert(hi, Scalar::U64, ConvertMode::Widen, n);
        let hi_shifted = self.tcp_shift_left(hi64, 32, n)?;
        Some(self.tcp_bit_or(lo64, hi_shifted, n))
    }

    pub(super) fn tcp_lo_u32(&mut self, word: ValueId, n: NodeId) -> ValueId {
        self.tcp_convert(word, Scalar::U32, ConvertMode::Truncate, n)
    }

    pub(super) fn tcp_hi_u32(&mut self, word: ValueId, n: NodeId) -> Option<ValueId> {
        let shifted = self.tcp_shift_right(word, 32, n)?;
        Some(self.tcp_convert(shifted, Scalar::U32, ConvertMode::Truncate, n))
    }
}
