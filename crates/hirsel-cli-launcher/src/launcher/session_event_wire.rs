use super::*;

impl Wire for Selection {
    fn put(&self, w: &mut Writer) {
        w.u64(self.activation);
        w.bytes(&self.assembly);
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            activation: r.u64()?,
            assembly: r.bytes()?,
        })
    }
}

impl Wire for ChildState {
    fn put(&self, w: &mut Writer) {
        self.child.put(w);
        self.phase.put(w);
        w.option(&self.selection, |w, v| v.put(w));
        w.option(&self.answer, |w, v| v.put(w));
        w.bool(self.store_accepted);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            child: Child::get(r)?,
            phase: Phase::get(r)?,
            selection: r.option(Selection::get)?,
            answer: r.option(HostReply::get)?,
            store_accepted: r.bool()?,
        })
    }
}

session_wire!(Event, "event tag", w, r;
    0 => Inventory(children, readable, cutovers) {
        w.len(children.len());
        for state in children {
            state.put(w);
        }
        w.len(readable.len());
        for g in readable {
            g.put(w);
        }
        w.len(cutovers.len());
        for (c, a) in cutovers {
            c.put(w);
            a.put(w);
        }
    } => {
        let n = r.count(4)?;
        let children = (0..n)
            .map(|_| ChildState::get(r))
            .collect::<io::Result<_>>()?;
        let n = r.count(4)?;
        let readable = (0..n).map(|_| Group::get(r)).collect::<io::Result<_>>()?;
        let n = r.count(4)?;
        let cutovers = (0..n)
            .map(|_| Ok((Child::get(r)?, Attempt::get(r)?)))
            .collect::<io::Result<_>>()?;
        Self::Inventory(children, readable, cutovers)
    },
    1 => Launched(c, phase) {
        c.put(w);
        phase.put(w);
    } => Self::Launched(Child::get(r)?, Phase::get(r)?),
    2 => Refused(c, why) {
        c.put(w);
        why.put(w);
    } => Self::Refused(Child::get(r)?, Refusal::get(r)?),
    3 => Ended(c, end) {
        c.put(w);
        end.put(w);
    } => Self::Ended(Child::get(r)?, End::get(r)?),
    4 => Arrived(g) { g.put(w); } => Self::Arrived(Group::get(r)?),
    5 => Bound(g, address) { g.put(w); w.bytes(address.as_bytes()); } => Self::Bound(Group::get(r)?, r.string()?),
    6 => BindFailed(g, why) {
        g.put(w);
        w.bytes(why.as_bytes());
    } => Self::BindFailed(Group::get(r)?, r.string()?),
    7 => Closed(g) { g.put(w); } => Self::Closed(Group::get(r)?),
    8 => Retired(g) { g.put(w); } => Self::Retired(Group::get(r)?),
    9 => Placed(c, reply) {
        c.put(w);
        reply.put(w);
    } => Self::Placed(Child::get(r)?, HostReply::get(r)?),
    10 => Fenced => Self::Fenced,
    11 => Collected(n) { w.u64(*n); } => Self::Collected(r.u64()?),
    12 => Answered(c, answer) {
        c.put(w);
        w.bytes(answer);
    } => Self::Answered(Child::get(r)?, r.bytes()?),
    13 => Need(a, keys, last) {
        a.put(w);
        put_wanted(w, keys);
        w.bool(*last);
    } => Self::Need(Attempt::get(r)?, get_wanted(r)?, r.bool()?),
    14 => Admitted(a, root, summary, display) {
        a.put(w);
        w.bytes(root);
        summary.put(w);
        w.bytes(display.as_bytes());
    } => Self::Admitted(
        Attempt::get(r)?,
        r.bytes()?,
        Summary::get(r)?,
        r.string()?,
    ),
    15 => Assembled(a, key, digest, fetch, assembly) {
        a.put(w);
        w.bytes(key);
        w.bytes(digest);
        w.u64(*fetch);
        w.u64(*assembly);
    } => Self::Assembled(Attempt::get(r)?, r.bytes()?, r.bytes()?, r.u64()?, r.u64()?),
    16 => AdmissionFailed(a, failure) {
        a.put(w);
        let (tag, why) = match failure {
            Failure::ImageFull(bound) => { w.u32(8); w.u64(*bound); return; },
            Failure::AdmissionBusy => { w.u32(9); return; },
            Failure::MissingRecipe(root) => { w.u32(10); w.bytes(root); return; },
            Failure::CodeMissing(root, why) => { w.u32(11); w.bytes(root); w.bytes(why.as_bytes()); return; },
            Failure::Denied(why) => (0, why),
            Failure::Invalid(why) => (1, why),
            Failure::Unassembled(why) => (2, why),
            Failure::Uncompiled(why) => (3, why),
            Failure::Limited(child, limit, detail) => {
                w.u32(4);
                child.put(w);
                limit.put(w);
                w.bytes(detail.as_bytes());
                return;
            }
            Failure::Red(rows) => {
                w.u32(5);
                w.strings(rows);
                return;
            }
            Failure::GateLost(why) => (6, why),
            Failure::Pack7 { row, symbol, class } => {
                w.u32(7);
                w.u32(*row);
                w.bytes(symbol.as_bytes());
                w.bytes(class.as_bytes());
                return;
            }
        };
        w.u32(tag);
        w.bytes(why.as_bytes());
    } => Self::AdmissionFailed(
        Attempt::get(r)?,
        match r.u32()? {
            0 => Failure::Denied(r.string()?),
            1 => Failure::Invalid(r.string()?),
            2 => Failure::Unassembled(r.string()?),
            3 => Failure::Uncompiled(r.string()?),
            4 => Failure::Limited(PublishChild::get(r)?, PublishLimit::get(r)?, r.string()?),
            5 => Failure::Red(r.strings()?),
            6 => Failure::GateLost(r.string()?),
            7 => Failure::Pack7 {
                row: r.u32()?,
                symbol: r.string()?,
                class: r.string()?,
            },
            8 => Failure::ImageFull(r.u64()?),
            9 => Failure::AdmissionBusy,
            10 => Failure::MissingRecipe(r.bytes()?),
            11 => Failure::CodeMissing(r.bytes()?, r.string()?),
            _ => return Err(malformed("admission failure tag")),
        },
    ),
    17 => CutoverResult(c, a, reply) {
        c.put(w);
        a.put(w);
        reply.put(w);
    } => Self::CutoverResult(Child::get(r)?, Attempt::get(r)?, HostReply::get(r)?),
    18 => RecoveredAssembly(a,k,d,f,b,proof) {
        a.put(w); w.bytes(k); w.bytes(d); w.u64(*f); w.u64(*b); w.bytes(proof);
    } => Self::RecoveredAssembly(Attempt::get(r)?,r.bytes()?,r.bytes()?,r.u64()?,r.u64()?,r.bytes()?),
    19 => StoreDeleted(name) { w.bytes(name.as_bytes()); } => Self::StoreDeleted(r.string()?),
    20 => PlacesAsked(child, n, param, frame) {
        child.put(w);
        w.u64(*n);
        w.bytes(param.as_bytes());
        w.bytes(frame);
    } => Self::PlacesAsked(Child::get(r)?, r.u64()?, r.string()?, r.bytes()?),
    21 => PlaceSought(key) { w.bytes(key.as_bytes()); } => Self::PlaceSought(r.string()?),
    22 => LinkEnded(incarnation, end) {
        w.u64(*incarnation);
        end.put(w);
    } => Self::LinkEnded(r.u64()?, End::get(r)?),
    23 => JournalConnected(session) { w.u64(*session); } => Self::JournalConnected(r.u64()?),
    24 => JournalOffered(transfer, child) {
        w.u64(*transfer);
        child.put(w);
    } => Self::JournalOffered(r.u64()?, Child::get(r)?),
    25 => JournalEnded(incarnation, end) {
        w.u64(*incarnation);
        end.put(w);
    } => Self::JournalEnded(r.u64()?, End::get(r)?),
    26 => PublishAdmitted(a, root, summary, roots) {
        a.put(w); w.bytes(root); summary.put(w); put_roots(w, roots);
    } => Self::PublishAdmitted(Attempt::get(r)?, r.bytes()?, Summary::get(r)?, get_roots(r)?),
    27 => PublishAssembled(a, key, image_bytes, recipe_bytes, describe) {
        a.put(w); w.bytes(key); w.u64(*image_bytes); w.u64(*recipe_bytes); w.bytes(describe);
    } => Self::PublishAssembled(Attempt::get(r)?, r.bytes()?, r.u64()?, r.u64()?, r.bytes()?),
    28 => TelemetryRefusedSettings => Self::TelemetryRefusedSettings,
    29 => OperatorOffer(slot, key, pairing) { w.u64(*slot); w.bytes(key); w.bool(*pairing); } => Self::OperatorOffer(r.u64()?, r.bytes()?, r.bool()?),
    30 => RestoreResult(conn, answer) { w.u64(*conn); w.bytes(answer); } => Self::RestoreResult(r.u64()?, r.bytes()?),
    31 => SeatStoreDeleted(place, generation, claim) { w.u64(*place); w.u64(*generation); w.bytes(claim); } => Self::SeatStoreDeleted(r.u64()?, r.u64()?, r.bytes()?),
    32 => AssetsNeed(a, digests, last) {
        a.put(w);
        w.len(digests.len());
        for d in digests {
            w.bytes(d);
        }
        w.bool(*last);
    } => {
        let a = Attempt::get(r)?;
        let n = r.count(4)?;
        let digests = (0..n).map(|_| r.bytes()).collect::<io::Result<_>>()?;
        Self::AssetsNeed(a, digests, r.bool()?)
    },
    33 => AssetsStaged(a, digest) { a.put(w); w.bytes(digest); }
        => Self::AssetsStaged(Attempt::get(r)?, r.bytes()?),
    35 => CapturePart(a, offset, part, last) { a.put(w); w.u64(*offset); w.bytes(part); w.bool(*last); }
        => Self::CapturePart(Attempt::get(r)?, r.u64()?, r.bytes()?, r.bool()?),
    36 => CaptureFailed(a, why) { a.put(w); w.bytes(why.as_bytes()); } => Self::CaptureFailed(Attempt::get(r)?, r.string()?),
    37 => WorkloadsSampled(conn, samples) {
        w.u64(*conn);
        w.len(samples.len());
        for sample in samples {
            sample.child.put(w);
            for value in [&sample.rss, &sample.mailbox_depth] {
                w.option(value, |w, (at, count)| {
                    w.u64(*at);
                    w.u64(*count);
                });
            }
        }
    } => {
        let conn = r.u64()?;
        let n = r.count(32)?;
        let sample_value = |r: &mut Reader<'_>| Ok((r.u64()?, r.u64()?));
        let samples = (0..n).map(|_| Ok(WorkloadSample {
            child: Child::get(r)?,
            rss: r.option(sample_value)?,
            mailbox_depth: r.option(sample_value)?,
        })).collect::<io::Result<_>>()?;
        Self::WorkloadsSampled(conn, samples)
    },
    34 => AssetsFailed(a, why) { a.put(w); w.bytes(why.as_bytes()); } => Self::AssetsFailed(Attempt::get(r)?, r.string()?),
    38 => EdgeRowsRefused(rows) {
        w.len(rows.len());
        for row in rows {
            w.bytes(row.name.as_bytes());
            w.u64(row.version);
            w.bytes(row.reason.as_bytes());
        }
    } => {
        let n = r.count(16)?;
        let rows = (0..n)
            .map(|_| Ok(EdgeRefused { name: r.string()?, version: r.u64()?, reason: r.string()? }))
            .collect::<io::Result<_>>()?;
        Self::EdgeRowsRefused(rows)
    },
    39 => CollectFailed => Self::CollectFailed,
    46 => ForkReaped(s, t, a, g) { s.put(w); t.put(w); a.put(w); w.u64(*g); }
        => Self::ForkReaped(Child::get(r)?, Group::get(r)?, Attempt::get(r)?, r.u64()?),
    41 => ForkRan(a, g, j) { a.put(w); w.u64(*g); w.bytes(j); }
        => Self::ForkRan(Attempt::get(r)?, r.u64()?, r.bytes()?),
    40 => PlaceDropped(place, incarnation) { w.u64(*place); w.u64(*incarnation); }
        => Self::PlaceDropped(r.u64()?, r.u64()?),
    42 => DevRegister(sequence, listen) { w.u64(*sequence); w.bytes(listen.as_bytes()); }
        => Self::DevRegister(r.u64()?, r.string()?),
    43 => DevLaunch(sequence, assembly, args, mode) {
        w.u64(*sequence); w.bytes(assembly); w.strings(args); mode.put(w);
    } => Self::DevLaunch(r.u64()?, r.bytes()?, r.strings()?, Mode::get(r)?),
    44 => DevAccept(sequence, child, ready) {
        w.u64(*sequence); child.put(w); ready.put(w);
    } => Self::DevAccept(r.u64()?, Child::get(r)?, PlaceReady::get(r)?),
    45 => DevEdit(sequence, child, command) {
        w.u64(*sequence); child.put(w); command.put(w);
    } => Self::DevEdit(r.u64()?, Child::get(r)?, HostCommand::get(r)?),
    47 => InstalledHubBindings(child, table) { child.put(w); w.bytes(table); }
        => Self::InstalledHubBindings(Child::get(r)?, super::mode::binding_bytes(r)?),
);
