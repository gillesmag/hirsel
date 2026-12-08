//! Pooled multi-body closure packing with recipe-level interned type, signature,
//! pointee, and instance tables. Unpacking any entry reconstructs its exact canonical
//! `HIRBODY` bytes, preserving PROG-10 content hashes bit-for-bit.
use super::*;
use hirsel_core_layout::{FuncRef, PtRef, RefMap, RefVisit, Shape, SigRef, TypeRef};
use std::collections::{HashMap, HashSet};

pub const PACK_MAGIC: &[u8] = b"HIRPACK\0\x03\x00";

enum PoolMap {
    Dense(Vec<u32>),
    Sparse(HashMap<u32, u32>),
}

impl PoolMap {
    #[inline]
    fn get(&self, pool: u32) -> Option<u32> {
        match self {
            Self::Dense(table) => table.get(pool as usize).copied().filter(|&v| v != u32::MAX),
            Self::Sparse(map) => map.get(&pool).copied(),
        }
    }
}

type TypeHooks = [Option<FuncRef>; 4];

struct PackedBody {
    hash: ContentHash,
    type_indices: Vec<u32>,
    type_hooks: Vec<(u32, TypeHooks)>,
    sig_indices: Vec<u32>,
    pointee_indices: Vec<u32>,
    inst_indices: Vec<u32>,
    statics_bytes: Vec<u8>,
    functions_bytes: Vec<u8>,
    annex_bytes: Vec<u8>,
}

/// Builds a pooled closure chunk from canonical `(body_hash, HIRBODY, HIRANNEX)` tuples.
#[derive(Default)]
pub struct PackedClosureBuilder {
    types: Vec<Shape>,
    singleton_types: HashMap<Shape, u32>,
    scc_groups: HashMap<(Vec<Shape>, Vec<Signature>, Vec<Pointee>), (Vec<u32>, Vec<u32>, Vec<u32>)>,
    signatures: Vec<Signature>,
    sig_map: HashMap<Signature, u32>,
    pointees: Vec<Pointee>,
    pt_map: HashMap<Pointee, u32>,
    instances: Vec<(InstanceKey, Vec<ContentHash>)>,
    inst_map: HashMap<(InstanceKey, Vec<ContentHash>), u32>,
    bodies: Vec<PackedBody>,
}

impl PackedClosureBuilder {
    pub fn is_empty(&self) -> bool {
        self.bodies.is_empty()
    }

    pub fn len(&self) -> usize {
        self.bodies.len()
    }

    /// Intern one canonical `HIRBODY` and its canonical `HIRANNEX` into this chunk.
    pub fn add_body(
        &mut self,
        hash: ContentHash,
        body_bytes: &[u8],
        annex_bytes: &[u8],
    ) -> DecodeResult<()> {
        let listed = crate::decode::DecodeBudget::listed(body_bytes.len());
        let budget = listed.debit();
        let mut input = Read::new(body_bytes, BODY_MAGIC, &budget)?;
        let mut local_types: Vec<Shape> = Wire::read(&mut input)?;
        let local_sigs: Vec<Signature> = Wire::read(&mut input)?;
        let local_pointees: Vec<Pointee> = Wire::read(&mut input)?;
        let statics_start = body_bytes.len() - input.remaining().len();
        let static_count = input.count()?;
        let _ = input.read_vec(static_count, Read::static_data)?;
        let statics_end = body_bytes.len() - input.remaining().len();
        let statics_bytes = body_bytes[statics_start..statics_end].to_vec();
        let local_instances: Vec<InstanceKey> = Wire::read(&mut input)?;
        let local_closures = std::mem::take(&mut input.instance_closures);
        let functions_bytes = input.remaining().to_vec();

        let mut type_hooks = Vec::new();
        for (i, shape) in local_types.iter_mut().enumerate() {
            let hooks = [
                shape.finalizer.take(),
                shape.clone.take(),
                shape.codec.take(),
                shape.key_codec.take(),
            ];
            if hooks.iter().any(Option::is_some) {
                type_hooks.push((i as u32, hooks));
            }
        }

        let (type_indices, sig_indices, pointee_indices) =
            self.intern_tables(&local_types, &local_sigs, &local_pointees);

        let mut inst_indices = Vec::with_capacity(local_instances.len());
        for (mut key, closures) in local_instances.into_iter().zip(local_closures) {
            for arg in &mut key.arguments {
                arg.0 = type_indices[arg.index()];
            }
            let entry = (key, closures);
            let idx = match self.inst_map.get(&entry) {
                Some(&idx) => idx,
                None => {
                    let idx = self.instances.len() as u32;
                    self.inst_map.insert(entry.clone(), idx);
                    self.instances.push(entry);
                    idx
                }
            };
            inst_indices.push(idx);
        }

        self.bodies.push(PackedBody {
            hash,
            type_indices,
            type_hooks,
            sig_indices,
            pointee_indices,
            inst_indices,
            statics_bytes,
            functions_bytes,
            annex_bytes: annex_bytes.to_vec(),
        });
        Ok(())
    }

    fn intern_tables(
        &mut self,
        local_types: &[Shape],
        local_sigs: &[Signature],
        local_pointees: &[Pointee],
    ) -> (Vec<u32>, Vec<u32>, Vec<u32>) {
        let nt = local_types.len();
        let ns = local_sigs.len();
        let np = local_pointees.len();
        if nt == 0 && ns == 0 && np == 0 {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        let mut edges = vec![Vec::new(); nt + ns + np];
        struct EdgeCollector<'a> {
            nt: usize,
            ns: usize,
            out: &'a mut Vec<usize>,
        }
        impl RefVisit for EdgeCollector<'_> {
            fn ty(&mut self, ty: TypeRef) {
                self.out.push(ty.index());
            }
            fn sig(&mut self, sig: SigRef) {
                self.out.push(self.nt + sig.index());
            }
            fn pointee(&mut self, pt: PtRef) {
                self.out.push(self.nt + self.ns + pt.index());
            }
        }
        for (u, shape) in local_types.iter().enumerate() {
            shape.for_each_ref(&mut EdgeCollector {
                nt,
                ns,
                out: &mut edges[u],
            });
        }
        for (s, sig) in local_sigs.iter().enumerate() {
            let out = &mut edges[nt + s];
            for param in &sig.params {
                match *param {
                    Param::Value(Ty::Ptr(pt)) => out.push(nt + ns + pt.index()),
                    Param::Address {
                        place: PlaceTy::Declared(t),
                        ..
                    } => out.push(t.index()),
                    Param::Address {
                        place: PlaceTy::Value(Ty::Ptr(pt)),
                        ..
                    } => out.push(nt + ns + pt.index()),
                    _ => {}
                }
            }
            for &res in &sig.results {
                if let Ty::Ptr(pt) = res {
                    out.push(nt + ns + pt.index());
                }
            }
            if let Some(dest) = sig.dest {
                out.push(dest.index());
            }
        }
        for (p, pt) in local_pointees.iter().enumerate() {
            pt.for_each_ref(&mut EdgeCollector {
                nt,
                ns,
                out: &mut edges[nt + ns + p],
            });
        }
        let sccs = tarjan_sccs(&edges);
        let mut local_type_to_pool = vec![0u32; nt];
        let mut local_sig_to_pool = vec![0u32; ns];
        let mut local_pt_to_pool = vec![0u32; np];
        let mut used_types_in_body = HashSet::with_capacity(nt);
        let mut used_sigs_in_body = HashSet::with_capacity(ns);
        let mut used_pts_in_body = HashSet::with_capacity(np);

        struct PoolRemap<'a> {
            types: &'a [u32],
            sigs: &'a [u32],
            pts: &'a [u32],
        }
        impl RefMap for PoolRemap<'_> {
            fn ty(&mut self, r: TypeRef) -> TypeRef {
                TypeRef(self.types[r.index()])
            }
            fn sig(&mut self, s: SigRef) -> SigRef {
                SigRef(self.sigs[s.index()])
            }
            fn pointee(&mut self, p: PtRef) -> PtRef {
                PtRef(self.pts[p.index()])
            }
        }

        for scc in sccs {
            let cyclic = scc.len() > 1 || edges[scc[0]].contains(&scc[0]);
            if !cyclic {
                let node = scc[0];
                let mut remap = PoolRemap {
                    types: &local_type_to_pool,
                    sigs: &local_sig_to_pool,
                    pts: &local_pt_to_pool,
                };
                if node < nt {
                    let mut shape = local_types[node].clone();
                    shape.map_refs(&mut remap);
                    let pool_id = match self.singleton_types.get(&shape) {
                        Some(&id) if !used_types_in_body.contains(&id) => id,
                        _ => {
                            let id = self.types.len() as u32;
                            self.singleton_types.entry(shape.clone()).or_insert(id);
                            self.types.push(shape);
                            id
                        }
                    };
                    local_type_to_pool[node] = pool_id;
                    used_types_in_body.insert(pool_id);
                } else if node < nt + ns {
                    let s = node - nt;
                    let mut sig = local_sigs[s].clone();
                    remap_signature_with(
                        &mut sig,
                        |t| local_type_to_pool[t as usize],
                        |p| local_pt_to_pool[p as usize],
                    );
                    let pool_id = match self.sig_map.get(&sig) {
                        Some(&id) if !used_sigs_in_body.contains(&id) => id,
                        _ => {
                            let id = self.signatures.len() as u32;
                            self.sig_map.entry(sig.clone()).or_insert(id);
                            self.signatures.push(sig);
                            id
                        }
                    };
                    local_sig_to_pool[s] = pool_id;
                    used_sigs_in_body.insert(pool_id);
                } else {
                    let p = node - nt - ns;
                    let mut pt = local_pointees[p].clone();
                    pt.map_refs(&mut remap);
                    let pool_id = match self.pt_map.get(&pt) {
                        Some(&id) if !used_pts_in_body.contains(&id) => id,
                        _ => {
                            let id = self.pointees.len() as u32;
                            self.pt_map.entry(pt.clone()).or_insert(id);
                            self.pointees.push(pt);
                            id
                        }
                    };
                    local_pt_to_pool[p] = pool_id;
                    used_pts_in_body.insert(pool_id);
                }
                continue;
            }

            let mut scc_types: Vec<usize> = scc.iter().copied().filter(|&n| n < nt).collect();
            let scc_sig_set: HashSet<usize> = scc
                .iter()
                .copied()
                .filter(|&n| n >= nt && n < nt + ns)
                .map(|n| n - nt)
                .collect();
            let scc_pt_set: HashSet<usize> = scc
                .iter()
                .copied()
                .filter(|&n| n >= nt + ns)
                .map(|n| n - nt - ns)
                .collect();
            scc_types.sort_by(|&a, &b| {
                local_types[a]
                    .name
                    .cmp(&local_types[b].name)
                    .then(a.cmp(&b))
            });
            let mut scc_sigs = Vec::with_capacity(scc_sig_set.len());
            let mut seen_scc_sigs = HashSet::with_capacity(scc_sig_set.len());
            let mut scc_pts = Vec::with_capacity(scc_pt_set.len());
            let mut seen_scc_pts = HashSet::with_capacity(scc_pt_set.len());
            struct SccOrder<'a> {
                local_sigs: &'a [Signature],
                local_pts: &'a [Pointee],
                sig_set: &'a HashSet<usize>,
                seen_sigs: &'a mut HashSet<usize>,
                sigs: &'a mut Vec<usize>,
                pt_set: &'a HashSet<usize>,
                seen_pts: &'a mut HashSet<usize>,
                pts: &'a mut Vec<usize>,
            }
            impl RefVisit for SccOrder<'_> {
                fn ty(&mut self, _: TypeRef) {}
                fn sig(&mut self, s: SigRef) {
                    let idx = s.index();
                    if self.sig_set.contains(&idx) && self.seen_sigs.insert(idx) {
                        self.sigs.push(idx);
                        let sig = &self.local_sigs[idx];
                        for param in &sig.params {
                            match *param {
                                Param::Value(Ty::Ptr(pt))
                                | Param::Address {
                                    place: PlaceTy::Value(Ty::Ptr(pt)),
                                    ..
                                } => self.pointee(pt),
                                _ => {}
                            }
                        }
                        for &res in &sig.results {
                            if let Ty::Ptr(pt) = res {
                                self.pointee(pt);
                            }
                        }
                    }
                }
                fn pointee(&mut self, p: PtRef) {
                    let idx = p.index();
                    if self.pt_set.contains(&idx) && self.seen_pts.insert(idx) {
                        self.pts.push(idx);
                        self.local_pts[idx].for_each_ref(self);
                    }
                }
            }
            for &u in &scc_types {
                local_types[u].for_each_ref(&mut SccOrder {
                    local_sigs,
                    local_pts: local_pointees,
                    sig_set: &scc_sig_set,
                    seen_sigs: &mut seen_scc_sigs,
                    sigs: &mut scc_sigs,
                    pt_set: &scc_pt_set,
                    seen_pts: &mut seen_scc_pts,
                    pts: &mut scc_pts,
                });
            }
            if scc_sigs.len() < scc_sig_set.len() {
                let mut rest: Vec<usize> = scc_sig_set
                    .iter()
                    .copied()
                    .filter(|s| !seen_scc_sigs.contains(s))
                    .collect();
                rest.sort_unstable();
                scc_sigs.extend(rest);
            }
            if scc_pts.len() < scc_pt_set.len() {
                let mut rest: Vec<usize> = scc_pt_set
                    .iter()
                    .copied()
                    .filter(|p| !seen_scc_pts.contains(p))
                    .collect();
                rest.sort_unstable();
                scc_pts.extend(rest);
            }

            let mut in_scc_type = HashMap::with_capacity(scc_types.len());
            for (pos, &u) in scc_types.iter().enumerate() {
                in_scc_type.insert(u, pos as u32);
            }
            let mut in_scc_sig = HashMap::with_capacity(scc_sigs.len());
            for (pos, &s) in scc_sigs.iter().enumerate() {
                in_scc_sig.insert(s, pos as u32);
            }
            let mut in_scc_pt = HashMap::with_capacity(scc_pts.len());
            for (pos, &p) in scc_pts.iter().enumerate() {
                in_scc_pt.insert(p, pos as u32);
            }

            struct KeyRemap<'a> {
                in_type: &'a HashMap<usize, u32>,
                in_sig: &'a HashMap<usize, u32>,
                in_pt: &'a HashMap<usize, u32>,
                types: &'a [u32],
                sigs: &'a [u32],
                pts: &'a [u32],
            }
            impl RefMap for KeyRemap<'_> {
                fn ty(&mut self, r: TypeRef) -> TypeRef {
                    match self.in_type.get(&r.index()) {
                        Some(&pos) => TypeRef(u32::MAX - pos),
                        None => TypeRef(self.types[r.index()]),
                    }
                }
                fn sig(&mut self, s: SigRef) -> SigRef {
                    match self.in_sig.get(&s.index()) {
                        Some(&pos) => SigRef(u32::MAX - pos),
                        None => SigRef(self.sigs[s.index()]),
                    }
                }
                fn pointee(&mut self, p: PtRef) -> PtRef {
                    match self.in_pt.get(&p.index()) {
                        Some(&pos) => PtRef(u32::MAX - pos),
                        None => PtRef(self.pts[p.index()]),
                    }
                }
            }
            let mut key_remap = KeyRemap {
                in_type: &in_scc_type,
                in_sig: &in_scc_sig,
                in_pt: &in_scc_pt,
                types: &local_type_to_pool,
                sigs: &local_sig_to_pool,
                pts: &local_pt_to_pool,
            };

            let mut key_types = Vec::with_capacity(scc_types.len());
            for &u in &scc_types {
                let mut shape = local_types[u].clone();
                shape.map_refs(&mut key_remap);
                key_types.push(shape);
            }
            let mut key_sigs = Vec::with_capacity(scc_sigs.len());
            for &s in &scc_sigs {
                let mut sig = local_sigs[s].clone();
                remap_signature_with(
                    &mut sig,
                    |t| match in_scc_type.get(&(t as usize)) {
                        Some(&pos) => u32::MAX - pos,
                        None => local_type_to_pool[t as usize],
                    },
                    |p| match in_scc_pt.get(&(p as usize)) {
                        Some(&pos) => u32::MAX - pos,
                        None => local_pt_to_pool[p as usize],
                    },
                );
                key_sigs.push(sig);
            }
            let mut key_pts = Vec::with_capacity(scc_pts.len());
            for &p in &scc_pts {
                let mut pt = local_pointees[p].clone();
                pt.map_refs(&mut key_remap);
                key_pts.push(pt);
            }
            let key = (key_types, key_sigs, key_pts);
            let (type_pool_ids, sig_pool_ids, pt_pool_ids) = match self.scc_groups.get(&key) {
                Some((t_ids, s_ids, p_ids))
                    if t_ids.iter().all(|id| !used_types_in_body.contains(id))
                        && s_ids.iter().all(|id| !used_sigs_in_body.contains(id))
                        && p_ids.iter().all(|id| !used_pts_in_body.contains(id)) =>
                {
                    (t_ids.clone(), s_ids.clone(), p_ids.clone())
                }
                _ => {
                    let type_base = self.types.len() as u32;
                    let sig_base = self.signatures.len() as u32;
                    let pt_base = self.pointees.len() as u32;
                    let t_ids: Vec<u32> = (0..scc_types.len() as u32)
                        .map(|pos| type_base + pos)
                        .collect();
                    let s_ids: Vec<u32> = (0..scc_sigs.len() as u32)
                        .map(|pos| sig_base + pos)
                        .collect();
                    let p_ids: Vec<u32> =
                        (0..scc_pts.len() as u32).map(|pos| pt_base + pos).collect();
                    struct ResolveRemap {
                        t_len: u32,
                        t_base: u32,
                        s_len: u32,
                        s_base: u32,
                        p_len: u32,
                        p_base: u32,
                    }
                    impl RefMap for ResolveRemap {
                        fn ty(&mut self, r: TypeRef) -> TypeRef {
                            if r.0 > u32::MAX - self.t_len {
                                TypeRef(self.t_base + (u32::MAX - r.0))
                            } else {
                                r
                            }
                        }
                        fn sig(&mut self, s: SigRef) -> SigRef {
                            if s.0 > u32::MAX - self.s_len {
                                SigRef(self.s_base + (u32::MAX - s.0))
                            } else {
                                s
                            }
                        }
                        fn pointee(&mut self, p: PtRef) -> PtRef {
                            if p.0 > u32::MAX - self.p_len {
                                PtRef(self.p_base + (u32::MAX - p.0))
                            } else {
                                p
                            }
                        }
                    }
                    let mut resolve = ResolveRemap {
                        t_len: scc_types.len() as u32,
                        t_base: type_base,
                        s_len: scc_sigs.len() as u32,
                        s_base: sig_base,
                        p_len: scc_pts.len() as u32,
                        p_base: pt_base,
                    };
                    for mut shape in key.0.clone() {
                        shape.map_refs(&mut resolve);
                        self.types.push(shape);
                    }
                    for mut sig in key.1.clone() {
                        remap_signature_with(
                            &mut sig,
                            |t| {
                                if t > u32::MAX - resolve.t_len {
                                    resolve.t_base + (u32::MAX - t)
                                } else {
                                    t
                                }
                            },
                            |p| {
                                if p > u32::MAX - resolve.p_len {
                                    resolve.p_base + (u32::MAX - p)
                                } else {
                                    p
                                }
                            },
                        );
                        self.signatures.push(sig);
                    }
                    for mut pt in key.2.clone() {
                        pt.map_refs(&mut resolve);
                        self.pointees.push(pt);
                    }
                    self.scc_groups
                        .entry(key)
                        .or_insert_with(|| (t_ids.clone(), s_ids.clone(), p_ids.clone()));
                    (t_ids, s_ids, p_ids)
                }
            };
            for (&u, id) in scc_types.iter().zip(type_pool_ids) {
                local_type_to_pool[u] = id;
                used_types_in_body.insert(id);
            }
            for (&s, id) in scc_sigs.iter().zip(sig_pool_ids) {
                local_sig_to_pool[s] = id;
                used_sigs_in_body.insert(id);
            }
            for (&p, id) in scc_pts.iter().zip(pt_pool_ids) {
                local_pt_to_pool[p] = id;
                used_pts_in_body.insert(id);
            }
        }
        (local_type_to_pool, local_sig_to_pool, local_pt_to_pool)
    }

    /// Encode this chunk canonically with entries sorted by ascending `body_hash`.
    pub fn encode(mut self) -> Vec<u8> {
        self.bodies.sort_unstable_by_key(|body| body.hash);
        let empty = Module::default();
        let mut order = ModuleOrder::new(&empty);
        let mut out = Write::raw_writer(&mut order);
        out.raw(PACK_MAGIC);
        out.count(self.types.len());
        for shape in &self.types {
            shape.write(&mut out);
        }
        out.count(self.signatures.len());
        for sig in &self.signatures {
            sig.write(&mut out);
        }
        out.count(self.pointees.len());
        for pt in &self.pointees {
            pt.write(&mut out);
        }
        out.count(self.instances.len());
        for (key, closures) in &self.instances {
            wire::shape::write_raw_instance(key, closures, &mut out);
        }
        out.count(self.bodies.len());
        for body in &self.bodies {
            body.hash.write(&mut out);
            out.count(body.type_indices.len());
            for &idx in &body.type_indices {
                out.count(idx as usize);
            }
            out.count(body.type_hooks.len());
            for &(local, hooks) in &body.type_hooks {
                out.count(local as usize);
                let mask = u8::from(hooks[0].is_some())
                    | (u8::from(hooks[1].is_some()) << 1)
                    | (u8::from(hooks[2].is_some()) << 2)
                    | (u8::from(hooks[3].is_some()) << 3);
                mask.write(&mut out);
                for hook in hooks.into_iter().flatten() {
                    out.count(hook.0 as usize);
                }
            }
            out.count(body.sig_indices.len());
            for &idx in &body.sig_indices {
                out.count(idx as usize);
            }
            out.count(body.pointee_indices.len());
            for &idx in &body.pointee_indices {
                out.count(idx as usize);
            }
            out.count(body.inst_indices.len());
            for &idx in &body.inst_indices {
                out.count(idx as usize);
            }
            out.count(body.statics_bytes.len());
            out.raw(&body.statics_bytes);
            out.count(body.functions_bytes.len());
            out.raw(&body.functions_bytes);
            out.count(body.annex_bytes.len());
            out.raw(&body.annex_bytes);
        }
        out.bytes
    }
}

/// Decoded shared pools and body entries for one packed closure chunk.
pub struct PackedClosure {
    types: Vec<Shape>,
    signatures: Vec<Signature>,
    pointees: Vec<Pointee>,
    instances: Vec<(InstanceKey, Vec<ContentHash>)>,
    bodies: Vec<PackedBody>,
}

impl PackedClosure {
    pub fn decode(bytes: &[u8], budget: &Debit<'_>) -> DecodeResult<Self> {
        let mut input = Read::new(bytes, PACK_MAGIC, budget)?;
        let types: Vec<Shape> = Wire::read(&mut input)?;
        let signatures: Vec<Signature> = Wire::read(&mut input)?;
        let pointees: Vec<Pointee> = Wire::read(&mut input)?;
        let inst_keys: Vec<InstanceKey> = Wire::read(&mut input)?;
        let inst_closures = std::mem::take(&mut input.instance_closures);
        if inst_keys.len() != inst_closures.len() {
            return Err(wire::invalid("packed instance closures count mismatch"));
        }
        let type_len = types.len();
        let sig_len = signatures.len();
        let pt_len = pointees.len();
        struct Bounds {
            types: usize,
            sigs: usize,
            pts: usize,
            oob: bool,
        }
        impl RefVisit for Bounds {
            fn ty(&mut self, r: TypeRef) {
                if r.index() >= self.types {
                    self.oob = true;
                }
            }
            fn sig(&mut self, s: SigRef) {
                if s.index() >= self.sigs {
                    self.oob = true;
                }
            }
            fn pointee(&mut self, p: PtRef) {
                if p.index() >= self.pts {
                    self.oob = true;
                }
            }
        }
        for shape in &types {
            if shape.finalizer.is_some()
                || shape.clone.is_some()
                || shape.codec.is_some()
                || shape.key_codec.is_some()
            {
                return Err(wire::invalid("packed type pool row carries hooks"));
            }
            let mut bounds = Bounds {
                types: type_len,
                sigs: sig_len,
                pts: pt_len,
                oob: false,
            };
            shape.for_each_ref(&mut bounds);
            if bounds.oob {
                return Err(wire::invalid("packed type pool reference out of bounds"));
            }
        }
        for sig in &signatures {
            let valid = sig.params.iter().all(|param| match *param {
                Param::Value(Ty::Ptr(pt)) => pt.index() < pt_len,
                Param::Address {
                    place: PlaceTy::Declared(t),
                    ..
                } => t.index() < type_len,
                Param::Address {
                    place: PlaceTy::Value(Ty::Ptr(pt)),
                    ..
                } => pt.index() < pt_len,
                _ => true,
            }) && sig.results.iter().all(|res| match *res {
                Ty::Ptr(pt) => pt.index() < pt_len,
                _ => true,
            }) && sig.dest.is_none_or(|t| t.index() < type_len);
            if !valid {
                return Err(wire::invalid(
                    "packed signature pool reference out of bounds",
                ));
            }
        }
        for pt in &pointees {
            let mut bounds = Bounds {
                types: type_len,
                sigs: sig_len,
                pts: pt_len,
                oob: false,
            };
            pt.for_each_ref(&mut bounds);
            if bounds.oob {
                return Err(wire::invalid("packed pointee pool reference out of bounds"));
            }
        }
        let mut instances = Vec::new();
        budget.reserve(&mut instances, inst_keys.len())?;
        for (key, closures) in inst_keys.into_iter().zip(inst_closures) {
            if key.arguments.iter().any(|t| t.index() >= type_len) {
                return Err(wire::invalid(
                    "packed instance pool type reference out of bounds",
                ));
            }
            instances.push((key, closures));
        }
        let inst_len = instances.len();
        let body_count = input.count()?;
        let mut prev_hash: Option<ContentHash> = None;
        let bodies = input.read_vec(body_count, |input| {
            let hash: ContentHash = Wire::read(input)?;
            if prev_hash.is_some_and(|prev| prev >= hash) {
                return Err(wire::invalid("unordered packed body hashes"));
            }
            prev_hash = Some(hash);
            let type_count = input.count()?;
            let type_indices = input.read_vec(type_count, |input| {
                let idx = input.index()?;
                if (idx as usize) >= type_len {
                    return Err(wire::invalid("packed body type index out of bounds"));
                }
                Ok(idx)
            })?;
            let hook_count = input.count()?;
            let mut prev_local: Option<u32> = None;
            let type_hooks = input.read_vec(hook_count, |input| {
                let local = input.index()?;
                if (local as usize) >= type_indices.len()
                    || prev_local.is_some_and(|prev| prev >= local)
                {
                    return Err(wire::invalid("invalid packed type hook index"));
                }
                prev_local = Some(local);
                let mask = u8::read(input)?;
                if mask == 0 || mask > 15 {
                    return Err(wire::invalid("invalid packed type hook mask"));
                }
                let mut hooks = [None; 4];
                for (bit, slot) in hooks.iter_mut().enumerate() {
                    if mask & (1 << bit) != 0 {
                        *slot = Some(FuncRef(input.index()?));
                    }
                }
                Ok((local, hooks))
            })?;
            let sig_count = input.count()?;
            let sig_indices = input.read_vec(sig_count, |input| {
                let idx = input.index()?;
                if (idx as usize) >= sig_len {
                    return Err(wire::invalid("packed body signature index out of bounds"));
                }
                Ok(idx)
            })?;
            let pt_count = input.count()?;
            let pointee_indices = input.read_vec(pt_count, |input| {
                let idx = input.index()?;
                if (idx as usize) >= pt_len {
                    return Err(wire::invalid("packed body pointee index out of bounds"));
                }
                Ok(idx)
            })?;
            let inst_count = input.count()?;
            let inst_indices = input.read_vec(inst_count, |input| {
                let idx = input.index()?;
                if (idx as usize) >= inst_len {
                    return Err(wire::invalid("packed body instance index out of bounds"));
                }
                Ok(idx)
            })?;
            let statics_len = input.count()?;
            let statics_slice = input.take(statics_len)?;
            input.budget.charge_bytes(statics_len)?;
            let statics_bytes = statics_slice.to_vec();
            let functions_len = input.count()?;
            let functions_slice = input.take(functions_len)?;
            input.budget.charge_bytes(functions_len)?;
            let functions_bytes = functions_slice.to_vec();
            let annex_len = input.count()?;
            let annex_slice = input.take(annex_len)?;
            input.budget.charge_bytes(annex_len)?;
            let annex_bytes = annex_slice.to_vec();
            Ok(PackedBody {
                hash,
                type_indices,
                type_hooks,
                sig_indices,
                pointee_indices,
                inst_indices,
                statics_bytes,
                functions_bytes,
                annex_bytes,
            })
        })?;
        input.end()?;
        Ok(Self {
            types,
            signatures,
            pointees,
            instances,
            bodies,
        })
    }

    pub fn len(&self) -> usize {
        self.bodies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bodies.is_empty()
    }

    pub fn body_hash(&self, index: usize) -> ContentHash {
        self.bodies[index].hash
    }

    pub fn find_body(&self, hash: ContentHash) -> Option<usize> {
        self.bodies
            .binary_search_by_key(&hash, |body| body.hash)
            .ok()
    }

    pub fn annex_bytes(&self, index: usize) -> &[u8] {
        &self.bodies[index].annex_bytes
    }

    fn build_pool_map(
        pool_len: usize,
        indices: &[u32],
        dup_err: Option<&'static str>,
        scratch: &Debit<'_>,
    ) -> DecodeResult<PoolMap> {
        if pool_len == 0 {
            return Ok(PoolMap::Dense(Vec::new()));
        }
        if pool_len <= 65_536 {
            let table_bytes = pool_len.saturating_mul(std::mem::size_of::<u32>());
            scratch.charge_bytes(table_bytes)?;
            let mut table = vec![u32::MAX; pool_len];
            for (local, &pool) in indices.iter().enumerate() {
                let slot = &mut table[pool as usize];
                if *slot != u32::MAX {
                    if let Some(err) = dup_err {
                        return Err(wire::invalid(err));
                    }
                    continue;
                }
                *slot = local as u32;
            }
            Ok(PoolMap::Dense(table))
        } else {
            let map_bytes = indices
                .len()
                .saturating_mul(std::mem::size_of::<(u32, u32)>())
                .saturating_mul(4);
            scratch.charge_bytes(map_bytes)?;
            let mut map = HashMap::with_capacity(indices.len());
            for (local, &pool) in indices.iter().enumerate() {
                if map.contains_key(&pool) {
                    if let Some(err) = dup_err {
                        return Err(wire::invalid(err));
                    }
                    continue;
                }
                map.insert(pool, local as u32);
            }
            Ok(PoolMap::Sparse(map))
        }
    }

    /// Directly reconstruct an assembly `Module` from the already-decoded pools
    /// without re-serializing and re-parsing `HIRBODY` type/signature/pointee/instance tables.
    pub fn unpack_module(&self, index: usize) -> DecodeResult<Module> {
        let entry = &self.bodies[index];
        let listed = crate::decode::DecodeBudget::listed(
            entry.statics_bytes.len() + entry.functions_bytes.len(),
        );
        let budget = listed.debit();
        let pool_to_local = Self::build_pool_map(
            self.types.len(),
            &entry.type_indices,
            Some("duplicate packed type pool index in body"),
            &budget,
        )?;
        let sig_pool_to_local =
            Self::build_pool_map(self.signatures.len(), &entry.sig_indices, None, &budget)?;
        let pt_pool_to_local =
            Self::build_pool_map(self.pointees.len(), &entry.pointee_indices, None, &budget)?;
        struct UnpackRemap<'a> {
            types: &'a PoolMap,
            sigs: &'a PoolMap,
            pts: &'a PoolMap,
            missing: bool,
        }
        impl RefMap for UnpackRemap<'_> {
            fn ty(&mut self, r: TypeRef) -> TypeRef {
                match self.types.get(r.0) {
                    Some(local) => TypeRef(local),
                    None => {
                        self.missing = true;
                        r
                    }
                }
            }
            fn sig(&mut self, s: SigRef) -> SigRef {
                match self.sigs.get(s.0) {
                    Some(local) => SigRef(local),
                    None => {
                        self.missing = true;
                        s
                    }
                }
            }
            fn pointee(&mut self, p: PtRef) -> PtRef {
                match self.pts.get(p.0) {
                    Some(local) => PtRef(local),
                    None => {
                        self.missing = true;
                        p
                    }
                }
            }
        }
        let mut types = Vec::with_capacity(entry.type_indices.len());
        let mut hook_cursor = 0usize;
        for (local, &pool_idx) in entry.type_indices.iter().enumerate() {
            let mut shape = self.types[pool_idx as usize].clone();
            let mut remap = UnpackRemap {
                types: &pool_to_local,
                sigs: &sig_pool_to_local,
                pts: &pt_pool_to_local,
                missing: false,
            };
            shape.map_refs(&mut remap);
            if remap.missing {
                return Err(wire::invalid("packed type references unmapped pool entry"));
            }
            if let Some(&(hook_local, hooks)) = entry.type_hooks.get(hook_cursor)
                && hook_local as usize == local
            {
                hook_cursor += 1;
                shape.finalizer = hooks[0];
                shape.clone = hooks[1];
                shape.codec = hooks[2];
                shape.key_codec = hooks[3];
            }
            types.push(std::sync::Arc::new(shape));
        }
        let mut signatures = Vec::with_capacity(entry.sig_indices.len());
        for &pool_idx in &entry.sig_indices {
            let mut sig = self.signatures[pool_idx as usize].clone();
            if !remap_signature_checked(
                &mut sig,
                |pool| pool_to_local.get(pool),
                |pool| pt_pool_to_local.get(pool),
            ) {
                return Err(wire::invalid(
                    "packed signature references unmapped pool entry",
                ));
            }
            signatures.push(sig);
        }
        let mut pointees = Vec::with_capacity(entry.pointee_indices.len());
        for &pool_idx in &entry.pointee_indices {
            let mut pt = self.pointees[pool_idx as usize].clone();
            let mut remap = UnpackRemap {
                types: &pool_to_local,
                sigs: &sig_pool_to_local,
                pts: &pt_pool_to_local,
                missing: false,
            };
            pt.map_refs(&mut remap);
            if remap.missing {
                return Err(wire::invalid(
                    "packed pointee references unmapped pool entry",
                ));
            }
            pointees.push(pt);
        }
        let mut statics_in = Read::raw(&entry.statics_bytes, &budget);
        let static_count = statics_in.count()?;
        let statics = statics_in.read_vec(static_count, Read::static_data)?;
        let mut instances = Vec::with_capacity(entry.inst_indices.len());
        for &pool_idx in &entry.inst_indices {
            let (base_key, _) = &self.instances[pool_idx as usize];
            let mut key = base_key.clone();
            for arg in &mut key.arguments {
                let Some(local) = pool_to_local.get(arg.0) else {
                    return Err(wire::invalid(
                        "packed instance references unmapped pool type",
                    ));
                };
                arg.0 = local;
            }
            instances.push(key);
        }
        let mut funcs_in = Read::raw(&entry.functions_bytes, &budget);
        let func_count = funcs_in.count()?;
        let functions = funcs_in.read_vec(func_count, row_pool::read_function)?;
        let module = Module {
            types,
            signatures,
            pointees,
            statics,
            instances,
            functions,
            ..Module::default()
        };
        statics_in.check_globals(&module)?;
        statics_in.end()?;
        funcs_in.check_globals(&module)?;
        funcs_in.end()?;
        Ok(module)
    }

    /// Reconstruct the canonical `HIRBODY` bytes, or return `None` if their length
    /// differs from the recipe's `expected_len`. The caller funds the returned buffer.
    pub fn unpack_body(
        &self,
        index: usize,
        expected_len: u64,
        scratch: &Debit<'_>,
    ) -> DecodeResult<Option<Vec<u8>>> {
        let entry = &self.bodies[index];
        let expected_len = usize::try_from(expected_len)
            .map_err(|_| DecodeError::Limit(scratch.bytes_overflow()))?;
        let output = scratch.scratch();
        let empty = Module::default();
        let mut order = ModuleOrder::new(&empty);
        let mut out = Write::raw_writer(&mut order);
        output.reserve(&mut out.bytes, expected_len)?;
        out.raw_limit = Some(expected_len);
        let map_scratch = scratch.scratch();
        let pool_to_local = Self::build_pool_map(
            self.types.len(),
            &entry.type_indices,
            Some("duplicate packed type pool index in body"),
            &map_scratch,
        )?;
        let sig_pool_to_local = Self::build_pool_map(
            self.signatures.len(),
            &entry.sig_indices,
            None,
            &map_scratch,
        )?;
        let pt_pool_to_local = Self::build_pool_map(
            self.pointees.len(),
            &entry.pointee_indices,
            None,
            &map_scratch,
        )?;
        let local = |pool| pool_to_local.get(pool);
        let local_sig = |pool| sig_pool_to_local.get(pool);
        let local_pt = |pool| pt_pool_to_local.get(pool);
        out.type_map = Some(&local);
        out.sig_map = Some(&local_sig);
        out.pt_map = Some(&local_pt);
        out.raw(BODY_MAGIC);
        out.count(entry.type_indices.len());
        let mut hook_cursor = 0usize;
        for (local, &pool_idx) in entry.type_indices.iter().enumerate() {
            if out.raw_overflow {
                return Ok(None);
            }
            scratch.check()?;
            let hooks = if let Some(&(hook_local, hooks)) = entry.type_hooks.get(hook_cursor)
                && hook_local as usize == local
            {
                hook_cursor += 1;
                hooks
            } else {
                [None; 4]
            };
            wire::shape::write_raw_shape(&self.types[pool_idx as usize], hooks, &mut out);
            if out.unmapped {
                return Err(wire::invalid("packed type references unmapped pool entry"));
            }
        }
        out.count(entry.sig_indices.len());
        for &pool_idx in &entry.sig_indices {
            if out.raw_overflow {
                return Ok(None);
            }
            scratch.check()?;
            self.signatures[pool_idx as usize].write(&mut out);
            if out.unmapped {
                return Err(wire::invalid(
                    "packed signature references unmapped pool entry",
                ));
            }
        }
        out.count(entry.pointee_indices.len());
        for &pool_idx in &entry.pointee_indices {
            if out.raw_overflow {
                return Ok(None);
            }
            scratch.check()?;
            self.pointees[pool_idx as usize].write(&mut out);
            if out.unmapped {
                return Err(wire::invalid(
                    "packed pointee references unmapped pool entry",
                ));
            }
        }
        out.raw(&entry.statics_bytes);
        out.count(entry.inst_indices.len());
        for &pool_idx in &entry.inst_indices {
            if out.raw_overflow {
                return Ok(None);
            }
            scratch.check()?;
            let (base_key, closures) = &self.instances[pool_idx as usize];
            wire::shape::write_raw_instance(base_key, closures, &mut out);
            if out.unmapped {
                return Err(wire::invalid(
                    "packed instance references unmapped pool type",
                ));
            }
        }
        out.raw(&entry.functions_bytes);
        if out.raw_overflow || out.bytes.len() != expected_len {
            return Ok(None);
        }
        scratch.absorb(output);
        Ok(Some(out.bytes))
    }
}

fn remap_signature_with(
    sig: &mut Signature,
    mut map_ty: impl FnMut(u32) -> u32,
    mut map_pt: impl FnMut(u32) -> u32,
) {
    for param in &mut sig.params {
        match param {
            Param::Value(Ty::Ptr(pt)) => pt.0 = map_pt(pt.0),
            Param::Address {
                place: PlaceTy::Declared(t),
                ..
            } => t.0 = map_ty(t.0),
            Param::Address {
                place: PlaceTy::Value(Ty::Ptr(pt)),
                ..
            } => pt.0 = map_pt(pt.0),
            _ => {}
        }
    }
    for res in &mut sig.results {
        if let Ty::Ptr(pt) = res {
            pt.0 = map_pt(pt.0);
        }
    }
    if let Some(dest) = &mut sig.dest {
        dest.0 = map_ty(dest.0);
    }
}

fn remap_signature_checked(
    sig: &mut Signature,
    mut map_ty: impl FnMut(u32) -> Option<u32>,
    mut map_pt: impl FnMut(u32) -> Option<u32>,
) -> bool {
    for param in &mut sig.params {
        match param {
            Param::Value(Ty::Ptr(pt)) => {
                let Some(local) = map_pt(pt.0) else {
                    return false;
                };
                pt.0 = local;
            }
            Param::Address {
                place: PlaceTy::Declared(t),
                ..
            } => {
                let Some(local) = map_ty(t.0) else {
                    return false;
                };
                t.0 = local;
            }
            Param::Address {
                place: PlaceTy::Value(Ty::Ptr(pt)),
                ..
            } => {
                let Some(local) = map_pt(pt.0) else {
                    return false;
                };
                pt.0 = local;
            }
            _ => {}
        }
    }
    for res in &mut sig.results {
        if let Ty::Ptr(pt) = res {
            let Some(local) = map_pt(pt.0) else {
                return false;
            };
            pt.0 = local;
        }
    }
    if let Some(dest) = &mut sig.dest {
        let Some(local) = map_ty(dest.0) else {
            return false;
        };
        dest.0 = local;
    }
    true
}

#[path = "packed/scc.rs"]
mod scc;
use scc::tarjan_sccs;

#[cfg(test)]
#[path = "packed/tests.rs"]
mod tests;
