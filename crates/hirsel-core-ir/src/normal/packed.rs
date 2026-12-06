//! Pooled multi-body closure packing with recipe-level interned type, signature,
//! and instance tables. Unpacking any entry reconstructs its exact canonical
//! `HIRBODY` bytes, preserving PROG-10 content hashes bit-for-bit.
use super::*;
use hirsel_core_layout::{FuncRef, Shape, TypeRef};
use std::collections::{HashMap, HashSet};

pub const PACK_MAGIC: &[u8] = b"HIRPACK\0\x01\x00";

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
    scc_types: HashMap<Vec<Shape>, Vec<u32>>,
    signatures: Vec<Signature>,
    sig_map: HashMap<Signature, u32>,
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

        let type_indices = self.intern_types(&local_types);
        let mut sig_indices = Vec::with_capacity(local_sigs.len());
        for mut sig in local_sigs {
            remap_signature(&mut sig, &type_indices);
            let idx = match self.sig_map.get(&sig) {
                Some(&idx) => idx,
                None => {
                    let idx = self.signatures.len() as u32;
                    self.sig_map.insert(sig.clone(), idx);
                    self.signatures.push(sig);
                    idx
                }
            };
            sig_indices.push(idx);
        }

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
            inst_indices,
            statics_bytes,
            functions_bytes,
            annex_bytes: annex_bytes.to_vec(),
        });
        Ok(())
    }

    fn intern_types(&mut self, local_types: &[Shape]) -> Vec<u32> {
        let n = local_types.len();
        if n == 0 {
            return Vec::new();
        }
        let mut edges = vec![Vec::new(); n];
        for (u, shape) in local_types.iter().enumerate() {
            let mut copy = shape.clone();
            copy.map_refs(&mut |r| {
                edges[u].push(r.0 as usize);
                r
            });
        }
        let sccs = tarjan_sccs(&edges);
        let mut local_to_pool = vec![0u32; n];
        let mut used_in_body = HashSet::with_capacity(n);

        for mut scc in sccs {
            let cyclic = scc.len() > 1 || edges[scc[0]].contains(&scc[0]);
            if !cyclic {
                let u = scc[0];
                let mut shape = local_types[u].clone();
                shape.map_refs(&mut |r| TypeRef(local_to_pool[r.0 as usize]));
                let pool_id = match self.singleton_types.get(&shape) {
                    Some(&id) if !used_in_body.contains(&id) => id,
                    _ => {
                        let id = self.types.len() as u32;
                        self.singleton_types.entry(shape.clone()).or_insert(id);
                        self.types.push(shape);
                        id
                    }
                };
                local_to_pool[u] = pool_id;
                used_in_body.insert(pool_id);
                continue;
            }

            scc.sort_by(|&a, &b| {
                local_types[a]
                    .name
                    .cmp(&local_types[b].name)
                    .then(a.cmp(&b))
            });
            let mut in_scc = HashMap::with_capacity(scc.len());
            for (pos, &u) in scc.iter().enumerate() {
                in_scc.insert(u, pos as u32);
            }
            let mut key = Vec::with_capacity(scc.len());
            for &u in &scc {
                let mut shape = local_types[u].clone();
                shape.map_refs(&mut |r| match in_scc.get(&(r.0 as usize)) {
                    Some(&pos) => TypeRef(u32::MAX - pos),
                    None => TypeRef(local_to_pool[r.0 as usize]),
                });
                key.push(shape);
            }
            let pool_ids = match self.scc_types.get(&key) {
                Some(ids) if ids.iter().all(|id| !used_in_body.contains(id)) => ids.clone(),
                _ => {
                    let base = self.types.len() as u32;
                    let ids: Vec<u32> = (0..scc.len() as u32).map(|pos| base + pos).collect();
                    for mut shape in key.clone() {
                        shape.map_refs(&mut |r| {
                            if r.0 > u32::MAX - scc.len() as u32 {
                                let pos = u32::MAX - r.0;
                                TypeRef(base + pos)
                            } else {
                                r
                            }
                        });
                        self.types.push(shape);
                    }
                    self.scc_types.entry(key).or_insert_with(|| ids.clone());
                    ids
                }
            };
            for (&u, id) in scc.iter().zip(pool_ids) {
                local_to_pool[u] = id;
                used_in_body.insert(id);
            }
        }
        local_to_pool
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
    instances: Vec<(InstanceKey, Vec<ContentHash>)>,
    bodies: Vec<PackedBody>,
}

impl PackedClosure {
    pub fn decode(bytes: &[u8], budget: &Debit<'_>) -> DecodeResult<Self> {
        let mut input = Read::new(bytes, PACK_MAGIC, budget)?;
        let types: Vec<Shape> = Wire::read(&mut input)?;
        let signatures: Vec<Signature> = Wire::read(&mut input)?;
        let inst_keys: Vec<InstanceKey> = Wire::read(&mut input)?;
        let inst_closures = std::mem::take(&mut input.instance_closures);
        if inst_keys.len() != inst_closures.len() {
            return Err(wire::invalid("packed instance closures count mismatch"));
        }
        let type_len = types.len();
        for shape in &types {
            if shape.finalizer.is_some()
                || shape.clone.is_some()
                || shape.codec.is_some()
                || shape.key_codec.is_some()
            {
                return Err(wire::invalid("packed type pool row carries hooks"));
            }
            let mut oob = false;
            shape.for_each_ref(&mut |r| {
                if (r.0 as usize) >= type_len {
                    oob = true;
                }
            });
            if oob {
                return Err(wire::invalid("packed type pool reference out of bounds"));
            }
        }
        for sig in &signatures {
            let valid = sig.params.iter().all(|param| match param {
                Param::Address {
                    place: PlaceTy::Declared(t),
                    ..
                } => t.index() < type_len,
                _ => true,
            }) && sig.dest.is_none_or(|t| t.index() < type_len);
            if !valid {
                return Err(wire::invalid(
                    "packed signature pool type reference out of bounds",
                ));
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
        let sig_len = signatures.len();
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

    fn build_pool_map(&self, entry: &PackedBody, scratch: &Debit<'_>) -> DecodeResult<PoolMap> {
        if self.types.len() <= 65_536 {
            let table_bytes = self.types.len().saturating_mul(std::mem::size_of::<u32>());
            scratch.charge_bytes(table_bytes)?;
            let mut table = vec![u32::MAX; self.types.len()];
            for (local, &pool) in entry.type_indices.iter().enumerate() {
                let slot = &mut table[pool as usize];
                if *slot != u32::MAX {
                    return Err(wire::invalid("duplicate packed type pool index in body"));
                }
                *slot = local as u32;
            }
            Ok(PoolMap::Dense(table))
        } else {
            let map_bytes = entry
                .type_indices
                .len()
                .saturating_mul(std::mem::size_of::<(u32, u32)>())
                .saturating_mul(4);
            scratch.charge_bytes(map_bytes)?;
            let mut map = HashMap::with_capacity(entry.type_indices.len());
            for (local, &pool) in entry.type_indices.iter().enumerate() {
                if map.insert(pool, local as u32).is_some() {
                    return Err(wire::invalid("duplicate packed type pool index in body"));
                }
            }
            Ok(PoolMap::Sparse(map))
        }
    }

    /// Directly reconstruct an assembly `Module` from the already-decoded pools
    /// without re-serializing and re-parsing `HIRBODY` type/signature/instance tables.
    pub fn unpack_module(&self, index: usize) -> DecodeResult<Module> {
        let entry = &self.bodies[index];
        // The body's listed bytes: its statics and functions, which the reads below decode.
        let listed = crate::decode::DecodeBudget::listed(
            entry.statics_bytes.len() + entry.functions_bytes.len(),
        );
        let budget = listed.debit();
        let pool_to_local = self.build_pool_map(entry, &budget)?;
        let mut types = Vec::with_capacity(entry.type_indices.len());
        let mut hook_cursor = 0usize;
        for (local, &pool_idx) in entry.type_indices.iter().enumerate() {
            let mut shape = self.types[pool_idx as usize].clone();
            let mut missing = false;
            shape.map_refs(&mut |r| match pool_to_local.get(r.0) {
                Some(local) => TypeRef(local),
                None => {
                    missing = true;
                    r
                }
            });
            if missing {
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
            if !remap_signature_checked(&mut sig, |pool| pool_to_local.get(pool)) {
                return Err(wire::invalid(
                    "packed signature references unmapped pool type",
                ));
            }
            signatures.push(sig);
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
        let map_scratch = scratch.scratch();
        let pool_to_local = self.build_pool_map(entry, &map_scratch)?;
        let local = |pool| pool_to_local.get(pool);
        let empty = Module::default();
        let mut order = ModuleOrder::new(&empty);
        let mut out = Write::raw_writer(&mut order);
        out.type_map = Some(&local);
        output.reserve(&mut out.bytes, expected_len)?;
        out.raw_limit = Some(expected_len);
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
                    "packed signature references unmapped pool type",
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

fn remap_signature(sig: &mut Signature, map: &[u32]) {
    for param in &mut sig.params {
        if let Param::Address {
            place: PlaceTy::Declared(t),
            ..
        } = param
        {
            t.0 = map[t.index()];
        }
    }
    if let Some(dest) = &mut sig.dest {
        dest.0 = map[dest.index()];
    }
}

fn remap_signature_checked(sig: &mut Signature, mut map: impl FnMut(u32) -> Option<u32>) -> bool {
    for param in &mut sig.params {
        if let Param::Address {
            place: PlaceTy::Declared(t),
            ..
        } = param
        {
            let Some(local) = map(t.0) else {
                return false;
            };
            t.0 = local;
        }
    }
    if let Some(dest) = &mut sig.dest {
        let Some(local) = map(dest.0) else {
            return false;
        };
        dest.0 = local;
    }
    true
}

/// Iterative Tarjan SCC returning components in callee-first (dependency-first) order.
fn tarjan_sccs(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let n = edges.len();
    let mut index = vec![None::<usize>; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack = Vec::new();
    let mut frames: Vec<(usize, usize)> = Vec::new();
    let mut next_index = 0usize;
    let mut sccs = Vec::new();

    for root in 0..n {
        if index[root].is_some() {
            continue;
        }
        index[root] = Some(next_index);
        low[root] = next_index;
        next_index += 1;
        on_stack[root] = true;
        stack.push(root);
        frames.push((root, 0));

        while let Some((u, edge_i)) = frames.last_mut() {
            let u = *u;
            if let Some(&v) = edges[u].get(*edge_i) {
                *edge_i += 1;
                match index[v] {
                    None => {
                        index[v] = Some(next_index);
                        low[v] = next_index;
                        next_index += 1;
                        on_stack[v] = true;
                        stack.push(v);
                        frames.push((v, 0));
                    }
                    Some(v_idx) if on_stack[v] => {
                        low[u] = low[u].min(v_idx);
                    }
                    Some(_) => {}
                }
                continue;
            }
            frames.pop();
            let u_low = low[u];
            if index[u] == Some(u_low) {
                let mut scc = Vec::new();
                loop {
                    let w = stack.pop().unwrap();
                    on_stack[w] = false;
                    scc.push(w);
                    if w == u {
                        break;
                    }
                }
                sccs.push(scc);
            }
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(u_low);
            }
        }
    }
    sccs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{DecodeBudget, DecodeLimit, DecodeLimits};
    use std::fmt::Write as _;

    #[test]
    fn unpack_refuses_repeated_pool_rows_before_allocating_output() {
        const REPEATS: usize = 256;
        const CAP: usize = 128;
        // A signature has four one-byte tags/counts plus two tags per pointer parameter.
        // An instance has five one-byte counts, an 11-byte path and a 64-byte dictionary.
        for (sig_count, inst_count, row_bytes) in [(REPEATS, 0, 68), (0, REPEATS, 80)] {
            let pack = PackedClosure {
                types: vec![],
                signatures: vec![Signature::new(
                    vec![Param::Value(Ty::Ptr); 32],
                    vec![],
                    None,
                )],
                instances: vec![(
                    InstanceKey {
                        definition: DefPath::core("main"),
                        arguments: vec![],
                        dictionaries: vec!["x".repeat(64)],
                    },
                    vec![],
                )],
                bodies: vec![PackedBody {
                    hash: ContentHash::default(),
                    type_indices: vec![],
                    type_hooks: vec![],
                    sig_indices: vec![0; sig_count],
                    inst_indices: vec![0; inst_count],
                    statics_bytes: vec![0],
                    functions_bytes: vec![0],
                    annex_bytes: vec![],
                }],
            };
            let expanded_len = BODY_MAGIC.len() + 6 + REPEATS * row_bytes;
            let budget = DecodeBudget::new(DecodeLimits {
                bytes: CAP,
                members: usize::MAX,
                slots: usize::MAX,
                depth: usize::MAX,
                deadline: None,
            });
            let debit = budget.debit();
            hirsel_guard::section(true);
            let refused = pack.unpack_body(0, expanded_len as u64, &debit);
            hirsel_guard::section(false);
            assert_eq!(
                refused,
                Err(DecodeError::Limit(DecodeLimit::Bytes {
                    used: expanded_len as u64,
                    limit: CAP as u64,
                }))
            );
            assert_eq!(budget.used_bytes(), 0);

            let generous_budget = DecodeBudget::fixture();
            let generous = generous_budget.debit();
            assert!(
                pack.unpack_body(0, CAP as u64, &generous)
                    .unwrap()
                    .is_none()
            );
            assert!(
                pack.unpack_body(0, expanded_len as u64, &generous)
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[test]
    fn packed_closure_round_trips_cyclic_hooks_and_dedups_shared_type_graph() {
        let mut type_defs = String::from(
            "type t0 = own \"app@1/main/Node\" { next: box t0, val: u64 }\n\
             type t1 = resource \"app@1/main/Res\" drop f1 { inner: t0 }\n",
        );
        for i in 2..48 {
            writeln!(
                type_defs,
                "type t{i} = own \"app@1/main/T{i}\" {{ inner: t{} }}",
                i - 1
            )
            .unwrap();
        }
        let sources = crate::source::SourceMap::default();
        let positions = sources.positions();
        let mut builder = PackedClosureBuilder::default();
        let mut originals = Vec::new();
        let mut loose_bytes = 0usize;

        for i in 0..40 {
            let src = format!(
                "core v1\n{type_defs}\
                 sig g0 = (&view t47) -> ()\n\
                 sig g1 = (ptr) -> ()\n\
                 inst n0 = app@1/main/fn_{i} [t47] []\n\
                 inst n1 = app@1/main/drop_res [] []\n\
                 fn f0 = n0 g0 {{\nb0(v0: ptr):\n  return\n}}\n\
                 fn f1 = n1 g1 extern\n"
            );
            let module = crate::text::parse(&src).unwrap();
            let (encoded, annex) = encode_with_annex(&module, FuncId(0), &positions);
            let annex_bytes = annex.encode();
            let hash = encoded.hash();
            loose_bytes += encoded.bytes.len() + annex_bytes.len();
            builder
                .add_body(hash, &encoded.bytes, &annex_bytes)
                .unwrap();
            originals.push((hash, encoded.bytes, annex_bytes));
        }

        let packed_bytes = builder.encode();
        assert!(
            packed_bytes.len() * 5 < loose_bytes,
            "expected >=5x pooled reduction before zstd: packed={} loose={}",
            packed_bytes.len(),
            loose_bytes
        );

        let unpacked =
            PackedClosure::decode(&packed_bytes, &DecodeBudget::fixture().debit()).unwrap();
        assert_eq!(unpacked.len(), originals.len());
        assert_eq!(unpacked.types.len(), 48);
        assert_eq!(unpacked.signatures.len(), 2);

        for (hash, orig_body, orig_annex) in &originals {
            let idx = unpacked.find_body(*hash).expect("body hash indexed");
            let rebuilt = unpacked
                .unpack_body(
                    idx,
                    orig_body.len() as u64,
                    &DecodeBudget::fixture().debit(),
                )
                .unwrap()
                .unwrap();
            assert_eq!(&rebuilt, orig_body, "HIRBODY must round-trip bit-for-bit");
            let direct = unpacked.unpack_module(idx).unwrap();
            let parsed = assembly_module(&rebuilt);
            assert_eq!(direct.types, parsed.types);
            assert_eq!(direct.signatures, parsed.signatures);
            assert_eq!(direct.instances, parsed.instances);
            assert_eq!(direct.functions.len(), parsed.functions.len());
            assert_eq!(
                ContentHash::of_parts(BODY_HASH_DOMAIN, [&rebuilt[..]]),
                *hash
            );
            assert_eq!(unpacked.annex_bytes(idx), orig_annex.as_slice());
        }

        // Tight DecodeBudget refuses packed decode cleanly.
        let tight = DecodeBudget::new(DecodeLimits {
            bytes: 16,
            members: usize::MAX,
            slots: usize::MAX,
            depth: usize::MAX,
            deadline: None,
        });
        assert!(matches!(
            PackedClosure::decode(&packed_bytes, &tight.debit()),
            Err(DecodeError::Limit(DecodeLimit::Bytes { limit: 16, .. }))
        ));

        // Trailing bytes are refused.
        let mut trailing = packed_bytes.clone();
        trailing.push(0);
        assert!(matches!(
            PackedClosure::decode(&trailing, &DecodeBudget::fixture().debit()),
            Err(DecodeError::Malformed("trailing normal form bytes"))
        ));
    }
}
