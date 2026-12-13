use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PostedOp {
    New,
    Reader,
    Publish,
    Read,
    ReadIfNewer,
}

impl Cx<'_, '_, '_> {
    pub(super) fn runtime_latest_publish(
        &mut self,
        item: TyId,
        latest: ValueId,
        value: Option<ValueId>,
        n: NodeId,
    ) -> Option<ValueId> {
        let Some(arc_decl) = self.p.core_decl("Arc") else {
            self.gap(n, "latest.publish without the prelude's Arc is not built");
            return None;
        };
        let holder = self.t.mk(TyKind::Adt(arc_decl, vec![item]));
        let id = self.runtime_type(holder, n)?;
        let handle = self.runtime_handle(latest, n);
        let node = self.runtime_take_handle(value?, n);
        self.runtime_row(
            RtOp::LatestPublish { item: id },
            &[Arg::Value(handle), Arg::Value(node)],
            n,
        )?;
        self.consume(value, n);
        None
    }

    pub(super) fn runtime_latest_read(
        &mut self,
        item: TyId,
        latest: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let Some(arc_decl) = self.p.core_decl("Arc") else {
            self.gap(n, "latest.read without the prelude's Arc is not built");
            return None;
        };
        let holder = self.t.mk(TyKind::Adt(arc_decl, vec![item]));
        let id = self.runtime_type(holder, n)?;
        let handle = self.runtime_handle(latest, n);
        let [node, ..] =
            self.runtime_row(RtOp::LatestRead { item: id }, &[Arg::Value(handle)], n)?;
        self.runtime_carrier(result, node, n)
    }

    pub(super) fn runtime_posted(
        &mut self,
        op: PostedOp,
        types: &[TyId],
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        match op {
            PostedOp::New => self.runtime_posted_new(types[0], vals[0], result, n),
            PostedOp::Reader => self.clone_handle(RtOp::PostedReader, vals[0]?, result, n),
            PostedOp::Publish => self.runtime_posted_publish(types[0], vals[0]?, vals[1], n),
            PostedOp::Read => self.runtime_posted_read(types[0], vals[0]?, result, n),
            PostedOp::ReadIfNewer => {
                self.runtime_posted_read_if_newer(types[0], vals[0]?, vals[1]?, result, n)
            }
        }
    }

    fn runtime_posted_new(
        &mut self,
        item: TyId,
        first: Option<ValueId>,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.runtime_type(item, n)?;
        let node = self.runtime_handle(first?, n);
        let requested = self.konst(
            Ty::Scalar(Scalar::U64),
            hirsel_core_layout::charge::POSTED_ROOT,
            n,
        )?;
        let [publisher, reader, available, ..] =
            self.runtime_row(RtOp::PostedNew { item: id }, &[Arg::Value(node)], n)?;
        let pub_ty = self.b.values[publisher.index()];
        let ok = self.runtime_nonzero(pub_ty, publisher, n)?;
        self.runtime_admitted(result, ok, [requested, available], n, |cx, to| {
            cx.consume(first, n);
            let TyKind::Tuple(types) = cx.t.kind(result).clone() else {
                return;
            };
            for (i, (ty, handle)) in types.into_iter().zip([publisher, reader]).enumerate() {
                if let Some(field) = cx.runtime_field(to, &[Step::Field(i as u32)], ty, n) {
                    let hty = cx.b.values[handle.index()];
                    cx.runtime_store(field, &[Step::Field(0)], hty, handle, n);
                }
            }
        })
    }

    pub(super) fn runtime_posted_publish(
        &mut self,
        item: TyId,
        publisher: ValueId,
        value: Option<ValueId>,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.runtime_type(item, n)?;
        let handle = self.runtime_handle(publisher, n);
        let node = self.runtime_take_handle(value?, n);
        let [version, ..] = self.runtime_row(
            RtOp::PostedPublish { item: id },
            &[Arg::Value(handle), Arg::Value(node)],
            n,
        )?;
        self.consume(value, n);
        Some(version)
    }

    pub(super) fn runtime_posted_read(
        &mut self,
        item: TyId,
        reader: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.runtime_type(item, n)?;
        let handle = self.runtime_handle(reader, n);
        let [version, node, ..] =
            self.runtime_row(RtOp::PostedRead { item: id }, &[Arg::Value(handle)], n)?;
        let posted_id = self.runtime_type(result, n)?;
        let to = self.new_slot(PlaceTy::Declared(posted_id), n);
        self.store_posted_fields(to, version, node, n);
        let value = self.pointer(to, n);
        self.temp(result, Some(value));
        Some(value)
    }

    pub(super) fn runtime_posted_read_if_newer(
        &mut self,
        item: TyId,
        reader: ValueId,
        since: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.runtime_type(item, n)?;
        let handle = self.runtime_handle(reader, n);
        let [version, node, ..] = self.runtime_row(
            RtOp::PostedReadIfNewer { item: id },
            &[Arg::Value(handle), Arg::Value(since)],
            n,
        )?;
        let ok = self.runtime_nonzero(Ty::Scalar(Scalar::U64), version, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, posted_ty| {
                if let Some(payload) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], posted_ty, n)
                {
                    cx.store_posted_fields(payload, version, node, n);
                }
            },
            |_, _, _| {},
        )
    }

    fn store_posted_fields(&mut self, to: AddressId, version: ValueId, node: ValueId, n: NodeId) {
        self.runtime_store(to, &[Step::Field(0)], Ty::Scalar(Scalar::U64), version, n);
        let node_ty = self.b.values[node.index()];
        self.runtime_store(to, &[Step::Field(1)], node_ty, node, n);
    }
}
