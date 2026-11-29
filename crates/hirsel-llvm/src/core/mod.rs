//! Direct emission of CoreIR functions, failure edges and storage recipes.

use hirsel_core_layout::abi_layout as memory_layout;

mod abi;
mod alias;
mod bytes;
mod case;
mod cleanup;
mod collections;
mod contain;
#[cfg(all(test, not(hirsel_lazy_core)))]
mod copy_tests;
mod coverage;
mod debug;
pub use debug::finish_native_object;
mod split;
mod step_free;
pub use split::{rewrite_std_symbols, split_native_object, strong_definitions, undefined_symbols};
mod empty;
mod engine;
pub use engine::{
    NO_FACTS_VARIABLE, PARTITION_VARIABLE, facts_enabled, partition_instructions, supports_target,
};
mod expose;
mod fast;
mod flow;
mod forward;
mod frame;
mod growth;
mod inlining;
mod law;
mod optimized_ir;
#[cfg(hirsel_lazy_core)]
mod oracle;
mod pack_code;
mod partition;
pub use optimized_ir::*;
#[cfg(hirsel_lazy_core)]
use oracle::printed_oracle;
use partition::{Analyses, Foreign, ForeignBody, bodies, define_static, foreign_symbols, prepare};
#[cfg(hirsel_lazy_core)]
pub(crate) use partition::{LowerPartition, emit_release_unit};
mod scalar;
mod simd;
mod sink;
mod sites;
mod stack;
mod steps;
mod storage;
#[cfg(all(test, not(hirsel_lazy_core)))]
mod target_tests;
mod task_entry;
mod tasks;
#[cfg(all(test, not(hirsel_lazy_core)))]
mod tests;
mod values;
mod versions;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt::{self, Write};

use sink::{
    Binary, CONTEXT, CallAttrs, Cast, Extension, FnAttrs, FnSig, Global, Inline, Label, Linkage,
    Local, MdItem, Memory, Metadata, Operation, Ordering, Parameter, Predicate, Scoped, Sink, Type,
    Value,
};

use hirsel_core_ir::failure;
use hirsel_core_ir::*;
use hirsel_core_layout::{
    Target,
    isa::{Level, X86_64_LEVELS},
};

#[cfg(not(hirsel_lazy_core))]
use crate::context::{Context, Module as LlvmModule, TargetMachine};

/// Optimisation of the generated object. All levels preserve checked arithmetic.
#[derive(Clone, Copy, Debug, Default)]
pub enum Optimization {
    #[default]
    None,
    Speed,
}

#[derive(Clone, Copy)]
struct SourceEmission<'s> {
    batch_steps: bool,
    test_hooks: bool,
    relocatable_sites: bool,
    debug_lines: bool,
    /// Without relocatable sites, each item's first site word
    /// (`SourceMap::item_sites`); empty means the module's own
    /// (`source::module_sites`), as the evaluator's.
    fixed_sites: &'s [u64],
}

/// An operation whose native contract has not been implemented yet, or a tool error.
#[derive(Debug)]
pub enum Error {
    Unsupported(String),
    Llvm(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(s) => write!(f, "CoreIR LLVM emission does not yet implement {s}"),
            Self::Llvm(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

/// The FORM instance link name, shared by declarations, definitions and callers.
pub fn symbol(module: &Module, function: FuncId) -> String {
    hirsel_core_ir::symbol(module.code_identity(function))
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
/// stand-in from the place. Every other parameter, and every parameter when the
/// emitter has no role facts, keeps the pointer ABI.
fn carriers(
    module: &Module,
    recipes: &[hirsel_core_layout::RecipeRow],
    facts: Option<&hirsel_core_ir::roles::Facts>,
    f: FuncId,
    sig: &Signature,
    locals: &[Local],
) -> String {
    let mut out = String::new();
    let Some(facts) = facts else {
        return out;
    };
    for (i, p) in sig.params.iter().enumerate() {
        let Param::Address {
            place: PlaceTy::Declared(t),
            loan,
        } = p
        else {
            continue;
        };
        if !hirsel_core_ir::roles::carrier(module, *t) || !facts.place_blind(f, i as u32) {
            continue;
        }
        let Some(at) = locals.iter().position(|l| *l == Local::Param(i)) else {
            continue;
        };
        if !out.is_empty() {
            out.push(',');
        }
        let kind = if *loan == Loan::View { 'v' } else { 'm' };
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

/// Emit x86-64 System V LLVM IR directly from CoreIR.
///
/// Functions take FORM v1a's hidden task context before the destination.
/// Exports and function pointers return scalar results followed by failure status.
/// Proven infallible bodies use a private direct-call ABI without that status,
/// and a body returning a `Result` with a scalar `Ok` returns that case in
/// registers with an outcome byte (abi::Return::ok).
/// This function trusts its producer's IR and layout recipes.
pub fn emit_ir(module: &Module) -> Result<String> {
    emit_ir_with_charge_observation(module, false)
}

/// Optional diagnostic emission; timings of these objects are not performance samples.
pub fn emit_ir_with_charge_observation(module: &Module, observe_charge: bool) -> Result<String> {
    emit_ir_for_target(module, Target::X86_64Linux, observe_charge, &[])
}

/// Emit CoreIR with the requested Linux calling convention. A cause's site word is
/// `sites[item] + start` (`SourceMap::item_sites` over the module's items).
pub fn emit_ir_for_target(
    module: &Module,
    target: Target,
    observe_charge: bool,
    sites: &[u64],
) -> Result<String> {
    emit_ir_target_with_facts(
        module,
        target,
        observe_charge,
        facts_enabled(),
        SourceEmission {
            batch_steps: true,
            test_hooks: cfg!(test),
            relocatable_sites: false,
            debug_lines: false,
            fixed_sites: sites,
        },
    )
}

#[cfg(all(test, not(hirsel_lazy_core)))]
fn emit_ir_with_facts(module: &Module, observe_charge: bool, facts: bool) -> Result<String> {
    emit_ir_target_with_facts(
        module,
        Target::X86_64Linux,
        observe_charge,
        facts,
        SourceEmission {
            batch_steps: true,
            test_hooks: cfg!(test),
            relocatable_sites: false,
            debug_lines: false,
            fixed_sites: &[],
        },
    )
}

fn emit_ir_target_with_facts(
    module: &Module,
    target: Target,
    observe_charge: bool,
    facts: bool,
    source: SourceEmission,
) -> Result<String> {
    emit_ir_target_with_role_facts(module, target, observe_charge, facts, source, None)
}

fn emit_ir_target_with_role_facts(
    module: &Module,
    target: Target,
    observe_charge: bool,
    facts: bool,
    source: SourceEmission,
    provided_roles: Option<&hirsel_core_ir::roles::Facts>,
) -> Result<String> {
    let mut text = sink::TextSink::default();
    emit_module(
        Cow::Borrowed(module),
        target,
        observe_charge,
        facts,
        source,
        EmissionFacts {
            roles: provided_roles,
            ..EmissionFacts::default()
        },
        &mut text,
    )?;
    Ok(text.finish())
}

/// Deferred module items in the order of their LLVM text lines: globals, then
/// declarations by result type and name, then the shared byte order.
struct Items {
    function_symbols: Vec<String>,
    versioned: Option<Vec<bool>>,
    /// The free body each selecting entry chooses with no step bound current.
    step_dispatch: Vec<Option<FuncId>>,
    callback_sites: Option<inlining::CallbackSites>,
    pending: std::collections::BTreeMap<String, Item>,
    release_sites: Option<ReleaseSites>,
    /// The types ordinary glue cleans with `core_direct_T` (cleanup::direct_types).
    direct: BTreeSet<usize>,
}
#[derive(Default)]
struct ReleaseSites {
    partition: Option<u32>,
    names: std::collections::HashMap<(ItemId, u32), String>,
    /// The next ordinal of each owner's release sites.
    next: std::collections::HashMap<hirsel_core_ids::DefPath, u32>,
    bindings: Vec<source::ReleaseSite>,
}
enum Item {
    Global(Global),
    Declare(String, FnSig, FnAttrs),
    CompareBytes(bool),
    /// A counted type's out-of-line last release, defined after every body
    /// that may call it (cleanup::release_lasts).
    ReleaseLast(u32, bool),
}
impl Items {
    fn new(module: &Module) -> Self {
        Self {
            function_symbols: module.link_symbols(),
            versioned: None,
            step_dispatch: vec![None; module.functions.len()],
            callback_sites: None,
            pending: Default::default(),
            release_sites: None,
            direct: BTreeSet::new(),
        }
    }
    fn is_versioned(&self, function: FuncId) -> bool {
        self.versioned.as_ref().is_some_and(|v| v[function.index()])
    }
    fn function_symbol(&self, function: FuncId) -> &str {
        &self.function_symbols[function.index()]
    }
    fn insert(&mut self, key: String, item: Item) {
        self.pending.entry(key).or_insert(item);
    }
    pub fn global(&mut self, global: Global) {
        let mut key = String::new();
        sink::write_global(&mut key, &global.name).unwrap();
        key.push(' ');
        self.insert(key, Item::Global(global));
    }
    pub fn declare(&mut self, name: &str, sig: FnSig, attrs: FnAttrs) {
        let mut key = String::from("declare ");
        sink::result_type(&mut key, &sig);
        key.push(' ');
        sink::write_global(&mut key, name).unwrap();
        key.push('(');
        self.insert(key, Item::Declare(name.into(), sig, attrs));
    }
    pub fn compare_bytes(&mut self, facts: bool) {
        self.insert(
            "define private signext i8 @core_compare_bytes(".into(),
            Item::CompareBytes(facts),
        );
    }
    /// Request `t`'s last-release body and return its name.
    pub fn release_last(&mut self, t: u32, atomic: bool) -> String {
        let name = release_last_name(t, atomic);
        self.insert(
            format!("define private void @{name}("),
            Item::ReleaseLast(t, atomic),
        );
        name
    }
    fn take_release_lasts(&mut self) -> Vec<(u32, bool)> {
        let mut lasts = Vec::new();
        self.pending.retain(|_, item| match item {
            Item::ReleaseLast(t, atomic) => {
                lasts.push((*t, *atomic));
                false
            }
            _ => true,
        });
        lasts
    }
    /// Emit the pending items; the release sites go on to a next partition.
    fn emit(self, sink: &mut dyn Sink) -> Option<ReleaseSites> {
        for item in self.pending.into_values() {
            match item {
                Item::Global(global) => sink.global(&global),
                Item::Declare(name, sig, attrs) => sink.declare(&name, &sig, &attrs),
                Item::CompareBytes(facts) => bytes::define_compare_bytes(sink, facts),
                Item::ReleaseLast(..) => unreachable!("last releases are defined before items"),
            }
        }
        self.release_sites
    }
}

fn release_last_name(t: u32, atomic: bool) -> String {
    format!(
        "core_release_last_{t}_{}",
        if atomic { "arc" } else { "rc" }
    )
}

#[derive(Clone, Copy, Default)]
struct EmissionFacts<'a> {
    roles: Option<&'a hirsel_core_ir::roles::Facts>,
    neutral: Option<&'a BTreeSet<hirsel_core_ids::ContentHash>>,
    prepay_step_trees: bool,
    release_sites: bool,
    versions: Option<&'a BTreeSet<hirsel_core_ids::ContentHash>>,
    no_jump_tables: bool,
}
#[cfg(hirsel_lazy_core)]
pub(crate) fn versioned_program(modules: &[&Module]) -> BTreeSet<hirsel_core_ids::ContentHash> {
    versions::program(modules)
}
#[cfg(hirsel_lazy_core)]
pub(crate) fn step_neutral_program(modules: &[&Module]) -> BTreeSet<hirsel_core_ids::ContentHash> {
    steps::program_neutral(modules)
}

/// Lower one CoreIR module, item by item in module order, into `sink`. Native
/// layout and exposure change an owned module in place, a borrowed one's copy.
fn emit_module(
    module: Cow<'_, Module>,
    target: Target,
    observe_charge: bool,
    facts: bool,
    source: SourceEmission,
    provided: EmissionFacts<'_>,
    sink: &mut dyn Sink,
) -> Result<Vec<source::ReleaseSite>> {
    let recipes = hirsel_core_layout::compute(&module.types).expect("producer layouts");
    let module = prepare(module, &recipes, source, provided);
    let mut sites = provided.release_sites.then(ReleaseSites::default);
    let analyses = Analyses::new(&module, &recipes, source, provided, facts);
    emit_prepared(
        &module,
        &recipes,
        &analyses,
        target,
        observe_charge,
        facts,
        source,
        provided,
        None,
        &mut sites,
        sink,
    )?;
    Ok(sites.map_or_else(Vec::new, |sites| sites.bindings))
}

/// Lower the prepared `module` into `sink`: every body, or with `members`
/// only the members' (a release partition). A partition's bodies are hidden
/// globals, and it returns how each other body is declared ([`Foreign`]).
/// `release_sites` provides this partition's site namespace and collects bindings.
#[allow(clippy::too_many_arguments)]
fn emit_prepared(
    module: &Module,
    recipes: &[hirsel_core_layout::RecipeRow],
    analyses: &Analyses,
    target: Target,
    observe_charge: bool,
    facts: bool,
    source: SourceEmission,
    provided: EmissionFacts<'_>,
    members: Option<&[bool]>,
    release_sites: &mut Option<ReleaseSites>,
    sink: &mut dyn Sink,
) -> Result<Foreign> {
    let member = |i: usize| members.is_none_or(|members| members[i]);
    // A partition's own bodies stay global for the others, never exported.
    let own = if members.is_some() {
        Linkage::Hidden
    } else {
        Linkage::Internal
    };
    let mut foreign = Foreign::new();
    let own_sites;
    let fixed_sites = if source.relocatable_sites || !source.fixed_sites.is_empty() {
        source.fixed_sites
    } else {
        own_sites = hirsel_core_ir::source::module_sites(module);
        &own_sites
    };
    let mut items = analyses.items();
    if items.versioned.is_some() {
        sink.global(&Global {
            name: "hirsel_core_isa_level".into(),
            linkage: Linkage::External,
            constant: false,
            externally_initialized: false,
            ty: Type::I8,
            init: None,
            align: 1,
            absolute_symbol: false,
            section: None,
        });
    }
    items.release_sites = release_sites.take();
    let batch_steps = source.batch_steps;
    // Shared nodes: !0 weights a likely branch, !1 is the invariant.load list.
    sink.metadata(
        0,
        &Metadata::Tuple {
            distinct: false,
            items: vec![
                MdItem::String("branch_weights".into()),
                MdItem::I32(2000),
                MdItem::I32(1),
            ],
        },
    );
    sink.metadata(
        1,
        &Metadata::Tuple {
            distinct: false,
            items: vec![],
        },
    );
    // A partition defines the statics its bodies read once they are lowered
    // (`define_static`).
    if members.is_none() {
        for i in 0..module.statics.len() {
            define_static(module, recipes, i, sink);
        }
    }
    let records = coverage::records(module, target, sink)?;
    // Each function a body of this unit describes, its descriptor `{code,
    // length, revision}` then the identity bytes, defined weak beside the
    // described instance: every unit that describes it defines it, and
    // the linker keeps one per program, as it keeps one body. `revision`
    // addresses its revision root's carrier (`Module::revision_root`): an
    // item's is defined here plain weak as `{0, 0, 0}` so that a link that
    // knows the reach defines over it (a library that lends its bodies
    // declares it); an intrinsic's holds its revision, weak_odr.
    let mut described = BTreeSet::new();
    let mut revisions = BTreeSet::new();
    for (function, identity, _) in analyses.descriptors.refs(members) {
        let function_symbol = items.function_symbol(function);
        let name = module.descriptor_symbol(function, function_symbol);
        if !described.insert(name.clone()) {
            continue;
        }
        let root = &analyses.descriptors.roots[&function];
        let revision = hirsel_core_ir::revision_symbol(root.identity().digest());
        if revisions.insert(revision.clone()) {
            let (linkage, init) = match &root {
                hirsel_core_ir::RevisionRoot::Item(_) => (Linkage::Weak, Value::Zero),
                hirsel_core_ir::RevisionRoot::Intrinsic(identity) => {
                    let bytes = format!("{revision}.bytes");
                    sink.global(&Global {
                        name: bytes.clone().into(),
                        linkage: Linkage::Private,
                        constant: true,
                        externally_initialized: false,
                        ty: Type::bytes(32),
                        init: Some(Value::Bytes(
                            hirsel_core_ir::intrinsic_revision(identity).0.to_vec(),
                        )),
                        align: 1,
                        absolute_symbol: false,
                        section: None,
                    });
                    let fields = vec![
                        (Type::Ptr, Value::global(bytes)),
                        (Type::I64, Value::Int(32)),
                        (Type::I64, Value::Int(0)),
                    ];
                    (
                        Linkage::WeakOdr,
                        Value::Struct {
                            packed: false,
                            fields,
                        },
                    )
                }
            };
            sink.global(&Global {
                name: revision.clone().into(),
                linkage,
                constant: true,
                externally_initialized: false,
                ty: Type::structure([Type::Ptr, Type::I64, Type::I64]),
                init: Some(init),
                align: 8,
                absolute_symbol: false,
                section: None,
            });
        }
        let bytes = module.statics[identity.index()].literal_bytes().unwrap();
        let identity = Type::bytes(bytes.len() as u64);
        sink.global(&Global {
            name: name.into(),
            linkage: Linkage::WeakOdr,
            constant: true,
            externally_initialized: false,
            ty: Type::structure([Type::Ptr, Type::I64, Type::Ptr, identity.clone()]),
            init: Some(Value::Struct {
                packed: false,
                fields: vec![
                    (Type::Ptr, Value::global(function_symbol.to_owned())),
                    (Type::I64, Value::Int(bytes.len() as i128)),
                    (Type::Ptr, Value::global(revision)),
                    (identity, Value::Bytes(bytes.to_vec())),
                ],
            }),
            align: 8,
            absolute_symbol: false,
            section: None,
        });
    }
    let mut next_scope = alias::private_steps(sink);
    let failures = &analyses.failures;
    let neutral_functions = analyses.step_neutral.as_slice();
    let call_layouts = &analyses.call_layouts;
    let debug = if source.debug_lines {
        sites::debug_plan(
            module,
            &items.function_symbols,
            items.versioned.as_deref(),
            &items.step_dispatch,
            failures,
            call_layouts,
            provided.release_sites,
            items
                .release_sites
                .as_ref()
                .and_then(|sites| sites.partition),
            members,
            &mut next_scope,
            sink,
        )
    } else {
        sites::DebugPlan::default()
    };
    let role_facts = provided
        .roles
        .or(analyses.local_roles.as_ref())
        .filter(|_| facts);
    for (i, f) in module.functions.iter().enumerate() {
        let sig = &module.signatures[f.signature.index()];
        let has_status = f.pack_export || failures.may_fail[i];
        let abi = if f.pack_export {
            abi::Return::pack_export(target)
        } else {
            abi::Return::private(target, sig, call_layouts, has_status, f.body.is_some())
        };
        // A body whose convention differs from the public one keeps it under a
        // suffixed private symbol, behind a public wrapper of the same name.
        // PACK-15 exports always use their fixed C-ABI signature directly.
        let ok = abi.ok.is_some();
        let private = !f.pack_export && (ok || !has_status);
        let suffix = if f.pack_export {
            ""
        } else {
            abi::private_suffix(has_status, ok)
        };
        let mut name = items.function_symbols[i].clone();
        let versioned = !f.pack_export && items.is_versioned(FuncId(i as u32));
        let (mut params, locals) = if f.pack_export {
            abi.pack_export_parameters(sig, facts, |place| place_size(module, recipes, place))
        } else {
            abi.parameters(sig, call_layouts, facts, |place| {
                place_size(module, recipes, place)
            })
        };
        let Some(body) = &f.body else {
            let signature = abi.signature(params);
            if !versioned || !sig.has_vectors() {
                sink.declare(&name, &signature, &FnAttrs::default());
            }
            if versioned {
                for &level in X86_64_LEVELS {
                    let attrs = FnAttrs {
                        level: Some(level),
                        ..FnAttrs::default()
                    };
                    sink.declare(&versions::symbol(&name, level), &signature, &attrs);
                }
            }
            continue;
        };
        let body_attrs = analyses.body_attrs(
            module,
            recipes,
            role_facts,
            FuncId(i as u32),
            &locals,
            facts,
        );
        if !member(i) {
            foreign_symbols(
                &mut foreign,
                ForeignBody {
                    name: &name,
                    free: items.step_dispatch[i].is_some(),
                    versioned,
                    stubs: versioned && !sig.has_vectors(),
                    suffix,
                    private,
                    body: abi.signature(params),
                    public: |wrapper| {
                        let public = abi::Return::for_signature(target, sig, call_layouts, true);
                        let (params, _) =
                            public.parameters(sig, call_layouts, wrapper && facts, |place| {
                                place_size(module, recipes, place)
                            });
                        public.signature(params)
                    },
                    attrs: body_attrs,
                },
            );
            continue;
        }
        if versioned && !sig.has_vectors() {
            if private {
                versions::stub(
                    sink,
                    &name,
                    &abi.signature(params.clone()),
                    &locals,
                    own,
                    suffix,
                );
            }
            let public = abi::Return::for_signature(target, sig, call_layouts, true);
            let (params, locals) = public.parameters(sig, call_layouts, false, |_| 0);
            versions::stub(
                sink,
                &name,
                &public.signature(params),
                &locals,
                Linkage::WeakOdr,
                "",
            );
        }
        let definition = module.instances[f.instance.index()].definition.to_string();
        let append_fast = definition == "core@1/string/push_char";
        let shadow_callee = append_fast
            .then(|| {
                body.calls.iter().find_map(|call| {
                    let Callee::Direct(id) = call.callee else {
                        return None;
                    };
                    (module.instances[module.functions[id.index()].instance.index()]
                        .definition
                        .to_string()
                        == "core@1/string/push_scalar"
                        && role_facts.is_some_and(|r| r.place_blind(id, 0)))
                    .then_some(id)
                })
            })
            .flatten();
        let variants = if versioned { X86_64_LEVELS.len() } else { 1 };
        let mut abi = Some(abi);
        for variant in 0..variants {
            let level = versioned.then(|| X86_64_LEVELS[variant]);
            let name = match level {
                Some(level) => versions::symbol(&name, level),
                None => std::mem::take(&mut name),
            };
            let (signature_abi, signature_params) = if variant + 1 == variants {
                (abi.take().unwrap(), std::mem::take(&mut params))
            } else {
                (
                    abi::Return::private(target, sig, call_layouts, has_status, true),
                    params.clone(),
                )
            };
            let function_debug = debug.get(i, level);
            let aliases = role_facts.as_ref().and_then(|r| {
                alias::Scopes::new(
                    module,
                    r,
                    FuncId(i as u32),
                    &name,
                    &mut next_scope,
                    sink,
                    &mut items,
                )
            });
            let flow = flow::Flow::new(body);
            let mut e = FunctionEmitter {
                function: Some(FuncId(i as u32)),
                level,
                call_layouts: Some(call_layouts),
                append_fast,
                shadow_callee,
                caller_site: if f.pack_export {
                    int(0)
                } else {
                    Value::Local(Local::CALLER_SITE)
                },
                caller_site_owner: int(0),
                debug_location: function_debug.map(|d| d.location(None)),
                anchor: None,
                relocatable_sites: source.relocatable_sites,
                fixed_sites,
                test_hooks: source.test_hooks,
                value_slots: values::slots(body, &flow),
                static_vectors: f.versioned.then(|| simd::static_vectors(body)),
                literals: Vec::new(),
                address_slots: values::address_slots(body, &flow),
                scoped: hirsel_core_ir::extent::scoped_slots(body, &module.signatures),
                live: None,
                scoped_ended: false,
                current: None,
                exits: Vec::new(),
                exit_live: Some(Vec::new()),
                raised_exit: None,
                step_labels: Default::default(),
                unchecked_steps: false,
                precharge: None,
                step_neutral: Some(neutral_functions),
                step_counter: None,
                neutral_step_call: false,
                contain: Default::default(),
                row: 0,
                view_invariants: Vec::new(),
                view_ends_before_exit: false,
                aliases,
                pointer_origins: if facts {
                    storage::pointer_origins(body, &module.signatures[f.signature.index()])
                } else {
                    Box::default()
                },
                module,
                body,
                recipes: &recipes,
                abi: signature_abi,
                has_status,
                failures: failures,
                constants: &failures.constants[i],
                observe_charge,
                law: hirsel_core_ir::law::Hooks::pick(module, f, body, &recipes),
                facts,
                empty_bounds: if observe_charge {
                    empty::EmptyBounds::default()
                } else {
                    empty::EmptyBounds::new(body, &failures.constants[i])
                },
                sink: &mut *sink,
                items: &mut items,
                next: 0,
                fixed_point: None,
                fixed_rank: None,
                coverage: records.get(i).and_then(Option::as_ref),
            };
            // A selecting entry takes the function's symbol; its checked body
            // keeps the direct calls.
            let free_body = e.items.step_dispatch[i];
            let body_base = match free_body {
                Some(_) => step_free::checked(&name),
                None => name.clone(),
            };
            let body_name = format!("{body_base}{suffix}");
            let attrs = FnAttrs {
                linkage: if private { own } else { Linkage::WeakOdr },
                level,
                subprogram: function_debug.map(|d| d.scope),
                ..body_attrs.clone()
            };
            let signature = e.abi.signature(signature_params);
            e.sink
                .begin_function(&body_name, &signature, &locals, &attrs);
            if hirsel_core_ir::source::inherits_site(&module.instances[f.instance.index()]) {
                e.capture_caller_site_owner();
            }
            if body.insts.iter().any(|i| matches!(i, Inst::Step { .. })) {
                let counter = Local::Named("hirsel.step.counter");
                e.sink.alloca(counter, &Type::I64, 8);
                e.step_counter = Some(counter.into());
                e.reload_steps();
            }
            // Eager and lazy objects use the same exact-metering CFG at every
            // optimization level. LLVM promotes its joins to registers at Speed.
            let step_loops = if batch_steps {
                steps::loops(module, body, e.constants, neutral_functions)
            } else {
                Vec::new()
            };
            let step_regions = if batch_steps {
                steps::regions(module, body, neutral_functions, &step_loops)
            } else {
                Vec::new()
            };
            e.open_contain(&step_loops, &step_regions);
            let step_groups = body
                .blocks
                .iter()
                .map(|b| {
                    if batch_steps {
                        steps::groups(module, body, neutral_functions, b.insts)
                    } else {
                        Default::default()
                    }
                })
                .collect::<Vec<_>>();
            if !step_loops.is_empty()
                || !step_regions.is_empty()
                || step_groups.iter().any(|g| !g.is_empty())
            {
                // Both loop copies define the same source values and addresses.
                // Entry allocas give mem2reg their joins before ordinary O3 runs.
                e.value_slots.fill(true);
                e.address_slots.fill(true);
            }
            for (i, t) in body.values.iter().enumerate() {
                if e.value_slots[i] {
                    e.sink.alloca(Local::Value(i), &ty(*t), 0);
                }
            }
            e.allocate_storage();
            for i in 0..body.addresses.len() {
                if e.address_slots[i] {
                    e.sink.alloca(Local::Address(i), &Type::Ptr, 0);
                }
            }
            let step_ends = step_loops
                .iter()
                .map(|_| e.step_window())
                .collect::<Vec<_>>();
            let region_windows = step_regions
                .iter()
                .map(|_| e.step_window())
                .collect::<Vec<_>>();
            // A constant is a literal at each use: it has no effects or operands, and
            // a value defined once for the whole function would be live, and spilled,
            // across all of it.
            e.literals = vec![None; body.values.len()];
            for inst in &body.insts {
                if let Inst::Const { result, bits } = *inst {
                    e.literals[result.index()] = Some(e.literal(result, bits));
                }
            }
            if let Some(record) = e.abi.record {
                e.sink.alloca(Local::DEST, &Type::bytes(record.size), 8);
            }
            if let Some(ok) = e.abi.ok {
                e.sink
                    .alloca(Local::DEST, &Type::bytes(ok.ok.size), ok.align as u32);
            }
            for (i, v) in body.blocks[0]
                .params
                .get(&body.pools.values)
                .unwrap()
                .iter()
                .enumerate()
            {
                let parameter = if sig.dest.is_some() && i == 0 {
                    Local::DEST.into()
                } else {
                    let index = i - usize::from(sig.dest.is_some());
                    if !f.pack_export
                        && let Some(record) = call_layouts.parameter(sig.params[index])
                    {
                        let place = e.temp(Type::bytes(record.size));
                        let values: Vec<_> = (0..record.fields().len())
                            .map(|j| Local::ParamField(index, j).into())
                            .collect();
                        e.store_record(record, &place, &values);
                        place
                    } else {
                        Local::Param(index).into()
                    }
                };
                e.put(*v, &parameter);
            }
            if let Some(scopes) = e.aliases.as_ref().map(|a| a.declared().to_vec()) {
                e.declare_scopes(&scopes);
            }
            let mut forwarding = forward::Forwarding::native(body, sig, call_layouts);
            // A view freezes the carrier header throughout the activation, even
            // across calls through an opaque capture. End the invariant before
            // returning, and keep frame-safe tail calls in tail position.
            if facts
                && !(0..body.blocks.len()).any(|b| {
                    forwarding
                        .ending(module, &recipes, sig, e.constants, b)
                        .is_some_and(|ending| ending.frame_safe)
                })
            {
                for (index, param) in sig.params.iter().enumerate() {
                    if let Param::Address {
                        place: PlaceTy::Declared(t),
                        loan: Loan::View,
                    } = *param
                        && hirsel_core_ir::roles::carrier(module, t)
                    {
                        let bytes = e.place_layout(PlaceTy::Declared(t)).0;
                        let pointer = Value::Local(Local::Param(index));
                        let token = e.intrinsic(
                            "llvm.invariant.start.p0",
                            Type::Ptr,
                            &[word(int(bytes)), ptr(pointer.clone())],
                        );
                        e.view_invariants.push((token, pointer, bytes));
                    }
                }
                // The inliner prices a loop body with its exits. Keep the
                // ends on the incoming paths of an existing scoped exit so
                // folding the epilogue does not change that decision early.
                e.view_ends_before_exit = !e.view_invariants.is_empty()
                    && attrs.inline == Inline::Default
                    && e.scoped.slots.iter().any(|&scoped| scoped)
                    && !empty::loop_free(body);
            }
            let fills = hirsel_core_ir::fills::fills(body);
            e.set_flag(0, None);
            e.br(Label::block(0u32));
            for (i, b) in body.blocks.iter().enumerate() {
                e.block(Label::block(i));
                e.enter_block(i);
                e.law_enter(i);
                if let Some((number, plan)) = step_loops
                    .iter()
                    .enumerate()
                    .find(|(_, p)| p.reserve == i && p.reserve != p.header)
                {
                    e.step_dispatch(plan, step_ends[number], number);
                }
                if let Some((number, plan)) =
                    step_regions.iter().enumerate().find(|(_, p)| p.header == i)
                {
                    e.region_dispatch(plan, region_windows[number], number);
                }
                let ending = forwarding.ending(module, &recipes, sig, e.constants, i);
                let mut returned = false;
                let fill = fills.get(i).copied().flatten();
                let groups = &step_groups[i];
                let skipped = groups
                    .values()
                    .flat_map(|g| g.start + 1..g.end)
                    .collect::<BTreeSet<_>>();
                for (offset, inst) in b.insts.get(&body.insts).unwrap().iter().enumerate() {
                    let index = b.insts.start as usize + offset;
                    if skipped.contains(&index) {
                        continue;
                    }
                    e.debug_location = function_debug.map(|d| d.location(body.inst_anchors[index]));
                    if let Some(fill) = fill {
                        e.bulk_fill(fill)?;
                        for index in b.insts.start as usize..(b.insts.start + b.insts.len) as usize
                        {
                            e.ends_after(index);
                        }
                        break;
                    }
                    if let Some(group) = groups.get(&index) {
                        e.step_effect_group(*group, |anchor| {
                            function_debug.map(|d| d.location(anchor))
                        })?;
                        continue;
                    }
                    if e.law.is_none()
                        && let Some(ending) = &ending
                        && offset == ending.prefix
                        && {
                            e.anchor = body.inst_anchors[b.insts.start as usize + offset];
                            e.return_call(&body.calls[ending.call.index()], ending, call_layouts)
                        }
                    {
                        returned = true;
                        break;
                    }
                    if !matches!(inst, Inst::Const { .. }) {
                        e.inst(inst, index)?;
                    }
                }
                if !returned {
                    e.anchor = b.anchor;
                    e.debug_location = function_debug.map(|d| d.location(b.anchor));
                    if let Some((number, plan)) = step_loops
                        .iter()
                        .enumerate()
                        .find(|(_, p)| p.header == i && p.reserve == i)
                    {
                        e.step_dispatch(plan, step_ends[number], number);
                    } else {
                        e.term(i)?;
                    }
                }
            }
            for (number, plan) in step_loops.iter().enumerate() {
                e.step_versions(plan, step_ends[number], number, |anchor| {
                    function_debug.map(|d| d.location(anchor))
                })?;
            }
            for (number, plan) in step_regions.iter().enumerate() {
                e.region_version(plan, region_windows[number], number, |anchor| {
                    function_debug.map(|d| d.location(anchor))
                })?;
            }
            e.finish_exit();
            e.finish_raised_exit();
            e.sink.end_function();
            e.current = None;
            e.step_counter = None;
            if let Some(free) = free_body {
                let free = format!("{}{suffix}", e.items.function_symbols[free.index()]);
                step_free::stub(
                    &mut *e.sink,
                    &format!("{name}{suffix}"),
                    &body_name,
                    &free,
                    &signature,
                    &locals,
                    attrs.linkage,
                );
            }
            if private {
                e.public_wrapper(
                    &name,
                    sig,
                    call_layouts,
                    facts,
                    function_debug.and_then(|d| d.wrapper),
                    has_status,
                );
            }
        }
    }
    cleanup::drop_glue(
        module,
        members,
        target,
        &recipes,
        failures,
        facts,
        source.test_hooks,
        sink,
        &mut items,
    )?;
    task_entry::emit(
        module, members, target, &recipes, analyses, facts, sink, &mut items,
    )?;
    let lasts = items.take_release_lasts();
    cleanup::release_lasts(
        module, target, &recipes, failures, facts, &lasts, sink, &mut items,
    )?;
    *release_sites = items.emit(sink);
    coverage::retain(&records, sink);
    Ok(foreign)
}

/// The native size of a parameter's place.
fn place_size(module: &Module, recipes: &[hirsel_core_layout::RecipeRow], place: PlaceTy) -> u64 {
    match place {
        PlaceTy::Value(t) => size(t),
        PlaceTy::Declared(t)
            if matches!(
                module.types[t.index()].repr,
                hirsel_core_layout::Repr::Resource | hirsel_core_layout::Repr::Region
            ) =>
        {
            8
        }
        PlaceTy::Declared(t) => match &recipes[t.index()].layout {
            hirsel_core_layout::Layout::Fixed(layout) => layout.size,
            _ => unreachable!("address parameter has a fixed native place"),
        },
    }
}

/// Lower one owned unit directly into a native module of `context`.
#[cfg(hirsel_lazy_core)]
pub(crate) fn emit_native_module_in_context(
    module: &Module,
    target: Target,
    context: std::rc::Rc<crate::construction::Context>,
    roles: &hirsel_core_ir::roles::Facts,
    observe_charge: bool,
    debug_lines: bool,
    neutral: &BTreeSet<hirsel_core_ids::ContentHash>,
    versions: Option<&BTreeSet<hirsel_core_ids::ContentHash>>,
) -> Result<crate::construction::NativeModule> {
    native_module(
        module,
        target,
        context,
        observe_charge,
        SourceEmission {
            batch_steps: true,
            test_hooks: cfg!(test),
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
        EmissionFacts {
            roles: Some(roles),
            neutral: Some(neutral),
            prepay_step_trees: true,
            release_sites: false,
            versions,
            no_jump_tables: false,
        },
    )
}

#[cfg(hirsel_lazy_core)]
fn native_module(
    module: &Module,
    target: Target,
    context: std::rc::Rc<crate::construction::Context>,
    observe_charge: bool,
    source: SourceEmission,
    provided: EmissionFacts<'_>,
) -> Result<crate::construction::NativeModule> {
    let facts = facts_enabled();
    let mut native = sink::native::NativeSink::new(context);
    native.no_jump_tables = provided.no_jump_tables;
    emit_module(
        Cow::Borrowed(module),
        target,
        observe_charge,
        facts,
        source,
        provided,
        &mut native,
    )?;
    if let Some(dir) = std::env::var_os("HIRSEL_LLVM_PRINTED_ORACLE") {
        printed_oracle(
            std::path::Path::new(&dir),
            module,
            &native.print().map_err(Error::Llvm)?,
            false,
            sink::TextSink::default(),
            |text| {
                emit_module(
                    Cow::Borrowed(module),
                    target,
                    observe_charge,
                    facts,
                    source,
                    provided,
                    text,
                )
                .map(|_| ())
            },
        )?;
    }
    native.finish().map_err(Error::Llvm)
}

/// Emit source-independent IR whose failure sites bind to the fresh link table.
/// `debug_lines` requests item-relative DWARF independently of cause-site emission.
pub fn emit_ir_relocatable_for_target(
    module: &Module,
    target: Target,
    observe_charge: bool,
    debug_lines: bool,
) -> Result<String> {
    emit_ir_target_with_facts(
        module,
        target,
        observe_charge,
        facts_enabled(),
        SourceEmission {
            batch_steps: true,
            test_hooks: cfg!(test),
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
    )
}

/// Release emission with FORM facts derived over the publication/dependency
/// graph. The diagnostic facts-off switch still suppresses emitted attributes.
pub fn emit_ir_relocatable_with_role_facts_for_target(
    module: &Module,
    target: Target,
    observe_charge: bool,
    debug_lines: bool,
    roles: &hirsel_core_ir::roles::Facts,
) -> Result<String> {
    emit_ir_target_with_role_facts(
        module,
        target,
        observe_charge,
        facts_enabled(),
        SourceEmission {
            batch_steps: true,
            test_hooks: cfg!(test),
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
        Some(roles),
    )
}

/// Compile CoreIR to an owned ELF object for x86-64 Linux. This uses the
/// retained LLVM target/handle machinery, without the old product pipeline.
/// The caller supplies its linker and entry harness; objects have FORM symbols.
pub fn emit_object(module: &Module, opt: Optimization) -> Result<Vec<u8>> {
    emit_object_with_charge_observation(module, opt, false)
}

/// Emit a labelled diagnostic object with exact logical-charge samples.
pub fn emit_object_with_charge_observation(
    module: &Module,
    opt: Optimization,
    observe_charge: bool,
) -> Result<Vec<u8>> {
    emit_object_for_target(module, Target::X86_64Linux, opt, observe_charge, &[])
}

/// Compile for one supported Linux target with the same ABI on both LLVM paths.
/// A cause's site word is `sites[item] + start` (`SourceMap::item_sites`).
pub fn emit_object_for_target(
    module: &Module,
    target: Target,
    opt: Optimization,
    observe_charge: bool,
    sites: &[u64],
) -> Result<Vec<u8>> {
    emit_object_site_binding(
        module,
        target,
        opt,
        observe_charge,
        SourceEmission {
            batch_steps: true,
            test_hooks: cfg!(test),
            relocatable_sites: false,
            debug_lines: false,
            fixed_sites: sites,
        },
        EmissionFacts::default(),
    )
}

/// Compile a cached native unit with item relocation symbols and optional synthetic DWARF.
/// File identities and byte offsets are source-independent; the driver binds both
/// cause words and debug rows against its current source table at the final link.
pub fn emit_object_relocatable_for_target(
    module: &Module,
    target: Target,
    opt: Optimization,
    observe_charge: bool,
    debug_lines: bool,
) -> Result<Vec<u8>> {
    emit_object_site_binding(
        module,
        target,
        opt,
        observe_charge,
        SourceEmission {
            batch_steps: true,
            test_hooks: cfg!(test),
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
        EmissionFacts::default(),
    )
}

/// Compile a PACK-2 `.hirsel-mod` unit with relocatable sites and `"no-jump-tables"="true"`
/// so LLVM never emits `.rodata -> .text` PC32 jump-table relocations across separate bands.
pub fn emit_object_module_for_target(
    module: &Module,
    target: Target,
    opt: Optimization,
    observe_charge: bool,
    debug_lines: bool,
) -> Result<Vec<u8>> {
    emit_object_site_binding(
        module,
        target,
        opt,
        observe_charge,
        SourceEmission {
            batch_steps: true,
            test_hooks: cfg!(test),
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
        EmissionFacts {
            no_jump_tables: true,
            ..EmissionFacts::default()
        },
    )
}

fn emit_object_site_binding(
    module: &Module,
    target: Target,
    opt: Optimization,
    observe_charge: bool,
    source: SourceEmission,
    provided: EmissionFacts<'_>,
) -> Result<Vec<u8>> {
    #[cfg(not(hirsel_lazy_core))]
    {
        let _ = provided;
        compile_observation(module, target, opt, observe_charge, source, |_| (), |_| ())
            .map(|(bytes, ())| bytes)
    }
    #[cfg(hirsel_lazy_core)]
    {
        let context = std::rc::Rc::new(crate::construction::Context::new().map_err(Error::Llvm)?);
        let native = native_module(module, target, context, observe_charge, source, provided)?;
        crate::loader::compile_module(native, matches!(opt, Optimization::Speed), target)
            .map_err(Error::Llvm)
    }
}

/// Exclusive compilation stages, for the developer measurement entry.
#[derive(Clone, Copy, Debug)]
pub enum CompilationStage {
    TextConstruction,
    TargetSetup,
    IrParse,
    Optimization,
    ObjectEmission,
    Disposal,
}

/// Observe stage boundaries without changing the generated program.
#[cfg(not(hirsel_lazy_core))]
pub fn emit_object_observed(
    module: &Module,
    opt: Optimization,
    observer: impl FnMut(CompilationStage),
) -> Result<Vec<u8>> {
    compile(module, opt, |_| (), observer).map(|(bytes, ())| bytes)
}

#[cfg(all(test, not(hirsel_lazy_core)))]
pub(crate) fn emitted_ir(module: &Module, opt: Optimization) -> Result<String> {
    compile(module, opt, |llvm| llvm.text(), |_| ()).map(|(_, ir)| ir)
}

#[cfg(not(hirsel_lazy_core))]
fn compile<R>(
    module: &Module,
    opt: Optimization,
    inspect: impl FnOnce(&LlvmModule<'_>) -> R,
    observer: impl FnMut(CompilationStage),
) -> Result<(Vec<u8>, R)> {
    compile_observation(
        module,
        Target::X86_64Linux,
        opt,
        false,
        SourceEmission {
            batch_steps: true,
            test_hooks: cfg!(test),
            relocatable_sites: false,
            debug_lines: false,
            fixed_sites: &[],
        },
        inspect,
        observer,
    )
}

#[cfg(not(hirsel_lazy_core))]
fn compile_observation<R>(
    module: &Module,
    target: Target,
    opt: Optimization,
    observe_charge: bool,
    source: SourceEmission,
    inspect: impl FnOnce(&LlvmModule<'_>) -> R,
    mut observer: impl FnMut(CompilationStage),
) -> Result<(Vec<u8>, R)> {
    observer(CompilationStage::TextConstruction);
    let ir = emit_ir_target_with_facts(module, target, observe_charge, facts_enabled(), source)?;
    observer(CompilationStage::TargetSetup);
    let machine =
        TargetMachine::core(target, matches!(opt, Optimization::Speed)).map_err(Error::Llvm)?;
    observer(CompilationStage::IrParse);
    let context = Context::new();
    let module = LlvmModule::parse(&context, "hirsel-core", &ir).map_err(Error::Llvm)?;
    module.set_target(&machine);
    observer(CompilationStage::Optimization);
    if matches!(opt, Optimization::Speed) {
        module.run_core_passes(&machine).map_err(Error::Llvm)?;
    }
    observer(CompilationStage::ObjectEmission);
    let bytes = module.emit_object(&machine).map_err(Error::Llvm)?;
    let result = inspect(&module);
    observer(CompilationStage::Disposal);
    Ok((bytes, result))
}

fn ty(t: Ty) -> Type {
    match t {
        Ty::Ptr => Type::Ptr,
        Ty::Scalar(Scalar::F32) => Type::Float,
        Ty::Scalar(Scalar::F64) => Type::Double,
        Ty::Scalar(s) => Type::Int(s.size() as u32 * 8),
        Ty::Vector(v) => simd::vector_type(v.lanes(), v.lane().size() as u32 * 8),
    }
}
fn bits_ty(t: Ty) -> Type {
    Type::Int(size(t) as u32 * 8)
}
fn size(t: Ty) -> u64 {
    match t {
        Ty::Ptr => 8,
        Ty::Scalar(s) => s.size(),
        Ty::Vector(v) => v.size(),
    }
}
/// A typed call argument.
type CArg = (Parameter, Value);
fn arg(ty: Type, value: impl Into<Value>) -> CArg {
    (Parameter::plain(ty), value.into())
}
fn ptr(value: impl Into<Value>) -> CArg {
    arg(Type::Ptr, value)
}
fn word(value: impl Into<Value>) -> CArg {
    arg(Type::I64, value)
}
fn int(n: impl Into<i128>) -> Value {
    Value::Int(n.into())
}
const FALSE: Value = Value::Bool(false);
const RAISED_EXIT: Label = Label::plain("exit_raised");

struct RaisedExit {
    live: Option<Vec<u64>>,
}

fn include_exit_liveness(exit_live: &mut Option<Vec<u64>>, live: &Option<Vec<u64>>) {
    match (exit_live, live) {
        (Some(all), Some(live)) => {
            all.resize(live.len(), 0);
            for (a, l) in all.iter_mut().zip(live) {
                *a |= l;
            }
        }
        (exit_live, _) => *exit_live = None,
    }
}

struct FunctionEmitter<'a> {
    function: Option<FuncId>,
    level: Option<Level>,
    call_layouts: Option<&'a hirsel_core_ir::native_layout::CallLayouts>,
    module: &'a Module,
    body: &'a Body,
    recipes: &'a [hirsel_core_layout::RecipeRow],
    abi: abi::Return,
    has_status: bool,
    append_fast: bool,
    shadow_callee: Option<FuncId>,
    failures: &'a failure::Failures,
    constants: &'a [Option<u64>],
    empty_bounds: empty::EmptyBounds,
    observe_charge: bool,
    law: Option<hirsel_core_ir::law::Hooks>,
    facts: bool,
    aliases: Option<alias::Scopes>,
    pointer_origins: Box<[Option<storage::PointerOrigin>]>,
    caller_site: Value,
    caller_site_owner: Value,
    debug_location: Option<usize>,
    anchor: Option<Anchor>,
    relocatable_sites: bool,
    fixed_sites: &'a [u64],
    test_hooks: bool,
    value_slots: Vec<bool>,
    /// Static inline arrays converted directly into constant vectors.
    static_vectors: Option<Box<[(ValueId, StaticId)]>>,
    /// Each constant's literal, used in place of the value.
    literals: Vec<Option<Value>>,
    address_slots: Vec<bool>,
    /// Slots whose `StorageLive` and `StorageDead` begin and end their storage
    /// (hirsel_core_ir::extent::scoped_slots). Every return ends those that
    /// may be live there too, so an inlined copy's storage ends where the
    /// callee would have returned.
    scoped: hirsel_core_ir::extent::ScopedSlots,
    /// The slots that may be live at the point being emitted, one bit per
    /// slot, or `None` where unknown (a return then ends every scoped slot).
    live: Option<Vec<u64>>,
    /// Whether a forwarded tail call has already ended the scoped slots
    /// before the return that follows it.
    scoped_ended: bool,
    /// The block being emitted, or `None` in the entry block.
    current: Option<Label>,
    /// Returns that branched to the shared exit: each one's value and block,
    /// and the scoped slots that may be live at any of them (`None`: every
    /// scoped slot). The exit ends those slots once and returns.
    exits: Vec<(Option<(Type, Value)>, Label)>,
    exit_live: Option<Vec<u64>>,
    raised_exit: Option<RaisedExit>,
    step_labels: std::collections::BTreeMap<usize, Label>,
    unchecked_steps: bool,
    precharge: Option<steps::Precharge>,
    step_neutral: Option<&'a [bool]>,
    step_counter: Option<Value>,
    neutral_step_call: bool,
    /// PACK-12: this body's fused scope rows, and the row being lowered.
    contain: hirsel_core_ir::contain::Plan,
    row: usize,
    view_invariants: Vec<(Value, Value, u64)>,
    view_ends_before_exit: bool,
    sink: &'a mut dyn Sink,
    items: &'a mut Items,
    next: usize,
    /// In fixed counted glue, the cursor after each suspension point numbered
    /// so far (None inside an array), in the order hirsel_core_layout::frames
    /// lists them; None elsewhere.
    fixed_point: Option<Vec<Option<u64>>>,
    /// In fixed counted glue, the step of the field being walked counted from
    /// the block's first; None inside an array.
    fixed_rank: Option<u64>,
    /// The record a coverage body's flags live in.
    coverage: Option<&'a coverage::Flags>,
}
impl FunctionEmitter<'_> {
    fn counter(&mut self) -> usize {
        let n = self.next;
        self.next += 1;
        n
    }
    fn fresh(&mut self) -> Local {
        Local::Temp(self.counter())
    }
    fn emit(&mut self, op: Operation<'_>) -> Value {
        let result = self.fresh();
        self.sink.instruction(Some(result), op, self.debug_location);
        result.into()
    }
    fn emit_to(&mut self, result: Local, op: Operation<'_>) {
        self.sink.instruction(Some(result), op, self.debug_location);
    }
    /// `name` denotes `x`. A local is bound by name, so uses before its
    /// definition (CoreIR blocks need not be in dominance order) resolve too.
    /// LLVM has no scalar copy instruction, so a constant goes through the
    /// identity select, which preserves poison and adds no representation promise.
    fn copy(&mut self, name: Local, t: &Type, x: &Value) {
        if let Value::Local(value) = x {
            self.sink.bind(name, t, *value);
        } else {
            self.emit_to(name, Operation::Select(t, &true.into(), x, &Value::Poison));
        }
    }
    fn effect(&mut self, op: Operation<'_>) {
        self.sink.instruction(None, op, self.debug_location);
    }
    fn block(&mut self, label: Label) {
        self.current = Some(label);
        self.sink.block(label);
    }
    fn temp(&mut self, t: Type) -> Value {
        let p = self.fresh();
        self.sink.alloca(p, &t, 8);
        p.into()
    }
    fn bin(&mut self, op: Binary, t: &Type, a: &Value, b: &Value) -> Value {
        self.emit(Operation::Binary(op, t, a, b))
    }
    fn cmp(&mut self, p: Predicate, t: &Type, a: &Value, b: &Value) -> Value {
        self.emit(Operation::Compare(p, t, a, b))
    }
    fn cast(&mut self, op: Cast, from: &Type, v: &Value, to: &Type) -> Value {
        self.emit(Operation::Cast(op, from, v, to))
    }
    fn zext(&mut self, from: &Type, v: &Value, to: &Type) -> Value {
        self.cast(Cast::ZExt, from, v, to)
    }
    fn select(&mut self, t: &Type, c: &Value, yes: &Value, no: &Value) -> Value {
        self.emit(Operation::Select(t, c, yes, no))
    }
    fn load(&mut self, t: &Type, p: &Value, align: u32) -> Value {
        self.load_with(t, p, &Memory::aligned(align))
    }
    fn load_with(&mut self, t: &Type, p: &Value, m: &Memory) -> Value {
        let m = alias::program_memory(m, self.facts);
        self.emit(Operation::Load(t, p, &m))
    }
    fn store(&mut self, t: &Type, v: &Value, p: &Value, align: u32) {
        self.store_with(t, v, p, &Memory::aligned(align));
    }
    fn store_with(&mut self, t: &Type, v: &Value, p: &Value, m: &Memory) {
        let m = alias::program_memory(m, self.facts);
        self.effect(Operation::Store(t, v, p, &m));
    }
    fn gep(&mut self, t: &Type, p: &Value, index: &Value, inbounds: bool) -> Value {
        self.emit(Operation::Gep {
            ty: t,
            base: p,
            indices: &[(Type::I64, index.clone())],
            inbounds,
        })
    }
    /// Address a byte within a place. At offset zero the base is the address.
    fn offset(&mut self, p: &Value, n: impl Into<i128>) -> Value {
        self.offset_with_bounds(p, n, false)
    }

    fn offset_with_bounds(&mut self, p: &Value, n: impl Into<i128>, in_place: bool) -> Value {
        let n = n.into();
        if n == 0 {
            return p.clone();
        }
        self.gep(&Type::I8, p, &int(n), in_place)
    }
    fn offset_by(&mut self, p: &Value, n: &Value) -> Value {
        self.gep(&Type::I8, p, n, false)
    }
    fn extract(&mut self, t: &Type, v: &Value, index: u32) -> Value {
        self.emit(Operation::Extract(t, v, index))
    }
    fn br(&mut self, to: Label) {
        self.effect(Operation::Branch(to));
    }
    fn cond(&mut self, c: &Value, yes: Label, no: Label) {
        self.effect(Operation::Conditional(c, yes, no, false));
    }
    fn ret(&mut self, t: &Type, v: &Value) {
        self.return_from(Some((t, v)));
    }
    fn ret_void(&mut self) {
        self.return_from(None);
    }
    fn return_from(&mut self, value: Option<(&Type, &Value)>) {
        if self.view_ends_before_exit {
            self.end_view_invariants();
        }
        if self.to_exit(value) {
            return;
        }
        if !self.view_ends_before_exit {
            self.end_view_invariants();
        }
        self.flush_steps();
        self.end_scoped();
        self.effect(Operation::Return(value));
    }
    /// Branches a return to the shared exit to end scoped slots and view
    /// invariants once.
    /// The raised exit and returns in the entry block or after a forwarded
    /// tail call stay put.
    fn to_exit(&mut self, v: Option<(&Type, &Value)>) -> bool {
        let Some(from) = self.current else {
            return false;
        };
        if from == RAISED_EXIT
            || self.scoped_ended
            || (self.view_invariants.is_empty() && !self.scoped.slots.iter().any(|&s| s))
        {
            return false;
        }
        include_exit_liveness(&mut self.exit_live, &self.live);
        self.exits
            .push((v.map(|(t, v)| (t.clone(), v.clone())), from));
        self.flush_steps();
        self.br(Label::plain("exit"));
        true
    }
    /// Emits the shared exit, if any return branched to it. Ends the view
    /// invariants and scoped slots that may be live, then returns.
    fn finish_exit(&mut self) {
        if self.exits.is_empty() {
            return;
        }
        let exits = std::mem::take(&mut self.exits);
        self.live = std::mem::replace(&mut self.exit_live, Some(Vec::new()));
        self.block(Label::plain("exit"));
        // The phi leads the block; the ends follow it.
        let value = exits[0].0.as_ref().map(|(t, _)| t.clone()).map(|t| {
            let incoming: Vec<(Value, Label)> = exits
                .into_iter()
                .map(|(v, from)| (v.unwrap().1, from))
                .collect();
            let v = self.emit(Operation::Phi(&t, &incoming));
            (t, v)
        });
        if !self.view_ends_before_exit {
            self.end_view_invariants();
        }
        self.end_scoped();
        self.effect(Operation::Return(value.as_ref().map(|(t, v)| (t, v))));
    }
    /// Keep a raised status out of the ordinary return's result phi so LLVM
    /// can optimize the normal result and the failure path separately.
    fn to_raised_exit(&mut self) -> bool {
        if self.view_ends_before_exit || self.view_invariants.is_empty() {
            return false;
        }
        let exit = self.raised_exit.get_or_insert_with(|| RaisedExit {
            live: Some(Vec::new()),
        });
        include_exit_liveness(&mut exit.live, &self.live);
        self.br(RAISED_EXIT);
        true
    }
    fn finish_raised_exit(&mut self) {
        if let Some(exit) = self.raised_exit.take() {
            self.live = exit.live;
            self.scoped_ended = false;
            self.block(RAISED_EXIT);
            self.emit_failure_return();
        }
    }
    /// Ends every scoped slot's storage that may be live before a return, once.
    fn end_scoped(&mut self) {
        if std::mem::take(&mut self.scoped_ended) {
            return;
        }
        for slot in 0..self.scoped.slots.len() {
            let ended = self
                .live
                .as_ref()
                .is_some_and(|live| live[slot / 64] & (1 << (slot % 64)) == 0);
            if !self.scoped.slots[slot] || ended {
                continue;
            }
            let home = Value::from(Local::Slot(slot));
            self.runtime_void("llvm.lifetime.end.p0", &[ptr(home)]);
        }
    }
    fn end_view_invariants(&mut self) {
        for (token, pointer, bytes) in self.view_invariants.clone() {
            self.intrinsic(
                "llvm.invariant.end.p0",
                Type::Void,
                &[ptr(token), word(int(bytes)), ptr(pointer)],
            );
        }
    }
    fn call(&mut self, sig: &FnSig, callee: &Value, args: &[Value], attrs: &CallAttrs) -> Value {
        let flush = !self.neutral_step_call
            && !matches!(callee, Value::Global(name) if name.starts_with("llvm."));
        if flush {
            self.flush_steps();
        }
        let mut attrs = attrs.clone();
        attrs.step_neutral |= self.neutral_step_call;
        let op = Operation::Call(sig, callee, args, &attrs);
        let value = if sig.result.is_void() {
            self.effect(op);
            Value::Poison
        } else {
            self.emit(op)
        };
        if flush {
            self.reload_steps();
        }
        value
    }
    /// Declare `name` once and call it with `args` and `attrs`.
    fn call_declared(
        &mut self,
        name: &str,
        result: Type,
        args: &[CArg],
        declared: FnAttrs,
        attrs: &CallAttrs,
    ) -> Value {
        let sig = FnSig::new(result, args.iter().map(|(p, _)| p.clone()).collect());
        self.items.declare(name, sig.clone(), declared);
        let values: Vec<_> = args.iter().map(|(_, v)| v.clone()).collect();
        self.call(&sig, &Value::global(name.to_owned()), &values, attrs)
    }
    fn vty(&self, v: ValueId) -> Ty {
        self.body.values[v.index()]
    }
    // Moves and numerical operations preserve arbitrary NaN representations.
    // Reinterpret from a float is the sole bit observer (FORM #97).
    fn numeric(&mut self, v: ValueId) -> Value {
        if let Some(Some(x)) = self.literals.get(v.index()) {
            return x.clone();
        }
        if self.value_slots.get(v.index()).copied().unwrap_or(true) {
            self.load(&ty(self.vty(v)), &Local::Value(v.index()).into(), 0)
        } else {
            Local::Value(v.index()).into()
        }
    }
    fn literal(&self, v: ValueId, bits: u64) -> Value {
        let t = self.vty(v);
        if t.is_float() {
            Value::Bitcast {
                from: bits_ty(t),
                bits,
                to: ty(t),
            }
        } else if t == Ty::Ptr {
            Value::IntToPtr(bits)
        } else {
            int(bits)
        }
    }
    fn put(&mut self, v: ValueId, x: &Value) {
        let t = ty(self.vty(v));
        if self.value_slots.get(v.index()).copied().unwrap_or(true) {
            self.store(&t, x, &Local::Value(v.index()).into(), 0);
        } else {
            self.copy(Local::Value(v.index()), &t, x);
        }
    }
    fn access_facts(&self, addresses: &[AddressId]) -> Option<Scoped> {
        self.aliases.as_ref().and_then(|a| a.access(addresses))
    }
    fn address(&mut self, a: AddressId) -> Value {
        if self.address_slots.get(a.index()).copied().unwrap_or(true) {
            self.load(&Type::Ptr, &Local::Address(a.index()).into(), 0)
        } else {
            Local::Address(a.index()).into()
        }
    }
    /// An LLVM intrinsic or runtime function with plain parameters.
    fn intrinsic(&mut self, name: &str, result: Type, args: &[CArg]) -> Value {
        self.call_declared(
            name,
            result,
            args,
            FnAttrs::default(),
            &CallAttrs::default(),
        )
    }
    fn canonical(&mut self, t: Ty, x: &Value) -> Value {
        if !t.is_float() {
            return x.clone();
        }
        let lt = ty(t);
        let nan = self.cmp(Predicate::Uno, &lt, x, x);
        let bits = if size(t) == 4 {
            2143289344
        } else {
            9221120237041090560
        };
        let quiet = Value::Bitcast {
            from: bits_ty(t),
            bits,
            to: lt.clone(),
        };
        self.select(&lt, &nan, &quiet, x)
    }
    fn fail_if(&mut self, flag: &Value, fail: Option<BlockId>, cause: u8) -> Result<()> {
        self.branch_failure(flag, fail, Some(cause));
        Ok(())
    }
    fn branch_failure(&mut self, flag: &Value, fail: Option<BlockId>, cause: Option<u8>) {
        let n = self.counter();
        let ok = Label::new("ok", n);
        if let (None, Some(fail), None) = (cause, fail, &self.precharge) {
            // The callee has already recorded its cause. This edge has no
            // arguments or cleanup to perform before the existing successor.
            self.cond(flag, Label::block(fail.0), ok);
        } else {
            let bad = Label::new("bad", n);
            self.cond(flag, bad, ok);
            self.block(bad);
            self.step_refund();
            if let Some(cause) = cause {
                self.raise(cause);
            }
            self.propagate_to(fail);
        }
        self.block(ok);
    }
    fn propagate_to(&mut self, fail: Option<BlockId>) {
        if let Some(fail) = fail {
            self.br(Label::block(fail.0));
        } else {
            self.return_failure();
        }
    }

    /// Starts tracking which slots may be live at `block`'s entry, and ends
    /// the scoped slots `block` no longer needs.
    fn enter_block(&mut self, block: usize) {
        self.live = Some(self.scoped.may_live_at(block));
        let ends = self.scoped.ends_at_entry(block);
        for slot in 0..self.scoped.slots.len() {
            if ends[slot / 64] & (1 << (slot % 64)) != 0 {
                self.end_slot(slot);
            }
        }
    }

    /// Ends a scoped slot's storage, unless it is known to have ended.
    fn end_slot(&mut self, slot: usize) {
        let (word, bit) = (slot / 64, 1u64 << (slot % 64));
        if let Some(live) = self.live.as_mut() {
            if live[word] & bit == 0 {
                return;
            }
            live[word] &= !bit;
        }
        let home = Value::from(Local::Slot(slot));
        self.runtime_void("llvm.lifetime.end.p0", &[ptr(home)]);
    }

    /// Emits instruction `index`, then ends the scoped slots it was the last
    /// to need.
    fn inst(&mut self, inst: &Inst, index: usize) -> Result<()> {
        self.inst_body(inst, index)?;
        self.ends_after(index);
        Ok(())
    }

    fn ends_after(&mut self, index: usize) {
        let ends: Vec<usize> = self.scoped.ends_after(index).collect();
        for slot in ends {
            self.end_slot(slot);
        }
    }

    fn inst_body(&mut self, inst: &Inst, index: usize) -> Result<()> {
        self.anchor = self.body.inst_anchors[index];
        self.row = index;
        if let Inst::StorageDead { slot } = *inst {
            if self.scoped.slots[slot.index()] {
                self.end_slot(slot.index());
            } else if let Some(live) = self.live.as_mut() {
                live[slot.index() / 64] &= !(1u64 << (slot.index() % 64));
            }
            return Ok(());
        }
        if let (Inst::StorageLive { slot }, Some(live)) = (inst, self.live.as_mut()) {
            live[slot.index() / 64] |= 1u64 << (slot.index() % 64);
        }
        match *inst {
            // Its literal stands at each use.
            Inst::Const { .. } => {}
            Inst::LayoutConst { .. } => unreachable!("engine-private operands are resolved"),
            Inst::ReadStatic { result, data } => {
                self.put(result, &Value::global(format!("s{}", data.0)))
            }
            Inst::FunctionRef { result, function } => {
                let name = self.items.function_symbol(function).to_owned();
                self.put(result, &Value::global(name))
            }
            Inst::DescriptorRef {
                result, function, ..
            } => self.put(
                result,
                &Value::global(
                    self.module
                        .descriptor_symbol(function, self.items.function_symbol(function)),
                ),
            ),
            Inst::CompactWidth { result, word, .. } => {
                let x = self.numeric(word);
                self.put(result, &x)
            }
            Inst::Unary {
                result,
                op,
                operand,
                fail,
            } => {
                let t = self.vty(operand);
                let lt = ty(t);
                let x = self.numeric(operand);
                let r = match op {
                    UnaryOp::Not => self.bin(Binary::Xor, &lt, &x, &int(1)),
                    UnaryOp::BitNot => self.bin(Binary::Xor, &lt, &x, &int(-1)),
                    UnaryOp::Neg if t.is_float() => self.emit(Operation::FNeg(&lt, &x)),
                    UnaryOp::Neg => {
                        let (v, flag) = self.overflow(t, ArithOp::Sub, &int(0), &x);
                        self.fail_if(&flag, fail, 0)?;
                        v
                    }
                };
                self.put(result, &r);
            }
            Inst::Binary {
                result,
                op,
                left,
                right,
                fail,
            } => {
                let t = self.vty(left);
                let a = self.numeric(left);
                let x = self.binary(t, op, &a, right, fail)?;
                self.put(result, &x);
            }
            Inst::Compare {
                result,
                op,
                left,
                right,
            } => {
                let t = self.vty(left);
                let a = self.numeric(left);
                let b = self.numeric(right);
                let signed = t.int().is_some_and(|x| x.0);
                let pred = match (t.is_float(), op) {
                    (true, CompareOp::Eq) => Predicate::OEq,
                    (true, CompareOp::Ne) => Predicate::UNe,
                    (true, CompareOp::Lt) => Predicate::OLt,
                    (true, CompareOp::Le) => Predicate::OLe,
                    (true, CompareOp::Gt) => Predicate::OGt,
                    (true, CompareOp::Ge) => Predicate::OGe,
                    (false, CompareOp::Eq) => Predicate::Eq,
                    (false, CompareOp::Ne) => Predicate::Ne,
                    (false, CompareOp::Lt) if signed => Predicate::Slt,
                    (false, CompareOp::Le) if signed => Predicate::Sle,
                    (false, CompareOp::Gt) if signed => Predicate::Sgt,
                    (false, CompareOp::Ge) if signed => Predicate::Sge,
                    (false, CompareOp::Lt) => Predicate::Ult,
                    (false, CompareOp::Le) => Predicate::Ule,
                    (false, CompareOp::Gt) => Predicate::Ugt,
                    (false, CompareOp::Ge) => Predicate::Uge,
                };
                let x = self.cmp(pred, &ty(t), &a, &b);
                let x = self.zext(&Type::I1, &x, &Type::I8);
                self.put(result, &x);
            }
            Inst::IntArith {
                result,
                flag,
                op,
                mode,
                left,
                right,
            } => {
                let t = self.vty(left);
                let a = self.numeric(left);
                let b = self.numeric(right);
                let (r, over) = self.arith(t, op, mode, &a, &b);
                self.put(result, &r);
                if let Some(flag) = flag {
                    let over = self.zext(&Type::I1, &over, &Type::I8);
                    self.put(flag, &over);
                }
            }
            Inst::Convert {
                result,
                flag,
                operand,
                mode,
            } => self.convert(result, flag, operand, mode),
            Inst::ScalarUnary {
                result,
                op,
                operand,
            } => {
                let t = self.vty(operand);
                let x = self.numeric(operand);
                let x = self.scalar_unary(t, op, &x);
                self.put(result, &x);
            }
            Inst::MulAdd {
                result,
                left,
                right,
                addend,
            } => {
                let t = self.vty(left);
                let lt = ty(t);
                let a = self.numeric(left);
                let b = self.numeric(right);
                let c = self.numeric(addend);
                let x = self.intrinsic(
                    if size(t) == 4 {
                        "llvm.fma.f32"
                    } else {
                        "llvm.fma.f64"
                    },
                    lt.clone(),
                    &[arg(lt.clone(), a), arg(lt.clone(), b), arg(lt, c)],
                );
                self.put(result, &x);
            }
            Inst::Simd {
                result,
                op,
                first,
                second,
                fail,
            } => self.simd(result, op, first, second, fail)?,
            Inst::PutLanes { to, vector, count } => self.put_lanes(to, vector, count),
            // A read hint with high locality. The address may lie past the
            // storage, so the GEP is not inbounds; a prefetch never faults.
            Inst::Prefetch { data, offset } => {
                let base = self.numeric(data);
                let offset = self.numeric(offset);
                let at = self.gep(&Type::I8, &base, &offset, false);
                let i32 = |n: i128| arg(Type::I32, int(n));
                self.runtime_void("llvm.prefetch.p0", &[ptr(at), i32(0), i32(3), i32(1)]);
            }
            Inst::Address { address, fail } => self.project(address, fail)?,
            Inst::Read {
                result, address, ..
            } => {
                let p = self.address(address);
                let memory = Memory {
                    align: self.read_write_alignment(address, self.vty(result)),
                    range: self.seq_word_range(address),
                    scopes: self.access_facts(&[address]),
                    tbaa: self
                        .facts
                        .then(|| {
                            alias::writer_state_memory(self.module, self.body, address)
                                .or_else(|| self.storage_memory(address))
                        })
                        .flatten(),
                    ..Memory::default()
                };
                let x = self.load_with(&ty(self.vty(result)), &p, &memory);
                self.put(result, &x);
            }
            Inst::Store { address, value } => {
                let p = self.address(address);
                let x = self.numeric(value);
                let memory = Memory {
                    align: self.read_write_alignment(address, self.vty(value)),
                    scopes: self.access_facts(&[address]),
                    tbaa: self
                        .facts
                        .then(|| {
                            alias::writer_state_memory(self.module, self.body, address)
                                .or_else(|| self.storage_memory(address))
                        })
                        .flatten(),
                    ..Memory::default()
                };
                self.store_with(&ty(self.vty(value)), &x, &p, &memory);
            }
            Inst::StorageLive { slot } if self.scoped.slots[slot.index()] => {
                let home = Value::from(Local::Slot(slot.index()));
                self.runtime_void("llvm.lifetime.start.p0", &[ptr(home)]);
            }
            Inst::StorageLive { .. }
            | Inst::StorageDead { .. }
            | Inst::BuiltinUse { .. }
            | Inst::LoopIteration
            | Inst::Mark { .. }
            | Inst::Unmark { .. } => {}
            Inst::UpdateMask {
                result,
                mask,
                field,
                initialized,
            } => {
                let t = ty(self.vty(mask));
                let x = self.numeric(mask);
                let x = if initialized {
                    self.bin(Binary::Or, &t, &x, &int(1u64 << field))
                } else {
                    self.bin(Binary::And, &t, &x, &int(!(1u64 << field)))
                };
                self.put(result, &x);
            }
            Inst::Call { call } => {
                let site = &self.body.calls[call.index()];
                if self
                    .law
                    .as_ref()
                    .is_some_and(|law| law.delegates(self.module, site.callee))
                {
                    self.law_hook(None, hirsel_core_layout::law::DELEGATE, None);
                }
                self.neutral_step_call = self.step_neutral.is_some_and(|neutral| {
                    steps::neutral_inst(self.module, self.body, inst, neutral)
                });
                let result = self.call_site(site);
                self.neutral_step_call = false;
                result?;
            }
            _ => {
                // Preserve the same no-Step proof used by region planning through
                // allocation, growth and inert cleanup runtime calls too.
                self.neutral_step_call = self.step_neutral.is_some_and(|neutral| {
                    steps::neutral_inst(self.module, self.body, inst, neutral)
                });
                let result = self.storage(inst, index);
                self.neutral_step_call = false;
                result?;
            }
        }
        Ok(())
    }
    fn edge(&mut self, edge: EdgeId) -> Label {
        let e = &self.body.edges[edge.index()];
        let args = e.args.get(&self.body.pools.values).unwrap();
        // Read every source before writing any target: loop parameters can swap.
        let values = args.iter().map(|v| self.numeric(*v)).collect::<Vec<_>>();
        for (v, x) in self.body.blocks[e.target.index()]
            .params
            .get(&self.body.pools.values)
            .unwrap()
            .iter()
            .zip(values)
        {
            self.put(*v, &x);
        }
        self.step_label(e.target.index())
    }
    /// Whether the front marked `edge` cold (core-ir Edge::cold), or it enters a
    /// block that makes a call the front marked cold (core-ir CallSite::cold: the
    /// true arm of a growth check).
    fn cold_edge(&self, edge: EdgeId) -> bool {
        if self.body.edges[edge.index()].cold {
            return true;
        }
        let target = self.body.edges[edge.index()].target;
        let block = &self.body.blocks[target.index()];
        block
            .insts
            .get(&self.body.insts)
            .unwrap()
            .iter()
            .any(|i| matches!(i, Inst::Call { call } if self.body.calls[call.index()].cold))
    }
    fn edge_label(&mut self, edge: EdgeId) -> Label {
        let e = &self.body.edges[edge.index()];
        if e.args.len == 0 {
            return self.step_label(e.target.index());
        }
        // Value transfers need separate blocks, including distinct switch arms
        // to the same target. Empty edges already name their final destination.
        let n = self.counter();
        Label::edge(n, edge.0)
    }
    fn emit_edge(&mut self, label: Label, edge: EdgeId) {
        if self.body.edges[edge.index()].args.len == 0 {
            return;
        }
        self.block(label);
        let to = self.edge(edge);
        self.br(to);
    }
    fn term(&mut self, block: usize) -> Result<()> {
        match self.body.terminators[block] {
            Terminator::Jump(e) => {
                let to = self.edge(e);
                self.br(to);
            }
            Terminator::Branch { condition, yes, no } => {
                let c = self.numeric(condition);
                self.set_branch_flag(block, &c);
                let y = self.edge_label(yes);
                let n = self.edge_label(no);
                // An edge into a block that makes a cold call is unlikely.
                match (self.cold_edge(yes), self.cold_edge(no)) {
                    (true, false) => {
                        let c = self.cmp(Predicate::Eq, &Type::I8, &c, &int(0));
                        self.likely(&c, n, y);
                    }
                    (false, true) => {
                        let c = self.cmp(Predicate::Ne, &Type::I8, &c, &int(0));
                        self.likely(&c, y, n);
                    }
                    _ => {
                        let c = self.cmp(Predicate::Ne, &Type::I8, &c, &int(0));
                        self.cond(&c, y, n);
                    }
                }
                self.emit_edge(y, yes);
                self.emit_edge(n, no);
            }
            Terminator::Switch {
                value,
                arms,
                otherwise,
            } => {
                let v = self.numeric(value);
                let t = ty(self.vty(value));
                // A coverage arm sets its flag on its own edge.
                let flag = self.decision(block);
                let arm_label = |e: &mut Self, edge: EdgeId| match flag {
                    Some(_) => Label::edge(e.counter(), edge.0),
                    None => e.edge_label(edge),
                };
                let other = arm_label(self, otherwise);
                let arms = arms
                    .get(&self.body.pools.arms)
                    .unwrap()
                    .iter()
                    .map(|a| (*a, arm_label(self, a.edge)))
                    .collect::<Vec<_>>();
                let cases: Vec<_> = arms
                    .iter()
                    .map(|(a, label)| (i128::from(a.value), *label))
                    .collect();
                self.effect(Operation::Switch(&t, &v, other, &cases));
                match flag {
                    Some(flag) => {
                        let n = arms.len() as u32;
                        let taken = arms
                            .iter()
                            .enumerate()
                            .map(|(k, (a, label))| (flag + k as u32, *label, a.edge))
                            .chain([(flag + n, other, otherwise)]);
                        for (flag, label, edge) in taken {
                            self.block(label);
                            self.set_flag(flag, None);
                            let to = self.edge(edge);
                            self.br(to);
                        }
                    }
                    None => {
                        self.emit_edge(other, otherwise);
                        for (a, label) in arms {
                            self.emit_edge(label, a.edge);
                        }
                    }
                }
            }
            Terminator::Return(values) => self.return_at(block, values),
            Terminator::Unreachable => self.effect(Operation::Unreachable),
            Terminator::Propagate => {
                self.step_refund();
                self.return_failure();
            }
            Terminator::Raise { cause, cleanup } => {
                self.step_refund();
                match cause {
                    RaiseCause::Unwrap => self.raise(3),
                    RaiseCause::Bounds => self.raise(1),
                    RaiseCause::Fail(address) => {
                        let at = self.address(address);
                        let data = self.load(&Type::Ptr, &at, 1);
                        let length = self.offset(&at, 8);
                        let length = self.load(&Type::I64, &length, 1);
                        let capacity = self.offset(&at, 16);
                        let capacity = self.load(&Type::I64, &capacity, 1);
                        let site = self.site_word();
                        self.intrinsic(
                            "hirsel_core_raise_string",
                            Type::Void,
                            &[
                                ptr(CONTEXT),
                                word(site),
                                ptr(data),
                                word(length),
                                word(capacity),
                            ],
                        );
                    }
                    RaiseCause::Capacity {
                        requested,
                        available,
                    } => {
                        let (requested, available) =
                            (self.numeric(requested), self.numeric(available));
                        let site = self.site_word();
                        self.intrinsic(
                            "hirsel_core_raise_capacity",
                            Type::Void,
                            &[ptr(CONTEXT), word(site), word(requested), word(available)],
                        );
                    }
                }
                self.propagate_to(cleanup);
            }
        }
        Ok(())
    }
}

/// Source-law diagnostic control with exactly the requested producer facts.
#[doc(hidden)]
pub fn emit_ir_for_test_with_facts(
    module: &Module,
    target: Target,
    observe_charge: bool,
    debug_lines: bool,
    facts: bool,
) -> Result<String> {
    emit_ir_target_with_role_facts(
        module,
        target,
        observe_charge,
        facts,
        SourceEmission {
            batch_steps: true,
            test_hooks: true,
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
        None,
    )
}
/// Native law fixture: admission injection and cleanup traces are explicit,
/// independent of which crate owns the source law.
#[doc(hidden)]
pub fn emit_ir_for_test(
    module: &Module,
    target: Target,
    observe_charge: bool,
    debug_lines: bool,
    roles: Option<&hirsel_core_ir::roles::Facts>,
) -> Result<String> {
    emit_ir_target_with_role_facts(
        module,
        target,
        observe_charge,
        facts_enabled(),
        SourceEmission {
            batch_steps: true,
            test_hooks: true,
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
        roles,
    )
}
/// The direct engine's object for the same native law fixture.
#[doc(hidden)]
pub fn emit_object_for_test(
    module: &Module,
    target: Target,
    optimization: Optimization,
    observe_charge: bool,
    debug_lines: bool,
) -> Result<Vec<u8>> {
    emit_object_site_binding(
        module,
        target,
        optimization,
        observe_charge,
        SourceEmission {
            batch_steps: true,
            test_hooks: true,
            relocatable_sites: true,
            debug_lines,
            fixed_sites: &[],
        },
        EmissionFacts::default(),
    )
}
