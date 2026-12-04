//! Translate between Core's address fields and the flattened host call ABI.
use super::*;

const WORD: Ty = Ty::Scalar(Scalar::U64);

impl Cx<'_, '_, '_> {
    pub(super) fn net_address(
        &mut self,
        ty: TyId,
        value: Option<ValueId>,
        n: NodeId,
    ) -> Option<[ValueId; 4]> {
        let (_, at) = self.runtime_place(ty, value, n)?;
        let (_, ip) = self.net_field(ty, at, 0, n)?;
        let [family, hi, lo] = self.net_ip(ip, n)?;
        let port = self.net_read_field(ty, at, 1, n)?;
        Some([family, hi, lo, port])
    }

    pub(super) fn net_ip(&mut self, at: AddressId, n: NodeId) -> Option<[ValueId; 3]> {
        let tag = self.net_case(at, n);
        let family = self.net_convert(tag, Scalar::U8, ConvertMode::Truncate, n);
        let v4 = self.runtime_compare(Ty::Scalar(Scalar::U32), tag, 0, n)?;
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let join = self.new_block(&[WORD, WORD]);
        self.runtime_branch(v4, yes, no, n);

        self.start(yes);
        let zero = self.konst(WORD, 0, n)?;
        let low = self.net_pack_word(at, 0, 0, Scalar::U8, n)?;
        self.jump(join, &[zero, low], n);

        self.start(no);
        let high = self.net_pack_word(at, 1, 0, Scalar::U16, n)?;
        let low = self.net_pack_word(at, 1, 4, Scalar::U16, n)?;
        self.jump(join, &[high, low], n);

        self.start(join);
        let values = self.block_params(join);
        Some([family, values[0], values[1]])
    }

    pub(super) fn net_store_address(
        &mut self,
        to: AddressId,
        ty: TyId,
        values: &[ValueId],
        n: NodeId,
    ) {
        let Some((_, ip)) = self.net_field(ty, to, 0, n) else {
            return;
        };
        let v4 = self
            .runtime_compare(Ty::Scalar(Scalar::U8), values[0], 0, n)
            .unwrap();
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let join = self.new_block(&[]);
        self.runtime_branch(v4, yes, no, n);

        self.start(yes);
        self.inst(
            Inst::SetCase {
                address: ip,
                case: 0,
            },
            n,
        );
        self.net_unpack_word(ip, 0, 0, Scalar::U8, values[2], n);
        self.jump(join, &[], n);

        self.start(no);
        self.inst(
            Inst::SetCase {
                address: ip,
                case: 1,
            },
            n,
        );
        self.net_unpack_word(ip, 1, 0, Scalar::U16, values[1], n);
        self.net_unpack_word(ip, 1, 4, Scalar::U16, values[2], n);
        self.jump(join, &[], n);

        self.start(join);
        self.runtime_store(to, &[Step::Field(1)], Ty::Scalar(Scalar::U16), values[3], n);
    }

    fn net_pack_word(
        &mut self,
        ip: AddressId,
        case: u32,
        first: u32,
        scalar: Scalar,
        n: NodeId,
    ) -> Option<ValueId> {
        let width = if scalar == Scalar::U8 { 8 } else { 16 };
        let mut packed = None;
        for i in 0..4 {
            let ty = Ty::Scalar(scalar);
            let field = self.address(
                AddressBase::Address(ip),
                &[Step::CaseField {
                    case,
                    field: first + i,
                }],
                PlaceTy::Value(ty),
                n,
            );
            let bits = self.read_bits(field, ty, n);
            let bits = self.net_convert(bits, Scalar::U64, ConvertMode::Widen, n);
            let bits = self.net_shift(bits, u64::from(3 - i) * width, BinaryOp::Shl, n);
            packed = Some(match packed {
                None => bits,
                Some(other) => {
                    let result = self.value(WORD);
                    self.inst(
                        Inst::Binary {
                            result,
                            op: BinaryOp::BitOr,
                            left: other,
                            right: bits,
                            fail: None,
                        },
                        n,
                    );
                    result
                }
            });
        }
        packed
    }

    fn net_unpack_word(
        &mut self,
        ip: AddressId,
        case: u32,
        first: u32,
        scalar: Scalar,
        word: ValueId,
        n: NodeId,
    ) {
        let width = if scalar == Scalar::U8 { 8 } else { 16 };
        for i in 0..4 {
            let bits = self.net_shift(word, u64::from(3 - i) * width, BinaryOp::Shr, n);
            let bits = self.net_convert(bits, scalar, ConvertMode::Truncate, n);
            self.runtime_store(
                ip,
                &[Step::CaseField {
                    case,
                    field: first + i,
                }],
                Ty::Scalar(scalar),
                bits,
                n,
            );
        }
    }

    fn net_convert(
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

    fn net_shift(&mut self, left: ValueId, shift: u64, op: BinaryOp, n: NodeId) -> ValueId {
        if shift == 0 {
            return left;
        }
        let right = self.konst(WORD, shift, n).unwrap();
        let result = self.value(WORD);
        let fail = self.fail_to(n);
        self.inst(
            Inst::Binary {
                result,
                op,
                left,
                right,
                fail,
            },
            n,
        );
        result
    }
}
