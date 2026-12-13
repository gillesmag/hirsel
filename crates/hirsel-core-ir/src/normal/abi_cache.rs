//! Reuse ABI digests across the independently numbered units of a join.
use super::*;
use std::cell::RefCell;
use std::collections::HashMap;

/// Each component owns a contiguous range of slots. A slot identifies one row
/// and its entire reachable graph, including which references alias. Only the
/// ordinary first-visit closure writer ever produces a published digest.
#[derive(Default)]
pub struct AbiClosureCache {
    components: HashMap<Vec<u8>, Vec<usize>>,
    hashes: Vec<Option<ContentHash>>,
    #[cfg(test)]
    walks: usize,
}

impl AbiClosureCache {
    /// Hash every type of a built module in table order. Project each reachable
    /// row once, then intern components from dependencies to users. Only new
    /// roots pay for a full closure walk and SHA-256.
    pub fn hashes(&mut self, module: &Module) -> Vec<ContentHash> {
        let nt = module.types.len();
        if nt == 0 {
            return Vec::new();
        }
        let pt_start = nt + module.signatures.len();
        let count = pt_start + module.pointees.len();
        let mut rows = vec![(0..0, 0..0); count];
        // Ask the closure writer for both the literal bytes and the ordered
        // edges. Zero the unit-local numbers in the bytes, keeping their
        // targets separately. Hook signatures are inline, as on the wire.
        let refs = RefCell::new(Vec::with_capacity(nt));
        let edge = |target| {
            refs.borrow_mut().push(target);
            Some(0)
        };
        let ty = |i| edge(i as usize);
        let sig = |i| edge(nt + i as usize);
        let pt = |i| edge(pt_start + i as usize);
        let empty = Module::default();
        let mut order = ModuleOrder::new(&empty);
        let mut out = Write::module(&mut order);
        out.closure = true;
        out.type_map = Some(&ty);
        out.sig_map = Some(&sig);
        out.pt_map = Some(&pt);
        let mut pending: Vec<_> = (0..nt).collect();
        while let Some(i) = pending.pop() {
            if !rows[i].0.is_empty() {
                continue;
            }
            let start = out.bytes.len();
            let first_edge = refs.borrow().len();
            if i < nt {
                out.bytes.push(0);
                let shape = &module.types[i];
                wire::shape::write_closure_shape(shape, [None; 4], &mut out);
                wire::shape::write_closure_hooks(module, ClosureKind::Abi.hooks(shape), &mut out);
            } else if i < pt_start {
                out.bytes.push(1);
                module.signatures[i - nt].write(&mut out);
            } else {
                out.bytes.push(2);
                module.pointees[i - pt_start].write(&mut out);
            }
            let targets = refs.borrow();
            rows[i] = (start..out.bytes.len(), first_edge..targets.len());
            // Every type is already a root. Only signature and pointee
            // references can add rows to the graph.
            pending.extend(targets[first_edge..].iter().copied().filter(|&t| t >= nt));
        }

        let bytes = out.bytes;
        let targets = refs.into_inner();
        let edges = |i: usize| &targets[rows[i].1.clone()];
        // unbounded-ok: this graph describes rows already built in memory.
        let budget = crate::decode::DecodeBudget::built();
        let mut slots = vec![0; count];
        let mut occurrences = HashMap::<usize, usize>::new();
        let mut key = Vec::new();
        let mut group = Vec::new();
        crate::ir::walk_sccs(count, 0..nt, edges, &budget.debit(), |node, last| {
            // Odd references are positions within this cycle, even references
            // are previously interned slots. A different cycle order can only
            // miss the cache.
            slots[node] = group.len() * 2 + 1;
            group.push(node);
            if !last {
                return Ok(());
            }
            key.clear();
            for &i in &group {
                let literal = &bytes[rows[i].0.clone()];
                key.extend_from_slice(&literal.len().to_le_bytes());
                key.extend_from_slice(literal);
                key.extend_from_slice(&edges(i).len().to_le_bytes());
                for &target in edges(i) {
                    key.extend_from_slice(&slots[target].to_le_bytes());
                }
            }
            // Two identical rows in one unit must still have distinct slots:
            // a parent referencing [a, a] and one referencing [a, b] have
            // different first-visit numberings even when a and b are equal.
            let bases = match self.components.get_mut(&key) {
                Some(bases) => bases,
                None => self.components.entry(key.clone()).or_default(),
            };
            let first = bases.first().copied().unwrap_or(self.hashes.len());
            let occurrence = occurrences.entry(first).or_default();
            if *occurrence == bases.len() {
                bases.push(self.hashes.len());
                self.hashes.resize(self.hashes.len() + group.len(), None);
            }
            let base = bases[*occurrence];
            *occurrence += 1;
            for (position, &i) in group.iter().enumerate() {
                slots[i] = (base + position) * 2;
            }
            group.clear();
            Ok(())
        })
        .expect("built ABI graph fits");
        slots[..nt]
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                *self.hashes[slot / 2].get_or_insert_with(|| {
                    #[cfg(test)]
                    {
                        self.walks += 1;
                    }
                    module.abi_closure_hash(TypeId(i as u32))
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    fn owned(module: &Module) -> Vec<ContentHash> {
        (0..module.types.len())
            .map(|i| module.abi_closure(TypeId(i as u32)).hash)
            .collect()
    }

    #[test]
    fn shared_abi_closures_are_hashed_once_across_renumbered_units() {
        // N units share an N-row chain rooted in a recursive type. Each
        // introduces one private type. The original join hashed N*(N+1) roots.
        const N: usize = 96;
        let mut cache = AbiClosureCache::default();
        let mut shared = Vec::new();
        for unit in 0..N {
            let id = |i: usize| (i + unit) % (N + 1);
            let mut source = String::from("core v1\n");
            for local in 0..=N {
                let i = (local + N + 1 - unit) % (N + 1);
                let name = if i == N {
                    format!("Private{unit}")
                } else {
                    format!("Shared{i}")
                };
                let child = id(i.saturating_sub(1));
                writeln!(
                    source,
                    "type t{local} = own \"{name}\" {{ next: box t{child} }}"
                )
                .unwrap();
            }
            let module = crate::text::parse(&source).unwrap();
            let mut hashes = cache.hashes(&module);
            hashes.rotate_left(unit);
            if unit == 0 {
                shared = owned(&module)[..N].to_vec();
            }
            assert_eq!(hashes[..N], shared);
            assert_eq!(hashes[N], module.abi_closure(TypeId(id(N) as u32)).hash);
            assert_eq!(cache.walks, N + unit + 1);
        }
    }

    #[test]
    fn abi_cache_streams_reachable_cycles_across_sparse_tables() {
        let mut cache = AbiClosureCache::default();
        let mut previous = None;
        for (padding, loan, walks) in [(0, "view", 2), (256, "mut", 4), (512, "view", 4)] {
            let mut source = format!(
                r#"core v1
                type t0 = own "Callback" {{ f: fn g{padding} }}
                type t1 = own "Pair" {{ a: t0, b: t0 }}
            "#
            );
            for i in 0..padding {
                writeln!(source, "pointee p{i} = node t1").unwrap();
                writeln!(source, "sig g{i} = (borrow view p{i}) -> ()").unwrap();
            }
            writeln!(source, "pointee p{padding} = node t0").unwrap();
            writeln!(source, "sig g{padding} = (borrow {loan} p{padding}) -> ()").unwrap();
            let module = crate::text::parse(&source).unwrap();
            let hashes = cache.hashes(&module);
            assert_eq!(hashes, owned(&module));
            assert_ne!(previous.replace(hashes[1]), Some(hashes[1]));
            assert_eq!(cache.walks, walks);
            // Only the two types and their one signature and pointee occupy slots.
            assert_eq!(cache.hashes.len(), 2 * walks);
        }
    }

    #[test]
    fn abi_cache_distinguishes_shared_and_duplicate_rows() {
        let mut cache = AbiClosureCache::default();
        let mut previous = None;
        for second in [0, 1, 0] {
            let module = crate::text::parse(&format!(
                r#"core v1
                type t0 = own "A" {{ x: u64 }}
                type t1 = own "A" {{ x: u64 }}
                type t2 = own "Pair" {{ a: t0, b: t{second} }}
            "#
            ))
            .unwrap();
            let hashes = cache.hashes(&module);
            assert_eq!(hashes, owned(&module));
            assert_ne!(previous.replace(hashes[2]), Some(hashes[2]));
        }
    }

    #[test]
    fn abi_cache_follows_hook_arguments_signatures_and_pointees_but_omits_codecs() {
        let source = r#"core v1
        type t0 = resource "Temp" drop f0 { id: u64 }
        type t1 = own "Callback" { f: fn g1 }
        type t2 = own "Arg" { x: u32 }
        pointee p0 = node t0
        sig g0 = (borrow mut p0) -> ()
        sig g1 = (borrow view(token env), &view t0) -> () dest t1
        inst n0 = app@1/main/dispose [t2] []
        fn f0 = n0 g0 extern
    "#;
        let mut cache = AbiClosureCache::default();
        let mut module = crate::text::parse(source).unwrap();
        let baseline = cache.hashes(&module);
        assert_eq!(baseline, owned(&module));
        std::sync::Arc::make_mut(&mut module.types[1]).codec = Some(FuncRef(0));
        assert_eq!(cache.hashes(&module), baseline);
        assert_eq!(cache.walks, 3);

        for edit in [
            source.replace("dispose", "finalize"),
            source.replace("u32", "u64"),
            source.replace("node t0", "node t2"),
            source.replace("dest t1", "dest t0"),
            source.replace("mut p0", "view p0"),
        ] {
            let changed = crate::text::parse(&edit).unwrap();
            let hashes = cache.hashes(&changed);
            assert_eq!(hashes, owned(&changed));
            assert_ne!(hashes[1], baseline[1]);
        }
    }
}
