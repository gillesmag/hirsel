//! Select the recording-only hooks from the checked identities and layouts.

use crate::{BlockId, Body, Callee, Function, Module, Param, PlaceTy, Terminator, TypeId, ValueId};
use hirsel_core_ids::DefPath;
use hirsel_core_layout::{Body as ShapeBody, FieldTy, Fixed, Layout, RecipeRow, law};

pub const STORE_DB_TYPE: &str = "store@1/store/Db";
pub const STORE_EMPTY_DB: &str = "store@1/store/empty_db";
pub const STORE_VERIFY_TEARDOWN: &str = "store@1/store/verify_teardown";

pub fn is_store_teardown_hook(definition: &DefPath) -> bool {
    definition.package_is("store", "1")
        && definition.0.modules == ["store"]
        && definition.0.name == "teardown_hook"
}

fn prop_name(definition: &DefPath) -> Option<&str> {
    (definition.package_is("std", "1") && definition.0.modules == ["prop"])
        .then_some(definition.0.name.as_str())
}

pub fn callee(definition: &DefPath) -> Option<u64> {
    if definition.package_is("std", "1")
        && definition.0.modules == ["sim", "world"]
        && definition.0.name == "campaign"
    {
        return Some(law::CAMPAIGN);
    }
    if definition.package_is("std", "1") && definition.0.modules == ["model"] {
        return match definition.0.name.as_str() {
            "explore" => Some(law::MODEL_EXPLORE),
            "check" => Some(law::MODEL_CHECK),
            "conforms" => Some(law::MODEL_CONFORMS),
            "conforms_check" => Some(law::MODEL_CONFORMS_CHECK),
            _ => None,
        };
    }
    let name = prop_name(definition)?;
    law::CALLEES
        .iter()
        .position(|&item| item == name)
        .map(|i| i as u64)
}

pub fn observes(definition: &DefPath) -> bool {
    callee(definition).is_some()
        || matches!(
            prop_name(definition),
            Some("finish_check" | "corpus_report" | "sometimes")
        )
}

pub struct Hook {
    pub operation: u64,
    pub value: ValueId,
    pub predicate: Option<ValueId>,
    pub words: Vec<u64>,
}

pub struct Hooks {
    pub callee: Option<u64>,
    pub start: BlockId,
    pub entry: Hook,
    pub result: Option<Hook>,
}

impl Hooks {
    pub fn pick(
        module: &Module,
        function: &Function,
        body: &Body,
        layouts: &[RecipeRow],
    ) -> Option<Self> {
        if !module.law_observation {
            return None;
        }
        let definition = &module.instances[function.instance.index()].definition;
        let signature = &module.signatures[function.signature.index()];
        let params = body.blocks[0].params.get(&body.pools.values).unwrap();
        let start = if body.parked_returns.is_empty() {
            BlockId(0)
        } else {
            let Terminator::Switch { otherwise, .. } = body.terminators[0] else {
                panic!("a returnable body starts with a resume dispatch")
            };
            body.edges[otherwise.index()].target
        };
        if let Some(callee) = callee(definition) {
            let model = law::model_engine(callee);
            let (config_name, fields) = if callee == law::CAMPAIGN {
                (
                    "std@1/sim/world/CampaignConfig",
                    ["cases", "max_features", "max_draws", "providers"],
                )
            } else if model.is_some() {
                (
                    "std@1/model/Bounds",
                    ["depth", "states", "step_steps", "step_bytes"],
                )
            } else {
                (
                    "std@1/prop/Config",
                    ["cases", "max_choices", "max_rejects", "gen_steps"],
                )
            };
            let (i, config) = signature
                .params
                .iter()
                .enumerate()
                .find_map(|(i, p)| {
                    let Param::Address {
                        place: PlaceTy::Declared(ty),
                        ..
                    } = *p
                    else {
                        return None;
                    };
                    (module.types[ty.index()].name == config_name).then_some((i, ty))
                })
                .expect("an observed engine takes bounds");
            let entry = Hook {
                operation: law::ENTER,
                value: params[usize::from(signature.dest.is_some()) + i],
                predicate: None,
                words: fields
                    .map(|name| field(module, layouts, config, name))
                    .to_vec(),
            };
            let result = matches!(
                callee,
                law::ALL | law::SEARCH | law::MODEL_EXPLORE | law::MODEL_CONFORMS | law::CAMPAIGN
            )
            .then(|| Hook {
                operation: law::OUTCOME,
                value: params[0],
                predicate: None,
                words: {
                    let ty = signature.dest.expect("an engine outcome has a destination");
                    match callee {
                        law::MODEL_EXPLORE => model_outcome(module, layouts, ty),
                        law::MODEL_CONFORMS => conformance_outcome(module, layouts, ty),
                        law::CAMPAIGN => campaign_outcome(module, layouts, ty),
                        _ => outcome(module, layouts, ty),
                    }
                },
            });
            return Some(Self {
                callee: Some(callee),
                start,
                entry,
                result,
            });
        }
        let (operation, parameter) = match prop_name(definition)? {
            "sometimes" => {
                return Some(Self {
                    callee: None,
                    start,
                    result: None,
                    entry: Hook {
                        operation: law::WITNESS,
                        value: params[0],
                        predicate: Some(params[1]),
                        words: Vec::new(),
                    },
                });
            }
            "finish_check" => (law::SETTLED_CHECK, 0),
            "corpus_report" => (law::CORPUS_FAILURE, 2),
            _ => return None,
        };
        let Param::Address {
            place: PlaceTy::Declared(ty),
            ..
        } = signature.params[parameter]
        else {
            panic!("a prop check settles with an addressed outcome")
        };
        let words = if operation == law::SETTLED_CHECK {
            outcome(module, layouts, ty)
        } else {
            found(module, layouts, ty)
        };
        Some(Self {
            callee: None,
            start,
            entry: Hook {
                operation,
                value: params[usize::from(signature.dest.is_some()) + parameter],
                predicate: None,
                words,
            },
            result: None,
        })
    }

    pub fn delegates(&self, module: &Module, target: Callee) -> bool {
        let Callee::Direct(target) = target else {
            return false;
        };
        let instance = module.functions[target.index()].instance;
        let expected = match self.callee {
            Some(law::CHECK_CORPUS) => law::CHECK,
            Some(law::CHECK_TASKS_CORPUS) => law::CHECK_TASKS,
            Some(law::MODEL_CHECK) => law::MODEL_EXPLORE,
            Some(law::MODEL_CONFORMS_CHECK) => law::MODEL_CONFORMS,
            _ => return false,
        };
        callee(&module.instances[instance.index()].definition) == Some(expected)
    }
}

fn fixed(layouts: &[RecipeRow], ty: TypeId) -> &Fixed {
    let Layout::Fixed(layout) = &layouts[ty.index()].layout else {
        panic!("prop obs layout is fixed")
    };
    layout
}

fn field_index(module: &Module, ty: TypeId, name: &str) -> usize {
    let ShapeBody::Record(fields) = &module.types[ty.index()].body else {
        panic!("expected a record")
    };
    fields
        .iter()
        .position(|field| field.name == name)
        .expect("prop field")
}

fn field(module: &Module, layouts: &[RecipeRow], ty: TypeId, name: &str) -> u64 {
    fixed(layouts, ty).offsets[0][field_index(module, ty, name)]
}

fn found(module: &Module, layouts: &[RecipeRow], ty: TypeId) -> Vec<u64> {
    let i = field_index(module, ty, "class");
    let ShapeBody::Record(fields) = &module.types[ty.index()].body else {
        unreachable!("the law class tag belongs to the witness record")
    };
    let FieldTy::Inline(class) = fields[i].ty else {
        panic!("expected an inline failure class")
    };
    let class_layout = fixed(layouts, TypeId(class.0));
    let mut words = vec![
        field(module, layouts, ty, "cases"),
        fixed(layouts, ty).offsets[0][i],
    ];
    words.extend(law::tag_words(class_layout.tag.expect("failure class tag")));
    words.push(class_layout.offsets[2][0]);
    words
}

fn outcome(module: &Module, layouts: &[RecipeRow], ty: TypeId) -> Vec<u64> {
    let layout = fixed(layouts, ty);
    let ShapeBody::Variant(cases) = &module.types[ty.index()].body else {
        panic!("expected a variant")
    };
    let mut words = law::tag_words(layout.tag.expect("prop outcome tag")).to_vec();
    for offsets in &layout.offsets {
        words.push(offsets.first().copied().unwrap_or(law::ABSENT));
        words.push(offsets.get(1).copied().unwrap_or(law::ABSENT));
    }
    let FieldTy::Inline(found_ty) = cases.last().unwrap().fields[0].ty else {
        panic!("expected Found")
    };
    words.extend(found(module, layouts, TypeId(found_ty.0)));
    words
}

fn inline(ty: &FieldTy) -> TypeId {
    let FieldTy::Inline(ty) = ty else {
        panic!("expected inline model data")
    };
    TypeId(ty.0)
}

fn campaign_outcome(module: &Module, layouts: &[RecipeRow], ty: TypeId) -> Vec<u64> {
    let ShapeBody::Record(fields) = &module.types[ty.index()].body else {
        panic!("expected a campaign outcome record")
    };
    let failure = field_index(module, ty, "failure");
    let option = fixed(layouts, inline(&fields[failure].ty));
    let mut words = ["cases", "features", "dropped_draws", "features_saturated"]
        .map(|name| field(module, layouts, ty, name))
        .to_vec();
    words.push(fixed(layouts, ty).offsets[0][failure]);
    words.extend(law::tag_words(
        option.tag.expect("campaign failure option tag"),
    ));
    words
}

fn model_outcome(module: &Module, layouts: &[RecipeRow], ty: TypeId) -> Vec<u64> {
    let layout = fixed(layouts, ty);
    let ShapeBody::Variant(cases) = &module.types[ty.index()].body else {
        panic!("expected a model outcome variant")
    };
    let stats = inline(&cases[0].fields[0].ty);
    let failure = inline(&cases[2].fields[0].ty);
    let limit = inline(&cases[1].fields[1].ty);
    let ShapeBody::Record(stats_fields) = &module.types[stats.index()].body else {
        unreachable!("the law stats payload is a named record")
    };
    let FieldTy::Seq(pair) = &stats_fields[field_index(module, stats, "witnessed")].ty else {
        panic!("expected a list of model witnesses")
    };
    let pair = fixed(layouts, inline(pair));
    let ShapeBody::Record(failure_fields) = &module.types[failure.index()].body else {
        unreachable!("the law failure payload is a named record")
    };
    let reason = inline(&failure_fields[field_index(module, failure, "reason")].ty);

    let mut words = law::tag_words(layout.tag.expect("model outcome tag")).to_vec();
    words.extend([
        layout.offsets[0][0],
        layout.offsets[1][0],
        layout.offsets[2][0],
    ]);
    words.extend(
        ["states", "edges", "depth", "witnessed"].map(|name| field(module, layouts, stats, name)),
    );
    words.extend([pair.size, pair.offsets[0][0], pair.offsets[0][1]]);
    words.push(layout.offsets[1][1]);
    words.extend(law::tag_words(
        fixed(layouts, limit).tag.expect("model limit tag"),
    ));
    words.extend(["depth", "reason"].map(|name| field(module, layouts, failure, name)));
    words.extend(law::tag_words(
        fixed(layouts, reason).tag.expect("model failure kind tag"),
    ));
    words
}

fn conformance_outcome(module: &Module, layouts: &[RecipeRow], ty: TypeId) -> Vec<u64> {
    let layout = fixed(layouts, ty);
    let ShapeBody::Variant(cases) = &module.types[ty.index()].body else {
        panic!("expected a conformance outcome variant")
    };
    let limit = inline(&cases[2].fields[1].ty);
    let reason = inline(&cases[1].fields[2].ty);
    let mut words = law::tag_words(layout.tag.expect("conformance outcome tag")).to_vec();
    words.extend([
        layout.offsets[0][0],
        layout.offsets[1][0],
        layout.offsets[2][0],
    ]);
    words.push(layout.offsets[2][1]);
    words.extend(law::tag_words(
        fixed(layouts, limit).tag.expect("conformance limit tag"),
    ));
    words.push(layout.offsets[1][2]);
    words.extend(law::tag_words(
        fixed(layouts, reason).tag.expect("conformance reason tag"),
    ));
    words
}

/// A tripwire kind (`docs/laws.md`, "Tripwire reach"). Each kind numbers its
/// sites separately within a definition.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize)]
pub enum Tripwire {
    /// A direct call of core's `assert`.
    Assert,
    /// A direct call of core's option or result `unwrap`.
    Unwrap,
    /// A source decision with an arm that goes directly into core's `fail`.
    Fail,
    /// The `limit` of a limited loop (LANG-16).
    Loop,
}

impl Tripwire {
    /// The kind's word in a site key.
    pub fn word(self) -> &'static str {
        match self {
            Self::Assert => "assert",
            Self::Unwrap => "unwrap",
            Self::Fail => "fail",
            Self::Loop => "loop",
        }
    }
}

/// One tripwire of a checked definition: its kind and the byte range, relative
/// to the start of its item, of the call, decision, or loop limit that wrote it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize)]
pub struct TripwireSite {
    pub kind: Tripwire,
    pub start: u32,
    pub end: u32,
}

/// The tripwires of a build's checked definitions, by definition and then in
/// source order. The front's enumerator makes it from checked source, so a
/// definition that is never lowered is here. A reach hook exists only for a
/// site of this value ([`reach`]) and takes its number from it at link time
/// ([`Self::symbols`]), so the report and the hook cannot number a site
/// differently.
///
/// **Dense index.** A site's index is its row among every site here: the
/// definitions in path order, each definition's sites in source order with the
/// kinds interleaved. [`Self::keys`] gives every site's key in index order.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash, serde::Serialize)]
pub struct Tripwires {
    sites: std::collections::BTreeMap<DefPath, Vec<TripwireSite>>,
    fail_calls: std::collections::BTreeMap<DefPath, Vec<(u32, u32)>>,
}

impl Tripwires {
    /// Add sites of a definition. Bodies that share a definition path share
    /// its numbering, in source order.
    pub fn define(&mut self, definition: DefPath, sites: Vec<TripwireSite>) {
        if !sites.is_empty() {
            let row = self.sites.entry(definition).or_default();
            row.extend(sites);
            row.sort_by_key(|site| (site.start, site.end, site.kind));
        }
    }

    /// Add source decisions from a checked definition. Keep the resolved
    /// calls so a native variant can identify its own failure edges.
    pub fn define_fails(&mut self, definition: DefPath, module: &Module, calls: Vec<(u32, u32)>) {
        let mut sites = std::collections::BTreeMap::new();
        for body in module.functions.iter().filter_map(|row| row.body.as_ref()) {
            for (index, block) in body.blocks.iter().enumerate() {
                let Some(anchor) = block.anchor else { continue };
                let Terminator::Branch { yes, no, .. } = body.terminators[index] else {
                    continue;
                };
                if block.decision
                    && module.items[anchor.item.index()] == definition
                    && (fail_arm(body, yes, anchor, &calls) || fail_arm(body, no, anchor, &calls))
                {
                    sites.insert(
                        (anchor.start, anchor.end),
                        TripwireSite {
                            kind: Tripwire::Fail,
                            start: anchor.start,
                            end: anchor.end,
                        },
                    );
                }
            }
        }
        if !sites.is_empty() {
            self.fail_calls.insert(definition.clone(), calls);
            self.define(definition, sites.into_values().collect());
        }
    }

    /// The number of sites, which is one past the last dense index.
    pub fn len(&self) -> usize {
        self.sites.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.sites.is_empty()
    }

    /// Every site's key, `PATH#KINDN`, in dense index order: `N` numbers the
    /// sites of that kind in the definition, from 1, in source order.
    pub fn keys(&self) -> impl Iterator<Item = String> + '_ {
        self.sites.iter().flat_map(|(definition, sites)| {
            sites.iter().enumerate().map(move |(row, site)| {
                let ordinal = sites[..=row]
                    .iter()
                    .filter(|earlier| earlier.kind == site.kind)
                    .count();
                format!("{definition}#{}{ordinal}", site.kind.word())
            })
        })
    }

    /// Every site with its definition, in dense index order, so it zips with
    /// [`Self::keys`].
    pub fn sites(&self) -> impl Iterator<Item = (&DefPath, &TripwireSite)> + '_ {
        self.sites
            .iter()
            .flat_map(|(definition, sites)| sites.iter().map(move |site| (definition, site)))
    }

    /// Every site's link symbol ([`reach_symbol`]), in dense index order. The
    /// entry unit of an observed build defines each as a `u64` holding the
    /// site's index.
    pub fn symbols(&self) -> impl Iterator<Item = String> + '_ {
        self.sites.iter().flat_map(|(definition, sites)| {
            sites
                .iter()
                .map(move |site| reach_symbol(definition, site.kind, site.start, site.end))
        })
    }

    fn contains(&self, definition: &DefPath, kind: Tripwire, anchor: crate::Anchor) -> bool {
        self.sites.get(definition).is_some_and(|sites| {
            sites.contains(&TripwireSite {
                kind,
                start: anchor.start,
                end: anchor.end,
            })
        })
    }
}

fn fail_arm(
    body: &Body,
    edge: crate::EdgeId,
    decision: crate::Anchor,
    calls: &[(u32, u32)],
) -> bool {
    crate::coverage::arm_position(body, edge).is_some_and(|position| {
        position.item == decision.item
            && calls
                .iter()
                .any(|&(start, end)| start <= position.start && position.start < end)
    })
}

/// The data symbol that holds the dense index of the tripwire at `start..end` in
/// `definition`. A native unit names its site by where the source wrote it, so
/// a cached unit keeps its code when another definition gains or loses a site.
pub fn reach_symbol(definition: &DefPath, kind: Tripwire, start: u32, end: u32) -> String {
    use std::fmt::Write;
    let mut symbol = String::from("hirsel_core_reach_");
    for byte in definition.fingerprint().0 {
        write!(symbol, "{byte:02x}").unwrap();
    }
    write!(symbol, "_{}_{start}_{end}", kind.word()).unwrap();
    symbol
}

/// The reach hook of a block, called before the block's branch so an
/// evaluation that fails is counted.
pub struct Reach {
    /// The `u64` data symbol that holds the site's dense index.
    pub symbol: String,
    pub hook: ReachHook,
}

/// Which observer a tripwire calls, and with what.
pub enum ReachHook {
    /// `hirsel_core_law_reach(site, condition)`: the condition is true when the
    /// tripwire holds.
    Condition { condition: ValueId, inverted: bool },
    /// A reach-only evaluation, or a decision whose two arms both fail.
    Constant { held: bool },
    /// `hirsel_core_law_reach_loop(site, entered)`: a limited loop's body entry,
    /// with the entries this run of the loop made before it. Every entry
    /// passes the check, including the one the limit refuses, so the observer
    /// sees the loop's last count however it then leaves: by its condition,
    /// `break`, `return`, a failure in the body or the limit itself.
    Loop { entered: ValueId },
}

/// The reach hook of the terminator of `block`, when the build observes reach
/// and the block is one of its tripwires. Call and loop branches have a
/// failure at the same anchor. Source decisions use the coverage arm anchors.
pub fn reach(module: &Module, body: &Body, block: usize) -> Option<Reach> {
    let sites = module.law_reach.as_deref()?;
    let anchor = body.blocks[block].anchor?;
    let Terminator::Branch { condition, yes, no } = body.terminators[block] else {
        return None;
    };
    let definition = &module.items[anchor.item.index()];
    if body.blocks[block].decision && sites.contains(definition, Tripwire::Fail, anchor) {
        let calls = &sites.fail_calls[definition];
        let hook = match (
            fail_arm(body, yes, anchor, calls),
            fail_arm(body, no, anchor, calls),
        ) {
            (true, true) => ReachHook::Constant { held: false },
            (yes_fails, no_fails) if yes_fails || no_fails => ReachHook::Condition {
                condition,
                inverted: yes_fails,
            },
            _ => return None,
        };
        return Some(Reach {
            symbol: reach_symbol(definition, Tripwire::Fail, anchor.start, anchor.end),
            hook,
        });
    }
    let failure = body.edges[no.index()].target.index();
    if body.blocks[failure].anchor != Some(anchor) {
        return None;
    }
    let (kind, hook) = match body.terminators[failure] {
        Terminator::Raise {
            cause: crate::RaiseCause::Unwrap(_),
            ..
        } => (Tripwire::Unwrap, ReachHook::Constant { held: true }),
        Terminator::Raise {
            cause: crate::RaiseCause::Fail(_) | crate::RaiseCause::Assert { .. },
            ..
        } => {
            if sites.contains(definition, Tripwire::Loop, anchor) {
                let entered = body.blocks[block].insts.get(&body.insts)?.iter().find_map(
                    |inst| match *inst {
                        crate::Inst::Compare {
                            result,
                            op: crate::CompareOp::Lt,
                            left,
                            ..
                        } if result == condition => Some(left),
                        _ => None,
                    },
                )?;
                (Tripwire::Loop, ReachHook::Loop { entered })
            } else {
                (
                    Tripwire::Assert,
                    ReachHook::Condition {
                        condition,
                        inverted: false,
                    },
                )
            }
        }
        _ => return None,
    };
    if !sites.contains(definition, kind, anchor) {
        return None;
    }
    Some(Reach {
        symbol: reach_symbol(definition, kind, anchor.start, anchor.end),
        hook,
    })
}
