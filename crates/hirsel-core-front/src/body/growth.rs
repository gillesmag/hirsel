mod reservation;
use super::*;
use hirsel_core_ir::residue::reservation::Reservation;
use rustc_hash::FxHashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FillWord {
    Used,
    Capacity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PlaceChain {
    pub(super) root: AddressBase,
    pub(super) steps: Vec<Step>,
}

#[derive(Default)]
pub(super) struct Growth {
    reservation: Option<Reservation>,
    pointers: Vec<Option<AddressId>>,
    words: HashMap<ValueId, (FillWord, PlaceChain)>,
    full: FxHashSet<ValueId>,
    pub(super) recent_one: Option<ValueId>,
    pub(super) cold: bool,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn note_pointer(&mut self, result: ValueId, address: AddressId) {
        let pointers = &mut self.growth.pointers;
        if pointers.len() <= result.index() {
            pointers.resize(result.index() + 1, None);
        }
        pointers[result.index()] = Some(address);
    }
    pub(super) fn pointer_address(&self, value: ValueId) -> Option<AddressId> {
        self.growth.pointers.get(value.index()).copied().flatten()
    }
    fn carrier_word_ty(&mut self, carrier: TypeId, word: SeqWord) -> Ty {
        match word {
            SeqWord::Data => {
                let edge =
                    hirsel_core_ir::carrier_edge(&self.e.module.types, PlaceTy::Declared(carrier))
                        .expect("carrier row has carrier edge")
                        .clone();
                self.e.storage_ptr(edge)
            }
            SeqWord::Len | SeqWord::Cap => Ty::Scalar(Scalar::U64),
        }
    }
    pub(super) fn carrier_word(
        &mut self,
        header: ValueId,
        carrier: TypeId,
        word: SeqWord,
        n: NodeId,
    ) -> ValueId {
        let ty = self.carrier_word_ty(carrier, word);
        if !self.live() {
            return self.value(ty);
        }
        let address = self.carrier_word_at(header, carrier, word, n);
        let result = self.value(ty);
        self.inst(
            Inst::Read {
                result,
                address,
                mode: ReadMode::Bits,
            },
            n,
        );
        if word == SeqWord::Cap
            && (self.e.generic_names.contains_key(&carrier)
                || hirsel_core_ir::byte_carrier(&self.e.module.types, carrier))
        {
            return self
                .runtime_row(
                    hirsel_core_ir::RtOp::ByteCapacity { carrier },
                    &[Arg::Value(result)],
                    n,
                )
                .expect("live capacity read")[0];
        }
        result
    }
    pub(super) fn set_carrier_word(
        &mut self,
        header: ValueId,
        carrier: TypeId,
        word: SeqWord,
        value: ValueId,
        n: NodeId,
    ) {
        if !self.live() {
            return;
        }
        let address = self.carrier_word_at(header, carrier, word, n);
        self.inst(Inst::Store { address, value }, n);
    }
    fn carrier_word_at(
        &mut self,
        header: ValueId,
        carrier: TypeId,
        word: SeqWord,
        n: NodeId,
    ) -> AddressId {
        let ty = self.carrier_word_ty(carrier, word);
        let row = self.seq_carrier_root(header, carrier, n);
        self.address(
            AddressBase::Address(row),
            &[Step::Field(0), Step::Seq(word)],
            PlaceTy::Value(ty),
            n,
        )
    }

    pub(super) fn seq_carrier_root(
        &mut self,
        header: ValueId,
        carrier: TypeId,
        n: NodeId,
    ) -> AddressId {
        let mut steps = Vec::new();
        let mut target = carrier;
        if let Some(Pointee::Place(PlaceTy::Declared(mut cur))) =
            self.e.pointee_of(self.b.values[header.index()]).cloned()
        {
            target = cur;
            for _ in 0..8 {
                let Some(row) = self.e.module.types.get(cur.index()) else {
                    break;
                };
                let hirsel_core_layout::Body::Record(fields) = &row.body else {
                    break;
                };
                let Some(first) = fields.first() else {
                    break;
                };
                match first.ty.projection_type(&self.e.module.types) {
                    FieldTy::Seq(_) => {
                        target = cur;
                        break;
                    }
                    FieldTy::Inline(next) => {
                        steps.push(Step::Field(0));
                        cur = TypeId(next.0);
                        target = cur;
                    }
                    _ => break,
                }
            }
        }
        self.address(
            AddressBase::Value(header),
            &steps,
            PlaceTy::Declared(target),
            n,
        )
    }

    pub(super) fn carrier_deref_index(
        &mut self,
        header: ValueId,
        carrier: TypeId,
        index: ValueId,
        place: PlaceTy,
        n: NodeId,
    ) -> AddressId {
        let root = self.seq_carrier_root(header, carrier, n);
        self.address(
            AddressBase::Address(root),
            &[Step::Deref, Step::Index(index)],
            place,
            n,
        )
    }

    pub(super) fn carrier_deref_byte(
        &mut self,
        header: ValueId,
        carrier: TypeId,
        offset: ValueId,
        place: PlaceTy,
        n: NodeId,
    ) -> AddressId {
        let root = self.seq_carrier_root(header, carrier, n);
        self.address(
            AddressBase::Address(root),
            &[Step::Deref, Step::Byte(offset)],
            place,
            n,
        )
    }

    pub(super) fn require_invariant(&mut self, ok: ValueId, n: NodeId) {
        let good = self.new_block(&[]);
        let bad = self.new_block(&[]);
        self.list_branch(ok, good, bad, n);
        self.start(bad);
        self.end(Terminator::Unreachable, Some(n));
        self.start(good);
    }

    pub(super) fn fill_word(
        &mut self,
        header: ValueId,
        carrier: Option<TypeId>,
        word: FillWord,
        n: NodeId,
    ) -> ValueId {
        let result = match (carrier, word) {
            (Some(c), FillWord::Used) => self.carrier_word(header, c, SeqWord::Len, n),
            (Some(c), FillWord::Capacity) => self.carrier_word(header, c, SeqWord::Cap, n),
            (None, FillWord::Used) => {
                self.read_sequence_word(header, 8, Ty::Scalar(Scalar::U64), n)
            }
            (None, FillWord::Capacity) => {
                self.read_sequence_word(header, 16, Ty::Scalar(Scalar::U64), n)
            }
        };
        if self.live() {
            let place = self.place_chain(header);
            self.growth.words.insert(result, (word, place));
        }
        result
    }
    pub(super) fn place_chain(&self, mut value: ValueId) -> PlaceChain {
        let mut steps = Vec::new();
        let root = 'root: loop {
            let Some(first) = self.pointer_address(value) else {
                break AddressBase::Value(value);
            };
            let mut address = first;
            loop {
                let info = &self.b.addresses[address.index()];
                let own = info.steps.get(&self.b.pools.steps).unwrap_or_default();
                steps.extend(own.iter().rev().copied());
                match info.base {
                    AddressBase::Address(inner) => address = inner,
                    AddressBase::Value(v) => {
                        value = v;
                        continue 'root;
                    }
                    slot @ AddressBase::Slot(_) => break 'root slot,
                }
            }
        };
        steps.reverse();
        PlaceChain { root, steps }
    }
    pub(super) fn note_equal(&mut self, result: ValueId, left: ValueId, right: ValueId) {
        let g = &self.growth;
        if let (Some((l, lp)), Some((r, rp))) = (g.words.get(&left), g.words.get(&right))
            && l != r
            && lp == rp
        {
            self.growth.full.insert(result);
        }
    }
    pub(super) fn is_full_test(&self, condition: Option<ValueId>) -> bool {
        condition.is_some_and(|c| self.growth.full.contains(&c))
    }
    pub(super) fn full_test(&mut self, header: ValueId, carrier: TypeId, n: NodeId) -> ValueId {
        let len = self.fill_word(header, Some(carrier), FillWord::Used, n);
        let cap = self.fill_word(header, Some(carrier), FillWord::Capacity, n);
        let result = self.list_compare(CompareOp::Eq, len, cap, n);
        self.note_equal(result, len, cap);
        result
    }
    pub(super) fn true_arm<R>(&mut self, full: bool, arm: impl FnOnce(&mut Self) -> R) -> R {
        let outer = self.growth.cold;
        self.growth.cold |= full;
        let r = arm(self);
        self.growth.cold = outer;
        r
    }
}
