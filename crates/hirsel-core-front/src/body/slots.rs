use super::*;

use hirsel_core_ir::{ArithMode, ArithOp};

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn slots_value(
        &mut self,
        name: &str,
        item: TyId,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        if self.element_cleans(item)? {
            self.gap(n, "a Slots of elements that clean is not built");
            return Some(None);
        }
        match name {
            "slots_new" => Some(self.list_with_capacity(item, vals[0]?, result, n)),
            "slots_list_view" => {
                let (at, _) = self.slots_at(item, vals[0]?, vals[1]?, n)?;
                Some(self.read_carried(at, item, n))
            }
            "slots_list_copy" => {
                let (source, from, target, to, count) =
                    (vals[0]?, vals[1]?, vals[2]?, vals[3]?, vals[4]?);
                self.slots_copy(item, source, from, target, to, count, false, n)?;
                Some(None)
            }
            "slots_list_shift" => {
                let (list, from, to, count) = (vals[0]?, vals[1]?, vals[2]?, vals[3]?);
                self.slots_copy(item, list, from, list, to, count, true, n)?;
                Some(None)
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn slots_copy(
        &mut self,
        item: TyId,
        source: ValueId,
        from: ValueId,
        target: ValueId,
        to: ValueId,
        count: ValueId,
        within: bool,
        n: NodeId,
    ) -> Option<()> {
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let some = self.list_compare(CompareOp::Ne, count, zero, n);
        let (run, done) = (self.new_block(&[]), self.new_block(&[]));
        self.list_branch(some, run, done, n);
        self.start(run);
        let (_, ty) = self.slots_at(item, source, from, n)?;
        self.slots_at(item, target, to, n)?;
        let src_cap = self.read_sequence_word(source, 16, Ty::Scalar(Scalar::U64), n);
        let dst_cap = self.read_sequence_word(target, 16, Ty::Scalar(Scalar::U64), n);
        let (src_end, src_over) = self.list_arith(ArithOp::Add, ArithMode::Checked, from, count, n);
        let (dst_end, dst_over) = self.list_arith(ArithOp::Add, ArithMode::Checked, to, count, n);
        let src_no_over = self.emit_unary(UnaryOp::Not, BOOL, src_over, n)?;
        let dst_no_over = self.emit_unary(UnaryOp::Not, BOOL, dst_over, n)?;
        let src_fits = self.list_compare(CompareOp::Le, src_end, src_cap, n);
        let dst_fits = self.list_compare(CompareOp::Le, dst_end, dst_cap, n);
        let src_ok = self.list_bool(BinaryOp::BitAnd, src_no_over, src_fits, n);
        let dst_ok = self.list_bool(BinaryOp::BitAnd, dst_no_over, dst_fits, n);
        let both_ok = self.list_bool(BinaryOp::BitAnd, src_ok, dst_ok, n);
        self.require_invariant(both_ok, n);
        let carrier = self.list_carrier(item, n)?;
        let emit_copy = |cx: &mut Self| {
            let source_copy = cx.carrier_deref_index(source, carrier, from, ty, n);
            let target_copy = cx.carrier_deref_index(target, carrier, to, ty, n);
            let len = hirsel_core_ir::CopyLen::Elements(count);
            let inst = if within {
                Inst::Move {
                    to: target_copy,
                    from: source_copy,
                    len,
                }
            } else {
                Inst::Copy {
                    to: target_copy,
                    from: source_copy,
                    len,
                    transfer: Transfer::Plain,
                }
            };
            cx.inst(inst, n);
        };
        if !matches!(ty, PlaceTy::Declared(_)) {
            emit_copy(self);
        } else {
            match self.list_storage(item, n)? {
                lists::ListStorage::Empty => {}
                lists::ListStorage::Stored => emit_copy(self),
                lists::ListStorage::Dynamic(is_zst) => {
                    let do_copy = self.new_block(&[]);
                    let after_copy = self.new_block(&[]);
                    self.list_branch(is_zst, after_copy, do_copy, n);
                    self.start(do_copy);
                    emit_copy(self);
                    self.jump(after_copy, &[], n);
                    self.start(after_copy);
                }
            }
        }
        self.jump(done, &[], n);
        self.start(done);
        Some(())
    }

    fn slots_at(
        &mut self,
        item: TyId,
        header: ValueId,
        index: ValueId,
        n: NodeId,
    ) -> Option<(AddressId, PlaceTy)> {
        let carrier = self.list_carrier(item, n)?;
        let place = self.place_ty(item, n)?;
        if matches!(place, PlaceTy::Declared(_))
            && matches!(self.list_storage(item, n)?, lists::ListStorage::Empty)
        {
            return Some((self.new_slot(place, n), place));
        }
        let cap = self.read_sequence_word(header, 16, Ty::Scalar(Scalar::U64), n);
        let in_cap = self.list_compare(CompareOp::Lt, index, cap, n);
        self.require_invariant(in_cap, n);
        let at = self.element_address(item, header, carrier, index, place, n)?;
        Some((at, place))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModuleInput;
    use hirsel_core_resolve::{CorpusManifest, PackageManifest};
    use std::path::Path;

    #[test]
    fn own_finalizers_are_core_only() {
        let (index, modules) =
            crate::tests::program_inputs("type Hole { n: u64 } drop(h) {} fn go() {}");
        let p = Program::declare(&index, &modules);
        assert!(
            p.refusals
                .iter()
                .any(|r| r.rule == "FAIL-11" && r.message.contains("only core")),
            "{:?}",
            p.refusals
        );
    }

    #[test]
    fn clone_bodies_are_core_only() {
        let (index, modules) = crate::tests::program_inputs(
            "type Hole { n: u64 }\nclone(h: Hole) { Ok(Hole(n: 1)) }\nfn go() {}",
        );
        let p = Program::declare(&index, &modules);
        assert!(
            p.refusals
                .iter()
                .any(|r| r.rule == "MEM-17" && r.message.contains("only core")),
            "{:?}",
            p.refusals
        );
    }

    const CLONE_PRELUDE: &str =
        include_str!("../../../../core/front/fixtures/slots-clone-prelude.hirsel");
    const CLONE_LAWS: &str =
        include_str!("../../../../core/front/fixtures/slots-clone-laws.hirsel");

    fn core_inputs(
        prelude: &str,
        list: &str,
    ) -> (hirsel_core_resolve::NameIndex, Vec<ModuleInput>) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let package = hirsel_core_ids::PackageId {
            name: "core".into(),
            version: "1".into(),
        };
        let mut corpus = CorpusManifest {
            core: package.clone(),
            packages: vec![
                PackageManifest::directory(&root.join("core/core"), package, true).unwrap(),
            ],
        }
        .load()
        .unwrap();
        for (module, text) in [("core", prelude), ("list", list)] {
            corpus
                .sources
                .iter_mut()
                .find(|s| s.module.modules == [module])
                .unwrap()
                .text
                .push_str(text);
        }
        let parsed = corpus.parse();
        let index = corpus.index(&parsed);
        let modules = corpus
            .sources
            .iter()
            .zip(parsed.files)
            .enumerate()
            .map(|(source_id, (s, p))| ModuleInput {
                source: hirsel_core_resolve::SourceId(source_id as u32),
                id: index.module(&s.module).unwrap(),
                syntax: p.syntax.into(),
            })
            .collect();
        (index, modules)
    }

    #[test]
    fn clone_body_is_one_per_type_and_assumes_no_bound() {
        for (prelude, extra, message) in [
            (
                "clone[T](t: TestCopy[T]) { Error(Capacity(requested: 1, available: 0)) }",
                "",
                "one clone body",
            ),
            (
                "",
                "type TestBound[T] { x: T }\nclone[T: plain](t: TestBound[T]) { Ok(TestBound(x: t.x)) }",
                "no stronger bounds",
            ),
            (
                "",
                "clone() { Error(Capacity(requested: 1, available: 0)) }",
                "one view of a core own type",
            ),
        ] {
            let (index, modules) = core_inputs(
                &format!("{CLONE_PRELUDE}\n{prelude}\n"),
                &format!("{CLONE_LAWS}\n{extra}\n"),
            );
            let p = Program::declare(&index, &modules);
            assert!(
                p.refusals
                    .iter()
                    .any(|r| r.rule == "MEM-17" && r.message.contains(message)),
                "{message}: {:?}",
                p.refusals
            );
        }
    }
}
