//! Release units in partitions: the analyses every partition shares, how a
//! unit splits into partitions, and how a partition declares the bodies the
//! others define.

use super::*;

/// The module as its bodies lower: native layout resolved and, with batched
/// steps, exposed.
pub(super) fn prepare<'m>(
    module: Cow<'m, Module>,
    recipes: &[hirsel_core_layout::RecipeRow],
    source: SourceEmission,
    provided: EmissionFacts<'_>,
) -> Cow<'m, Module> {
    let module = hirsel_core_ir::native_layout::resolve(module, recipes);
    let module = hirsel_core_ir::extent::forward_inputs(module, recipes);
    let module = hirsel_core_ir::extent::forward_moves(module, recipes);
    let module = hirsel_core_ir::specialize_stack_leaves(module, recipes);
    if source.batch_steps {
        expose::module(module, recipes, provided.prepay_step_trees)
    } else {
        module
    }
}

/// What lowering reads of the whole unit, which every partition shares.
pub(super) struct Analyses {
    /// The unit's symbols, levels, step dispatch and callback sites.
    pub(super) items: Items,
    pub(super) byte_scopes:
        std::collections::BTreeMap<FuncId, hirsel_core_ir::byte_scopes::NativeRows>,
    pub(super) failures: failure::Failures,
    pub(super) result_cases: hirsel_core_ir::result_cases::ResultCases,
    /// Each defined body's definition-inline decision, read before any
    /// partition body is freed.
    inline: Vec<Option<Inline>>,
    /// No lowering of the body returns to its caller.
    noreturn: Vec<bool>,
    pub(super) step_neutral: Vec<bool>,
    pub(super) call_layouts: hirsel_core_ir::native_layout::CallLayouts,
    pub(super) local_roles: Option<hirsel_core_ir::roles::Facts>,
    /// Read from every body before the first partition, which a later
    /// partition may no longer hold.
    pub(super) descriptors: Descriptors,
    no_jump_tables: bool,
    /// The bodies a release partition lowers only for its always-inliner:
    /// another partition defines each ([`Projection`](project::Projection)).
    pub(super) imported: Vec<bool>,
}

impl Analyses {
    pub(super) fn new(
        module: &Module,
        recipes: &[hirsel_core_layout::RecipeRow],
        source: SourceEmission,
        provided: EmissionFacts<'_>,
        facts: bool,
        observe_charge: bool,
    ) -> Self {
        let mut items = Items::new(module);
        if let Some(symbols) = provided.symbols {
            items.function_symbols[..symbols.len()].clone_from_slice(symbols);
        }
        if let Some(known) = provided.versions.filter(|known| !known.is_empty()) {
            items.versioned = Some(
                (0..module.functions.len())
                    .map(|i| known.includes(module, FuncId(i as u32)))
                    .collect(),
            );
        }
        for (&f, free) in &module.step_free {
            if free.dispatch && !items.is_versioned(f) && !module.functions[f.index()].pack_export {
                items.step_dispatch[f.index()] = Some(free.body);
            }
        }
        let step_variants = hirsel_core_ir::step_contexts::variants(module);
        items.callback_sites = source
            .batch_steps
            .then(|| inlining::CallbackSites::new(module, &step_variants));
        let descriptors = Descriptors::new(module, &items);
        let failures = failure::Failures::with_recipes(module, recipes, |_| false);
        let called_in_loop = empty::called_in_loop(module);
        let noreturn = module
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| {
                !failures.may_fail[i]
                    && f.body.as_ref().is_some_and(|body| {
                        !body
                            .insts
                            .iter()
                            .any(|inst| matches!(inst, Inst::Step { .. }))
                            && body.terminators.iter().all(|terminator| {
                                !matches!(
                                    terminator,
                                    Terminator::Return(_)
                                        | Terminator::Raise { .. }
                                        | Terminator::Propagate
                                )
                            })
                    })
            })
            .collect();
        let inline = module
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let body = f.body.as_ref()?;
                let definition = module.instances[f.instance.index()].definition.to_string();
                // FAIL-17: a checked body with more than a leaf's frame stays out of
                // line, so inlining cannot merge frames into one past the reservation.
                if body
                    .insts
                    .iter()
                    .any(|i| matches!(i, Inst::StackCheck { .. }))
                    && hirsel_core_ir::frame_slot_bytes(body, &module.types, recipes)
                        > hirsel_core_ir::STACK_LEAF_SLOT_BYTES
                {
                    return Some(Inline::Never);
                }
                Some(inlining::definition(
                    &definition,
                    module,
                    f,
                    body,
                    source.batch_steps,
                    called_in_loop[i],
                    inlining::specialized(module, &step_variants, FuncId(i as u32)),
                ))
            })
            .collect();
        Self {
            items,
            byte_scopes: hirsel_core_ir::byte_scopes::native_rows(
                module,
                observe_charge || source.test_hooks,
            ),
            failures,
            result_cases: hirsel_core_ir::result_cases::ResultCases::new(module, recipes),
            inline,
            noreturn,
            step_neutral: steps::neutral_functions(module, provided.neutral),
            call_layouts: hirsel_core_ir::native_layout::CallLayouts::new(&module.types, recipes),
            local_roles: (facts && provided.roles.is_none())
                .then(|| hirsel_core_ir::roles::Facts::new(module)),
            descriptors,
            no_jump_tables: provided.no_jump_tables,
            imported: Vec::new(),
        }
    }

    /// In a unit lowered in partitions, keep an always-inline body over
    /// [`inlining::PARTITION_ALWAYS_LIMIT`] instructions out of line.
    #[cfg(hirsel_lazy_core)]
    pub(super) fn bound_partition_inlining(&mut self, module: &Module) {
        for (inline, f) in self.inline.iter_mut().zip(&module.functions) {
            if *inline == Some(Inline::Always)
                && f.body
                    .as_ref()
                    .is_some_and(|body| body.insts.len() > inlining::PARTITION_ALWAYS_LIMIT)
            {
                *inline = Some(Inline::Default);
            }
        }
    }

    pub(super) fn body_abi(
        &self,
        module: &Module,
        target: Target,
        i: usize,
    ) -> (abi::Return, bool) {
        let f = &module.functions[i];
        let has_status = f.pack_export || self.failures.may_fail[i];
        let abi = if f.pack_export {
            abi::Return::pack_export(target)
        } else {
            abi::Return::private(
                target,
                &module.signatures[f.signature.index()],
                &self.call_layouts,
                has_status,
                f.body.is_some(),
                self.result_cases.only_ok(FuncId(i as u32)),
            )
        };
        (abi, has_status)
    }

    /// A partition's items: the unit's, with nothing pending.
    pub(super) fn items(&self) -> Items {
        let items = &self.items;
        Items {
            empty_scope_calls: false,
            function_symbols: items.function_symbols.clone(),
            versioned: items.versioned.clone(),
            step_dispatch: items.step_dispatch.clone(),
            callback_sites: items.callback_sites.clone(),
            pending: Default::default(),
            release_sites: None,
            direct: BTreeSet::new(),
            inline_steps: Default::default(),
        }
    }

    /// The linkage of body `function`'s definition: `own` behind a public
    /// wrapper (`private`), else defined by its code identity, unless another
    /// partition defines it and this one lowers it for its inliner alone.
    pub(super) fn body_linkage(&self, function: usize, private: bool, own: Linkage) -> Linkage {
        match (self.imported.get(function), private) {
            (Some(true), _) => Linkage::AvailableExternally,
            (_, true) => own,
            (_, false) => Linkage::WeakOdr,
        }
    }

    /// The attributes of a body, shared by its definition and declarations.
    pub(super) fn body_attrs(
        &self,
        module: &Module,
        recipes: &[hirsel_core_layout::RecipeRow],
        roles: Option<&hirsel_core_ir::roles::Facts>,
        (function, body): (FuncId, &Body),
        locals: &[Local],
        facts: bool,
    ) -> FnAttrs {
        let i = function.index();
        let f = &module.functions[i];
        let definition = module.instances[f.instance.index()].definition.to_string();
        FnAttrs {
            inline: self.inline[i].expect("a defined body has an inline decision"),
            cold: f.cold,
            noreturn: facts && self.noreturn[i],
            // Core and the runtime ABI report failure as a status, without unwinding.
            nounwind: facts,
            map_probe: definition == "core@1/map/probe",
            no_jump_tables: self.no_jump_tables,
            carriers: if f.pack_export {
                String::new()
            } else {
                carriers(
                    module,
                    recipes,
                    roles,
                    (function, body),
                    &module.signatures[f.signature.index()],
                    locals,
                )
            },
            ..FnAttrs::default()
        }
    }
}

/// The `"hirsel-carriers"` marker: each LLVM parameter whose place the bridge
/// may pass as words on cold calls (FORM #111), `m` when the callee may change it (`mut`,
/// `take`, so its words come back) and `v` when it is frozen (`view`).
///
/// A parameter qualifies when its place is a carrier (`roles::carrier`: an own
/// record whose one field is a sequence of plain elements, so the place is data
/// pointer, length, capacity, three initialised words, and the copy is exact)
/// and the body is place-blind there (`roles::Facts::place_blind`): its address
/// is never a value, so no anchored result, stored pointer or callee can tell a
/// stand-in from the place. A mutable carrier exposed only by returning its exact
/// input address uses marker r so the caller can reconstruct that result.
/// Every other parameter, and every parameter when the
/// emitter has no role facts, keeps the pointer ABI.
pub(super) fn carriers(
    module: &Module,
    recipes: &[hirsel_core_layout::RecipeRow],
    facts: Option<&hirsel_core_ir::roles::Facts>,
    (f, body): (FuncId, &Body),
    sig: &Signature,
    locals: &[Local],
) -> String {
    let mut out = String::new();
    let Some(facts) = facts else {
        return out;
    };
    let returned = facts.returned_carrier(module, f, body);
    for (i, p) in sig.params.iter().enumerate() {
        let Param::Address {
            place: PlaceTy::Declared(t),
            loan,
        } = p
        else {
            continue;
        };
        if !hirsel_core_ir::roles::carrier(module, *t)
            || (returned != Some(i) && !facts.place_blind(f, i as u32))
        {
            continue;
        }
        let Some(at) = locals.iter().position(|l| *l == Local::Param(i)) else {
            continue;
        };
        if !out.is_empty() {
            out.push(',');
        }
        let kind = if returned == Some(i) {
            'r'
        } else if *loan == Loan::View {
            'v'
        } else {
            'm'
        };
        write!(out, "{at}:{kind}").unwrap();
        // The words travel as values, so the bound a len or capacity read
        // carries (FORM #113) goes with them.
        if let hirsel_core_layout::Body::Record(fields) = &module.types[t.index()].body
            && let [
                hirsel_core_layout::Field {
                    ty: hirsel_core_layout::FieldTy::Seq(e),
                    ..
                },
            ] = &fields[..]
            && let Some(bound) = hirsel_core_layout::charge::seq_len_bound(
                hirsel_core_layout::field_size(&module.types, recipes, e).2,
            )
        {
            write!(out, ":{}", bound + 1).unwrap();
        }
    }
    out
}

/// How a body this unit does not define is declared where another calls it:
/// each of its symbols, the signature and attributes its definition has.
pub(super) type Foreign = std::collections::HashMap<String, (FnSig, FnAttrs)>;

/// Static `i`'s bytes, a private constant `s{i}`.
pub(super) fn define_static(
    module: &Module,
    recipes: &[hirsel_core_layout::RecipeRow],
    i: usize,
    sink: &mut dyn Sink,
) {
    let (align, bytes) = module.statics[i].native(&module.types, recipes);
    sink.global(&Global {
        name: format!("s{i}").into(),
        linkage: Linkage::Private,
        constant: true,
        externally_initialized: false,
        ty: Type::bytes(bytes.len() as u64),
        init: Some(Value::Bytes(bytes.into_owned())),
        align,
        absolute_symbol: false,
        section: None,
    });
}

/// The bodies of `module`, or of its `members`, with their indices.
pub(super) fn bodies<'m>(
    module: &'m Module,
    members: Option<&'m [bool]>,
) -> impl Iterator<Item = (usize, &'m Body)> + 'm {
    module
        .functions
        .iter()
        .enumerate()
        .filter(move |(i, _)| members.is_none_or(|members| members[*i]))
        .filter_map(|(i, f)| Some((i, f.body.as_ref()?)))
}

/// The unit's descriptor references, each with the function its
/// descriptor's code word names, and that function's revision root.
///
/// Callable adapters of one generic instance share its descriptor symbol
/// ([`Module::descriptor_symbol`]), so one symbol can describe several
/// functions, which partitions may define apart. The unit's first
/// reference to a symbol, as the whole unit defines it, names the one
/// function every partition describes it by: only that function's
/// partition defines it strong, and the others weak. A `$callable`
/// adapter's revision root is read from its own body.
pub(super) struct Descriptors {
    /// Each reference: the body holding it, its function, identity, spawn.
    refs: Vec<(usize, FuncId, StaticId, Option<SpawnTypes>)>,
    pub(super) roots: std::collections::BTreeMap<FuncId, hirsel_core_ir::RevisionRoot>,
}

impl Descriptors {
    fn new(module: &Module, items: &Items) -> Self {
        let name = |f: FuncId| module.descriptor_symbol(f, items.function_symbol(f));
        let mut owners = std::collections::HashMap::new();
        let mut owner = vec![None; module.functions.len()];
        let mut refs = Vec::new();
        for (i, body) in bodies(module, None) {
            for inst in &body.insts {
                let Inst::DescriptorRef {
                    function,
                    identity,
                    spawn,
                    ..
                } = *inst
                else {
                    continue;
                };
                let owner = *owner[function.index()]
                    .get_or_insert_with(|| *owners.entry(name(function)).or_insert(function));
                refs.push((i, owner, identity, spawn));
            }
        }
        let mut roots = std::collections::BTreeMap::new();
        for &(_, function, _, _) in &refs {
            roots
                .entry(function)
                .or_insert_with(|| module.revision_root(function));
        }
        Self { refs, roots }
    }

    /// The references whose descriptors the unit, or the partition of its
    /// `members`, defines: its bodies' own, and in a partition every
    /// reference to a member's descriptor wherever it is, since the release
    /// cut keeps a descriptor (and its spawnable markers) only in its
    /// function's part.
    pub(super) fn refs<'a>(
        &'a self,
        members: Option<&'a [bool]>,
    ) -> impl Iterator<Item = (FuncId, StaticId, Option<SpawnTypes>)> + 'a {
        let member = move |i: usize| members.is_none_or(|members| members[i]);
        self.refs
            .iter()
            .filter(move |&&(i, function, _, _)| member(i) || member(function.index()))
            .map(|&(_, function, identity, spawn)| (function, identity, spawn))
    }
}

/// A body another partition defines, as [`emit_prepared`] defines it.
pub(super) struct ForeignBody<'n, P> {
    pub(super) name: &'n str,
    /// A selecting entry: its checked body has its own symbol (`step_free`).
    pub(super) free: bool,
    pub(super) versioned: bool,
    /// Versioned with dispatching stubs (`versions::stub`).
    pub(super) stubs: bool,
    pub(super) suffix: &'static str,
    /// Its convention is private, behind a public wrapper.
    pub(super) private: bool,
    pub(super) body: FnSig,
    pub(super) public: P,
    pub(super) attrs: FnAttrs,
}

/// Record each symbol's definition attributes and ABI. Every foreign symbol
/// is declared hidden and only its defining partition owns its debug metadata.
pub(super) fn foreign_symbols(
    foreign: &mut Foreign,
    body: ForeignBody<'_, impl Fn(bool) -> FnSig>,
) {
    let ForeignBody {
        name,
        free,
        versioned,
        stubs,
        suffix,
        private,
        body,
        public,
        attrs,
    } = body;
    let mut declare = |symbol, signature, mut attrs: FnAttrs| {
        attrs.linkage = Linkage::Hidden;
        attrs.subprogram = None;
        foreign.insert(symbol, (signature, attrs));
    };
    let public_wrapper = private.then(|| public(true));
    let levels: Vec<Option<Level>> = if versioned {
        X86_64_LEVELS.iter().copied().map(Some).collect()
    } else {
        vec![None]
    };
    let variant = |level: Option<Level>| match level {
        Some(level) => versions::symbol(name, level),
        None => name.to_owned(),
    };
    for level in levels {
        let name = variant(level);
        let body_name = format!("{name}{suffix}");
        let attrs = FnAttrs {
            level,
            ..attrs.clone()
        };
        if free {
            declare(
                format!("{}{suffix}", step_free::checked(&name)),
                body.clone(),
                attrs,
            );
            declare(
                body_name,
                body.clone(),
                step_free::stub_attrs(Linkage::Hidden),
            );
        } else {
            declare(body_name, body.clone(), attrs);
        }
        if let Some(signature) = &public_wrapper {
            declare(
                name,
                signature.clone(),
                FnAttrs::public_wrapper(level, None),
            );
        }
    }
    if stubs {
        let attrs = versions::stub_attrs(Linkage::Hidden);
        if private {
            declare(format!("{name}{suffix}"), body, attrs.clone());
        }
        declare(name.to_owned(), public(false), attrs);
    }
}

/// A release unit's partitions over `bound` Core instructions, in link order,
/// each its bodies in order; a unit within the bound is one partition,
/// lowered whole. The cut reads only the bodies, so a partition of the same
/// bodies is cut alike from any unit that holds them:
///
/// - The bodies of the unit's own package `own`, and those of its libraries
///   instantiated at or calling into its own, are cut apart from each
///   library's own bodies, so a library's partitions hold only what every
///   unit over that library reaches alike.
/// - Within a group, by definition then link symbol, a body starts a
///   partition when its link symbol draws under its share of half the bound
///   (a content-defined boundary, as in content-defined chunking), or when the
///   partition would pass the bound. A body reached or not, or edited, moves
///   only the boundaries around it.
#[cfg(hirsel_lazy_core)]
fn partitions(
    module: &Module,
    symbols: &[String],
    own: &hirsel_core_ids::PackageId,
    bound: usize,
) -> Option<Vec<Vec<FuncId>>> {
    let total: usize = bodies(module, None).map(|(_, body)| body.insts.len()).sum();
    (total > bound).then(|| {
        let owned = owned(module, own);
        let mut plan = cut(module, symbols, &owned, None, bound);
        if module.pack_module {
            release_inputs::order_packed(module, symbols, &owned, &mut plan);
        }
        plan
    })
}

/// The cut of [`partitions`] over the bodies of `members` (all when absent),
/// with `owned` the bodies grouped as the unit's own package's.
#[cfg(hirsel_lazy_core)]
fn cut(
    module: &Module,
    symbols: &[String],
    owned: &[bool],
    members: Option<&[bool]>,
    bound: usize,
) -> Vec<Vec<FuncId>> {
    let mut groups = std::collections::BTreeMap::<_, Vec<_>>::new();
    for (i, _) in bodies(module, members) {
        let key = &module.instances[module.functions[i].instance.index()];
        let definition = &key.definition;
        let package = (!owned[i]).then(|| &definition.0.package);
        // A packed library's ordinary definitions, generic instances and
        // private callable/returnable variants have different reach. Keep a
        // new binding out of the chunks holding the shared implementations.
        // The entire projection still decides reuse, including imports.
        let family = (module.pack_module && !owned[i]).then(|| {
            (
                !key.arguments.is_empty() || !key.dictionaries.is_empty(),
                module.code_variants.contains_key(&FuncId(i as u32)),
            )
        });
        groups
            .entry((package.map(|p| (&p.name, &p.version)), family))
            .or_default()
            .push((definition.to_string(), i));
    }
    // Bits of the code hash apart from those [`release_partition_label`] reads.
    let draw = |f: usize| {
        symbols[f]
            .get(17..33)
            .and_then(|digits| u64::from_str_radix(digits, 16).ok())
            .expect("a body's link symbol is its code hash")
    };
    let half = (bound / 2).max(1) as u128;
    let mut plan = Vec::new();
    for (_, mut group) in groups {
        group.sort_unstable_by(|(a, i), (b, j)| {
            a.cmp(b).then_with(|| symbols[*i].cmp(&symbols[*j]))
        });
        let (mut partition, mut size) = (Vec::new(), 0);
        for (_, f) in group {
            let insts = module.functions[f]
                .body
                .as_ref()
                .unwrap()
                .insts
                .len()
                .max(1);
            if !partition.is_empty()
                && (u128::from(draw(f)) * half < (insts as u128) << 64 || size + insts > bound)
            {
                plan.push(std::mem::take(&mut partition));
                size = 0;
            }
            partition.push(FuncId(f as u32));
            size += insts;
        }
        plan.push(partition);
    }
    plan
}

/// The functions of `own`'s package, or instantiated at its rows or
/// implementations, and every body that calls or names one.
#[cfg(hirsel_lazy_core)]
fn owned(module: &Module, own: &hirsel_core_ids::PackageId) -> Vec<bool> {
    let root = format!("{}@{}/", own.name, own.version);
    // A package name may hold `.`, `-`, `_` and `/`, so `x.y/a@1/` is not `a@1/`.
    let names = |text: &str| {
        text.match_indices(&root).any(|(at, _)| {
            text[..at]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || "._-/".contains(c)))
        })
    };
    let mut owned: Vec<bool> = module
        .functions
        .iter()
        .map(|f| {
            let key = &module.instances[f.instance.index()];
            key.definition.0.package == *own
                || key
                    .arguments
                    .iter()
                    .any(|t| names(&module.types[t.index()].name))
                || key.dictionaries.iter().any(|d| names(d))
        })
        .collect();
    let mut callers = vec![Vec::new(); module.functions.len()];
    for (i, body) in bodies(module, None) {
        let named = body
            .calls
            .iter()
            .filter_map(|call| match call.callee {
                Callee::Direct(f) => Some(f),
                _ => None,
            })
            .chain(body.insts.iter().filter_map(|inst| match *inst {
                Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                    Some(function)
                }
                _ => None,
            }));
        for f in named {
            callers[f.index()].push(i);
        }
    }
    let mut work: Vec<usize> = (0..owned.len()).filter(|&f| owned[f]).collect();
    while let Some(f) = work.pop() {
        for &caller in &callers[f] {
            if !owned[caller] {
                owned[caller] = true;
                work.push(caller);
            }
        }
    }
    owned
}

#[cfg(hirsel_lazy_core)]
pub(super) mod bodies;
#[cfg(hirsel_lazy_core)]
pub(super) mod compute_unit;
#[cfg(hirsel_lazy_core)]
mod project;
#[cfg(hirsel_lazy_core)]
mod release_inputs;
#[cfg(hirsel_lazy_core)]
pub(crate) use release_inputs::emit_std_unit;
#[cfg(hirsel_lazy_core)]
use release_inputs::with_prepared;

#[cfg(hirsel_lazy_core)]
pub(crate) type LowerPartition<'a> =
    Box<dyn FnOnce() -> Result<(crate::construction::NativeModule, crate::ReleaseSites)> + 'a>;

/// One partition of a release unit as [`emit_release_unit`] visits it: its
/// position in link order, its key (present when the unit was partitioned
/// apart from a coverage build, and the printed oracle is off), the link
/// symbols of the functions its module defines or declares, and its lowering,
/// which builds its LLVM context and module on the calling thread.
#[cfg(hirsel_lazy_core)]
pub(crate) struct Visit<'a> {
    pub(crate) index: usize,
    pub(crate) key: Option<hirsel_core_ids::ContentHash>,
    /// Absent for a partition lowered from the whole unit.
    pub(crate) symbols: Option<Vec<String>>,
    pub(crate) lower: LowerPartition<'a>,
}

/// What a release unit's partitions share once prepared: each partition
/// lowers from these alone, so any thread may lower any partition.
#[cfg(hirsel_lazy_core)]
struct Prepared<'u> {
    module: &'u Module,
    recipes: &'u [hirsel_core_layout::RecipeRow],
    analyses: &'u Analyses,
    roles: &'u hirsel_core_ir::roles::Facts,
    plan: Option<&'u [Vec<FuncId>]>,
    oversized: Option<usize>,
    bodies: &'u bodies::Bodies,
    scratch: &'u (dyn Fn() -> std::io::Result<std::fs::File> + Sync),
    debug_items: Option<&'u std::sync::Arc<[hirsel_core_ids::DefPath]>>,
    printed: Option<&'u std::ffi::OsStr>,
    target: Target,
    observe_charge: bool,
    number_sites: bool,
    facts: bool,
    source: SourceEmission<'u>,
    provided: EmissionFacts<'u>,
}

/// What one partition lowers from: the unit, whole or with the partition's
/// members marked (a coverage build, whose records read every body), or the
/// partition's projection.
#[cfg(hirsel_lazy_core)]
enum Input {
    Unit(Option<Vec<bool>>),
    Projected(Box<project::Projection>),
}

#[cfg(hirsel_lazy_core)]
impl Prepared<'_> {
    /// Key partition `partition` and hand its lowering to `each`.
    fn visit<R, E>(
        &self,
        partition: usize,
        each: &(dyn Fn(Visit<'_>) -> std::result::Result<R, E> + Sync),
    ) -> std::result::Result<R, Stop<E>> {
        let members = self.plan.map(|plan| plan[partition].as_slice());
        let label = members.map(|members| {
            hirsel_core_ir::source::release_partition_label(
                &self.analyses.items.function_symbols[members[0].index()],
            )
        });
        let (input, key, symbols) = match members {
            Some(members) if self.module.coverage.is_none() => {
                let projection = project::Projection::new(
                    self.module,
                    self.analyses,
                    self.roles,
                    members,
                    self.bodies,
                    (self.scratch)()?,
                )?;
                let key = self
                    .printed
                    .is_none()
                    .then(|| projection.key(self.facts))
                    .transpose()
                    .map_err(|e| Error::Llvm(e.to_string()))?;
                let symbols = projection.symbols();
                (Input::Projected(Box::new(projection)), key, Some(symbols))
            }
            members => {
                let mask = members.map(|members| {
                    let mut mask = vec![false; self.module.functions.len()];
                    for f in members {
                        mask[f.index()] = true;
                    }
                    mask
                });
                (Input::Unit(mask), None, None)
            }
        };
        // Match the whole-unit emitter's context on the former composed
        // paths, and the direct emitter's context on the x86 executable path.
        let anonymous = self.number_sites;
        let lower = Box::new(move || {
            let (module, recipes, analyses, members, roles, items, inputs) = match &input {
                Input::Unit(mask) => (
                    self.module,
                    self.recipes,
                    self.analyses,
                    mask.as_deref(),
                    self.provided.roles,
                    self.debug_items.cloned(),
                    Inputs::Frames(self.module, self.bodies),
                ),
                Input::Projected(projection) => (
                    &projection.module,
                    projection.recipes.as_slice(),
                    &projection.analyses,
                    Some(projection.members.as_slice()),
                    Some(&projection.roles),
                    self.debug_items.map(|_| projection.items.clone()),
                    Inputs::Frames(&projection.module, &projection.bodies),
                ),
            };
            let provided = EmissionFacts {
                roles,
                ..self.provided
            };
            let context = std::rc::Rc::new(
                crate::construction::Context::with_anonymous_locals(anonymous)
                    .map_err(Error::Llvm)?,
            );
            let debug = || {
                items
                    .clone()
                    .map(|items| sites::ReleaseDebug::new(items, label))
            };
            let mut native = match debug() {
                Some(debug) => sink::native::NativeSink::release(context, debug),
                None => sink::native::NativeSink::new(context),
            };
            native.no_jump_tables = provided.no_jump_tables;
            let produce = |sink: &mut dyn Sink| {
                let mut sites = self.number_sites.then(|| ReleaseSites {
                    partition: label,
                    ..ReleaseSites::default()
                });
                let foreign = emit_prepared(
                    module,
                    recipes,
                    analyses,
                    self.target,
                    self.observe_charge,
                    self.facts,
                    self.source,
                    provided,
                    members,
                    inputs,
                    &mut sites,
                    sink,
                )?;
                Ok::<_, Error>((foreign, sites.map_or_else(Vec::new, |sites| sites.bindings)))
            };
            let (foreign, sites) = produce(&mut native)?;
            let unresolved = members
                .map(|_| native.unresolved().map_err(Error::Llvm))
                .transpose()?;
            if let Some(names) = &unresolved {
                close_partition(module, recipes, &foreign, names, &mut native);
            }
            if let Some(dir) = self.printed {
                let mut text =
                    debug().map_or_else(sink::TextSink::default, sink::TextSink::release);
                text.no_jump_tables = provided.no_jump_tables;
                printed_oracle(
                    std::path::Path::new(dir),
                    module,
                    &native.print().map_err(Error::Llvm)?,
                    anonymous,
                    text,
                    |text| {
                        let (foreign, _) = produce(text)?;
                        if let Some(names) = &unresolved {
                            close_partition(module, recipes, &foreign, names, text);
                        }
                        Ok(())
                    },
                )?;
            }
            let debug_sites = native.release_debug_sites();
            let mut native = native.finish().map_err(Error::Llvm)?;
            native.share_cleanup(self.target);
            Ok((native, crate::ReleaseSites { sites, debug_sites }))
        });
        each(Visit {
            index: partition,
            key,
            symbols,
            lower,
        })
        .map_err(Stop::Each)
    }
}

/// Why a release unit stopped: its preparation or a partition's key, or the
/// first partition in link order whose `each` stopped.
#[cfg(hirsel_lazy_core)]
pub(crate) enum Stop<E> {
    Lower(Error),
    Each(E),
}

#[cfg(hirsel_lazy_core)]
impl<E> From<Error> for Stop<E> {
    fn from(error: Error) -> Self {
        Self::Lower(error)
    }
}

#[cfg(hirsel_lazy_core)]
impl<E> From<std::io::Error> for Stop<E> {
    fn from(error: std::io::Error) -> Self {
        Self::Lower(Error::Llvm(error.to_string()))
    }
}

/// The stack of a partition worker: lowering and the optimiser recurse as
/// the calling thread's do (`parts.cpp`'s `worker_stack`).
#[cfg(hirsel_lazy_core)]
const WORKER_STACK: usize = 16 << 20;

/// Prepare a release unit of package `own`, then hand each partition
/// ([`partitions`]) to `each` on the scheduled threads
/// ([`hirsel_guard::in_order_on`]) and return what `each` made of them in
/// link order. A partition's key is available before its LLVM context or
/// module exists, and each partition lowers from its projection alone, so the
/// threads change no partition's output. One worker visits the partitions in
/// link order on the calling thread.
#[cfg(hirsel_lazy_core)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_release_unit<R: Send, E: Send>(
    module: Module,
    own: &hirsel_core_ids::PackageId,
    roles: &hirsel_core_ir::roles::Facts,
    target: Target,
    observe_charge: bool,
    number_sites: bool,
    neutral: &BTreeSet<hirsel_core_ids::ContentHash>,
    bound: usize,
    schedule: impl FnOnce(Option<usize>) -> (usize, usize),
    scratch: impl Fn() -> std::io::Result<std::fs::File> + Sync,
    each: &(dyn Fn(Visit<'_>, usize) -> std::result::Result<R, E> + Sync),
) -> std::result::Result<Vec<R>, Stop<E>> {
    use hirsel_core_ids::ice::{self, Phase};
    let _ice = ice::enter(Phase::Llvm, None);
    with_prepared(
        module,
        Some((own, bound)),
        roles,
        target,
        observe_charge,
        number_sites,
        neutral,
        scratch,
        |prepared, count| {
            let (workers, jobs) = schedule(prepared.oversized);
            let each = &|visit: Visit<'_>| each(visit, jobs);
            let workers = if prepared.printed.is_some() {
                1
            } else {
                workers.clamp(1, count)
            };
            if workers == 1 {
                return (0..count)
                    .map(|partition| prepared.visit(partition, each))
                    .collect();
            }
            // The first stop in link order is the unit's.
            let parent = ice::Parent::capture();
            hirsel_guard::in_order_on(
                hirsel_guard::Pool {
                    threads: workers,
                    stack: WORKER_STACK,
                },
                (0..count).collect(),
                |partition| {
                    let _ice = parent.enter();
                    prepared.visit(partition, each)
                },
            )
        },
    )
}

/// Define the statics a partition's bodies read, declare the other
/// partitions' bodies they call ([`Foreign`]), and mark the module a release
/// partition for the optimiser (`hirsel_llvm_release_partition`).
#[cfg(hirsel_lazy_core)]
fn close_partition(
    module: &Module,
    recipes: &[hirsel_core_layout::RecipeRow],
    foreign: &Foreign,
    unresolved: &[String],
    sink: &mut dyn Sink,
) {
    for name in unresolved {
        if !foreign.contains_key(name)
            && let Some(i) = name.strip_prefix('s').and_then(|i| i.parse::<usize>().ok())
            && i < module.statics.len()
        {
            define_static(module, recipes, i, sink);
        }
    }
    for name in unresolved {
        if let Some((signature, attrs)) = foreign.get(name) {
            sink.declare(name, signature, attrs);
        }
    }
    sink.named_metadata("hirsel.partition", &[]);
}
