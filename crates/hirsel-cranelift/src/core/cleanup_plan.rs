//! The native cleanup plan is closed *after* lowering its control flow and
//! *before* instruction selection. A node contains the very CLIF compiled on
//! a miss, or the descriptor/table image written on a miss. External names
//! in CLIF are parameters: bind them to an ordered edge list, never to the
//! producer object's function/data numbers. Thus an optional call cannot be
//! hashed under a different condition from the one that actually emits it.
use super::*;
use cranelift_module::{DataId, FuncId};
use hirsel_core_ids::ContentHash;
use std::collections::{BTreeMap, BTreeSet};

type Slot = (u32, u32);
fn func(id: FuncId) -> Slot {
    (0, id.as_u32())
}
fn data(id: DataId) -> Slot {
    (1, id.as_u32())
}

enum Body {
    Code(ir::Function),
    Data(Vec<u8>, Option<u32>),
}
struct Node {
    family: &'static str,
    payload: ContentHash,
    edges: Vec<Slot>,
    body: Body,
}
#[derive(Default)]
pub(super) struct Graph(BTreeMap<Slot, Node>);
impl Graph {
    pub fn code(
        &mut self,
        id: FuncId,
        family: &'static str,
        layout: &[u8],
        ctx: &mut cranelift_codegen::Context,
    ) {
        let mut code = std::mem::replace(&mut ctx.func, ir::Function::new());
        let edges: Vec<_> = code
            .params
            .user_named_funcs()
            .values()
            .map(|n| (n.namespace, n.index))
            .collect();
        // References are dense in first-use order within this body. Put that
        // ordinal in the stencil's textual encoding; restore the actual link
        // binding only when placing the body in its final object.
        code.params = ir::function::FunctionParameters::new();
        for (i, &(namespace, _)) in edges.iter().enumerate() {
            code.declare_imported_user_function(ir::UserExternalName {
                namespace,
                index: i as u32,
            });
        }
        let text = code.display().to_string();
        let payload = ContentHash::of_parts(
            "hirsel.cleanup-code.v1",
            [family.as_bytes(), layout, text.as_bytes()],
        );
        self.0.insert(
            func(id),
            Node {
                family,
                payload,
                edges,
                body: Body::Code(code),
            },
        );
    }
    pub fn image(
        &mut self,
        id: DataId,
        family: &'static str,
        bytes: Vec<u8>,
        reference: Option<(u32, FuncId)>,
    ) {
        let at = reference.map(|(at, _)| at);
        let payload = ContentHash::of_parts(
            "hirsel.cleanup-image.v1",
            [
                family.as_bytes(),
                &bytes,
                at.map(u32::to_le_bytes).as_slice().as_flattened(),
            ],
        );
        self.0.insert(
            data(id),
            Node {
                family,
                payload,
                edges: reference.into_iter().map(|(_, f)| func(f)).collect(),
                body: Body::Data(bytes, at),
            },
        );
    }
}

struct Symbol {
    name: String,
    signature: Option<ir::Signature>,
}
impl Symbol {
    fn declare(&self, module: &mut ObjectModule, linkage: Linkage) -> Result<Slot> {
        match &self.signature {
            Some(signature) => module
                .declare_function(&self.name, linkage, signature)
                .map(func)
                .map_err(error),
            None => module
                .declare_data(&self.name, linkage, false, false)
                .map(data)
                .map_err(error),
        }
    }
}

impl Graph {
    fn identity(&self, root: Slot, target: &str, source: &ObjectModule) -> ContentHash {
        let mut seen: BTreeMap<Slot, u32> = BTreeMap::new();
        let mut pending = vec![root];
        let mut bytes = Vec::new();
        while let Some(id) = pending.pop() {
            if let Some(node) = self.0.get(&id) {
                let next = seen.len() as u32;
                if let Some(&old) = seen.get(&id) {
                    bytes.push(0);
                    bytes.extend_from_slice(&old.to_le_bytes());
                } else {
                    seen.insert(id, next);
                    bytes.push(1);
                    bytes.extend_from_slice(&node.payload.0);
                    bytes.extend_from_slice(&(node.edges.len() as u32).to_le_bytes());
                    pending.extend(node.edges.iter().rev());
                }
            } else {
                // Finalizer or runtime import. Its complete call ABI is in
                // the referring stencil; its *bound* name is in this edge.
                debug_assert_eq!(id.0, 0);
                let decl = source
                    .declarations()
                    .get_function_decl(FuncId::from_u32(id.1));
                let name = decl.name.as_ref().expect("a bound native call");
                bytes.push(2);
                bytes.extend_from_slice(&(name.len() as u64).to_le_bytes());
                bytes.extend_from_slice(name.as_bytes());
            }
        }
        ContentHash::of_parts("hirsel.native-cleanup-plan.v1", [target.as_bytes(), &bytes])
    }
    /// Define or require every node, and name each placeholder declaration
    /// of `object` by its identity. Without a cache, the first node of each
    /// identity is defined here, preemptible; with one, each identity is a
    /// keyed cleanup object and every node is an import.
    #[allow(clippy::too_many_arguments)]
    pub fn place(
        self,
        object: &mut ObjectModule,
        isa: &cranelift_codegen::isa::OwnedTargetIsa,
        fallback: Option<&dyn cranelift_codegen::isa::TargetIsa>,
        cie: &gimli::write::CommonInformationEntry,
        target: Target,
        cache: Option<&mut dyn CleanupObjects>,
        observer: &impl profile::Observer,
        scratch: &mut Compilation,
        unwind: &mut crate::unwind::Unwind,
    ) -> Result<Names> {
        let mut cache = cache;
        let mut names = BTreeMap::new();
        let mut keys = BTreeMap::new();
        for (&id, node) in &self.0 {
            let key = self.identity(id, target.triple(), object);
            let signature = match &node.body {
                Body::Code(f) => Some(f.signature.clone()),
                _ => None,
            };
            let name = format!("hirsel.core.{}.{key}", node.family);
            names.insert(id, Symbol { name, signature });
            keys.insert(id, key);
        }
        for node in self.0.values() {
            for &edge in &node.edges {
                names.entry(edge).or_insert_with(|| {
                    let decl = object
                        .declarations()
                        .get_function_decl(FuncId::from_u32(edge.1));
                    Symbol {
                        name: decl.name.clone().unwrap(),
                        signature: Some(decl.signature.clone()),
                    }
                });
            }
        }
        let placed = Names(
            self.0
                .keys()
                .map(|id| (*id, names[id].name.clone()))
                .collect(),
        );
        let mut defined = BTreeSet::new();
        for (id, node) in &self.0 {
            let key = keys[id];
            if !defined.insert(key) {
                continue;
            }
            let Some(cache) = cache.as_deref_mut() else {
                node.define(
                    *id,
                    &node.edges,
                    object,
                    (observer, fallback),
                    scratch,
                    unwind,
                )?;
                continue;
            };
            cache
                .require(key, &mut || {
                    (|| {
                        let mut module = object_module(isa.clone(), "hirsel-cleanup")?;
                        let mut cfi = crate::unwind::Unwind::from_cie(cie.clone());
                        let own = names[id].declare(&mut module, Linkage::Export)?;
                        let edges = node
                            .edges
                            .iter()
                            .map(|edge| names[edge].declare(&mut module, Linkage::Import))
                            .collect::<Result<Vec<_>>>()?;
                        node.define(
                            own,
                            &edges,
                            &mut module,
                            (observer, fallback),
                            scratch,
                            &mut cfi,
                        )?;
                        let mut product = module.finish();
                        cfi.write(&mut product, target.object_format())?;
                        crate::object::finish(product).map_err(error)
                    })()
                    .map_err(|e: Error| e.to_string())
                })
                .map_err(error)?;
        }
        Ok(placed)
    }
}

/// Each placed node's final symbol name, `hirsel.core.{family}.{identity}`.
/// Nodes of one identity share it, so the linker binds them to one
/// definition.
pub(super) struct Names(Vec<(Slot, String)>);
impl Names {
    /// Rename in place. `Object::add_symbol` mangles a name only when the
    /// symbol is added, so the format's global prefix (Mach-O's `_`) is
    /// applied here, as it is for the keyed cleanup object that defines it.
    pub fn apply(self, product: &mut cranelift_object::ObjectProduct) {
        let prefix = product.object.mangling().global_prefix();
        for ((namespace, index), name) in self.0 {
            let symbol = if namespace == 0 {
                product.function_symbol(FuncId::from_u32(index))
            } else {
                product.data_symbol(DataId::from_u32(index))
            };
            product.object.symbol_mut(symbol).name =
                prefix.into_iter().chain(name.into_bytes()).collect();
        }
    }
}
impl Node {
    /// Define this node as `own` in `object`, its references bound to
    /// `edges` in order.
    fn define(
        &self,
        own: Slot,
        edges: &[Slot],
        object: &mut ObjectModule,
        (observer, fallback): (
            &impl profile::Observer,
            Option<&dyn cranelift_codegen::isa::TargetIsa>,
        ),
        scratch: &mut Compilation,
        unwind: &mut crate::unwind::Unwind,
    ) -> Result<()> {
        match &self.body {
            Body::Code(code) => {
                let ctx = &mut scratch.codegen;
                object.clear_context(ctx);
                ctx.func = code.clone();
                ctx.func.params = ir::function::FunctionParameters::new();
                // Two plan rows may now name the same target: preserve both
                // ordinal references, even when their link bindings coincide.
                for i in 0..edges.len() {
                    ctx.func
                        .declare_imported_user_function(ir::UserExternalName {
                            namespace: 2,
                            index: i as u32,
                        });
                }
                for (i, &(namespace, index)) in edges.iter().enumerate() {
                    ctx.func.params.reset_user_func_name(
                        ir::UserExternalNameRef::from_u32(i as u32),
                        ir::UserExternalName { namespace, index },
                    );
                }
                let function = FuncId::from_u32(own.1);
                define(observer, object, fallback, function, ctx)?;
                unwind.record(object.isa(), function, ctx)
            }
            Body::Data(bytes, offset) => {
                let mut desc = DataDescription::new();
                desc.define(bytes.clone().into_boxed_slice());
                desc.set_align(8);
                if let Some(offset) = offset {
                    let target =
                        object.declare_func_in_data(FuncId::from_u32(edges[0].1), &mut desc);
                    desc.write_function_addr(*offset, target);
                }
                object
                    .define_data(DataId::from_u32(own.1), &desc)
                    .map_err(error)
            }
        }
    }
}

/// A unit's cleanup glue is declared in its own object under a per-unit
/// placeholder name and the linkage of its final symbol (`Glues::linkage`):
/// an import of its keyed cleanup object, or a preemptible definition in the
/// unit. [`Graph::place`] names it `hirsel.core.{family}.{identity}`.
impl drop::Glues {
    /// The foreign-path table of resource row `index`.
    pub(super) fn declare_paths(&self, object: &mut ObjectModule, index: usize) -> Result<DataId> {
        let name = format!("hirsel.core.foreign-paths.{index}");
        object
            .declare_data(&name, self.linkage, false, false)
            .map_err(error)
    }
    pub(super) fn capture_row(
        &self,
        function: cranelift_module::FuncId,
        family: &'static str,
        tables: &Tables<'_>,
        index: usize,
        ctx: &mut cranelift_codegen::Context,
    ) -> Result<()> {
        let layout = c::source::cleanup_row_layout(&tables.layouts[index]);
        self.plan.borrow_mut().code(function, family, &layout, ctx);
        Ok(())
    }
}
