//! Computed constants (LANG-20, PROG-10): each constant's initialiser runs on
//! the evaluator, once for each target, over that target's retained code. A
//! reader's body names the constant; its group binds the value, by hash.
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};

use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::{Identity, StaticValue};
use hirsel_core_layout::{BuildTarget as Target, FieldTy, Ty};

use crate::CheckProduct;
use crate::instances::{InstanceSet, Units};

/// A computed constant's value on one target, with its PROG-10 value hash.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Value {
    pub value: StaticValue,
    pub hash: ContentHash,
    /// The steps its run took, by the reference count (MEM-34): what it
    /// spends of its package's comptime budget.
    pub steps: u64,
}

use crate::instances::InstanceStop;
use hirsel_core_ids::ComptimeEnvelope;

/// Only deterministic language outcomes may enter a run memo. Instance collection,
/// storage, and physical host failures stay on their implementation channels.
#[derive(Clone, Debug)]
pub(crate) enum Failure {
    Language(Arc<str>),
    Budget {
        kind: &'static str,
        limit: u64,
        stop: hirsel_core_eval::PureStop,
        chain: String,
    },
    Implementation(Arc<InstanceStop>),
}
pub(crate) type Run = Result<Arc<Value>, Failure>;

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Language(s) => f.write_str(s),
            Self::Budget {
                kind,
                limit,
                stop,
                chain,
            } => write!(
                f,
                "it exceeds its budget ({stop:?}, MEM-34, {kind}={limit}){chain}"
            ),
            Self::Implementation(error) => error.fmt(f),
        }
    }
}

fn spend(spent: &mut u64, steps: u64, budget: u64) -> bool {
    if steps > budget - *spent {
        return false;
    }
    *spent += steps;
    true
}

/// An evaluation: the initialiser's code address on the target, when every
/// instance it reaches has one, and its value or the cause that refused it.
/// The cause names neither the constant nor the target: the caller adds both.
#[derive(Clone, Debug)]
pub(crate) struct Evaluation {
    pub address: Option<ContentHash>,
    pub value: Run,
    /// The initialiser reaches a body refused or not built already, or reads
    /// a constant that does: that report stands for the constant's.
    pub refused_elsewhere: bool,
    /// The complete initializer closure takes the same inputs on every target.
    target_independent: bool,
}

/// Each constant's evaluation for one product, by path and target, and each
/// run's result by its checker-, closure- and policy-qualified key.
#[derive(Default)]
pub(crate) struct Values {
    evaluations: Mutex<HashMap<(DefPath, Target), Evaluation>>,
    runs: Mutex<HashMap<ContentHash, Run>>,
}

impl Values {
    /// The values a library image stores: every returning run, by exact run key.
    pub(crate) fn published(&self) -> hirsel_core_ids::published::Map<ContentHash, Value> {
        let mut map = hirsel_core_ids::published::Map::default();
        for (address, run) in self.runs.lock().unwrap().iter() {
            if let Ok(value) = run {
                map.insert(*address, Value::clone(value));
            }
        }
        map
    }
}

thread_local! {
    /// The constants this thread is evaluating, outermost first.
    static ACTIVE: RefCell<Vec<(DefPath, Target)>> = const { RefCell::new(Vec::new()) };
}

impl CheckProduct {
    /// Constant `path`'s value on `target`, or why it is refused.
    pub(crate) fn computed(&self, path: &DefPath, target: Target) -> Evaluation {
        let key = (path.clone(), target);
        if let Some(done) = self.constant_values.evaluations.lock().unwrap().get(&key) {
            return done.clone();
        }
        let cycle = ACTIVE.with_borrow(|active| {
            let at = active.iter().position(|k| *k == key)?;
            let mut names: Vec<String> = active[at..].iter().map(|(p, _)| p.to_string()).collect();
            names.push(path.to_string());
            Some(names.join(" reads "))
        });
        if let Some(cycle) = cycle {
            // Not remembered: the cycle's outermost constant is refused with it.
            return Evaluation {
                address: None,
                value: Err(Failure::Language(
                    format!("its value depends on itself: {cycle}").into(),
                )),
                refused_elsewhere: false,
                target_independent: false,
            };
        }
        let done = {
            struct Evaluating;
            impl Drop for Evaluating {
                fn drop(&mut self) {
                    ACTIVE.with_borrow_mut(|active| active.pop());
                }
            }

            ACTIVE.with_borrow_mut(|active| active.push(key.clone()));
            let _evaluating = Evaluating;
            self.evaluate(path, target)
        };
        if matches!(&done.value, Err(Failure::Implementation(_)))
            || (done.address.is_none() && done.value.is_err())
        {
            return done;
        }
        let mut evaluations = self.constant_values.evaluations.lock().unwrap();
        if done.target_independent {
            for other in Target::ALL.into_iter().filter(|&other| other != target) {
                evaluations
                    .entry((path.clone(), other))
                    .or_insert_with(|| done.clone());
            }
        }
        evaluations.entry(key).or_insert(done).clone()
    }

    fn evaluate(&self, path: &DefPath, target: Target) -> Evaluation {
        if path.0.name.starts_with(crate::validation::RULES) {
            // HCFG-VALIDATE-1: a witness's rule image, built from its hooks.
            let rules = self.rule_image(path, target);
            return Evaluation {
                address: rules.address,
                value: rules
                    .value
                    .map(|(value, hash)| {
                        Arc::new(Value {
                            value,
                            hash,
                            steps: 0,
                        })
                    })
                    .map_err(|e| Failure::Language(e.into())),
                refused_elsewhere: rules.refused_elsewhere,
                target_independent: false,
            };
        }
        let root = Identity::plain(path.clone());
        let mut set = InstanceSet::for_reach().for_target(Some(target));
        // An initializer's walk has a fixed limit: no build setting changes it.
        let reached = match self.instances_into(
            [root.clone()],
            crate::InstanceLimit::fixed(crate::native::DEFAULT_INSTANCE_LIMIT),
            &mut set,
        ) {
            Ok(reached) => reached,
            Err(stop) => {
                let refused_elsewhere = match &stop {
                    crate::instances::InstanceStop::Incomplete { definition, .. } => {
                        self.columns.refused.contains_key(definition)
                            || self.demand_body(definition).is_ok_and(|p| {
                                !p.check.refusals.is_empty()
                                    || !p.incomplete.is_empty()
                                    || p.check.function.is_none()
                                    || p.check
                                        .computed
                                        .iter()
                                        .any(|c| self.computed(c, target).refused_elsewhere)
                            })
                    }
                    _ => false,
                };
                let cause = match stop {
                    InstanceStop::Incomplete {
                        definition,
                        message,
                    } => Failure::Language(format!("{message}, in {definition}").into()),
                    InstanceStop::Unsupported(_) => Failure::Language(stop.to_string().into()),
                    stop => Failure::Implementation(Arc::new(stop)),
                };
                return Evaluation {
                    address: None,
                    value: Err(cause),
                    refused_elsewhere,
                    target_independent: false,
                };
            }
        };
        if !set.foreign.is_empty()
            && self
                .bind_foreign_addresses(
                    &mut set,
                    crate::InstanceLimit::fixed(crate::native::DEFAULT_INSTANCE_LIMIT),
                )
                .is_err()
        {
            set.foreign_addresses.clear();
        }
        let address = set
            .addresses(&reached, None)
            .and_then(|addresses| addresses.get(&root).copied());
        let target_independent = address.is_some() && set.is_target_independent();
        let module = self
            .index
            .module_at(&path.0.package, &[])
            .expect("a retained initializer belongs to an indexed package");
        let policy = self.index.packages[self.index.module_package(module).0 as usize].comptime;
        let key = address.map(|code| {
            ContentHash::of_parts(
                "hirsel.comptime-run.v1",
                [
                    &self.compiler.checker().0.0[..],
                    &code.0,
                    &policy.policy().0,
                ],
            )
        });
        let known = key.and_then(|key| {
            let run = self.constant_values.runs.lock().unwrap().get(&key).cloned();
            run.or_else(|| match self.image.as_ref()?.constant_value(&key) {
                Ok(value) => value.map(|v| Ok(Arc::new(v))),
                Err(e) => Some(Err(Failure::Implementation(Arc::new(
                    InstanceStop::from_io(path.clone(), e),
                )))),
            })
        });
        let value = known.unwrap_or_else(|| {
            let value = crate::working_sets::CONSTANTS.get_or(key, || {
                match run(&Units::new(reached, set), &root, policy) {
                    Err(f @ Failure::Implementation(_)) => Err(f),
                    other => Ok(other),
                }
            });
            match value {
                Err(transient) => Err(transient),
                Ok(value) => {
                    if let Some(key) = key {
                        self.constant_values
                            .runs
                            .lock()
                            .unwrap()
                            .insert(key, value.clone());
                    }
                    value
                }
            }
        });
        Evaluation {
            address,
            value,
            refused_elsewhere: false,
            target_independent,
        }
    }
}

/// Run the initialiser `root` names over `units`' joined module.
fn run(units: &Units, root: &Identity, policy: ComptimeEnvelope) -> Run {
    #[cfg(test)]
    if tests::fail_host_once(&root.definition) {
        return Err(Failure::Implementation(Arc::new(
            InstanceStop::EvaluatorResource {
                next: root.clone(),
                resource: "available host memory",
            },
        )));
    }
    let tool = |message| {
        Failure::Implementation(Arc::new(InstanceStop::Input {
            definition: root.definition.clone(),
            message,
        }))
    };
    let (module, entry) = units.joined(root).map_err(|e| tool(e.to_string()))?;
    let pure = hirsel_core_eval::PureModule::new(&module);
    crate::meter::count(crate::meter::Count::ConstantRuns, 1);
    let mut run = hirsel_core_eval::run_pure(
        &pure,
        entry,
        &[],
        hirsel_core_eval::PureInput::constant(policy),
    );
    let signature = &module.signatures[module.functions[entry.index()].signature.index()];
    let ty = match (signature.dest, signature.results.first().map(|r| r.ty())) {
        (Some(t), _) => Some(FieldTy::Inline(hirsel_core_layout::TypeRef(t.0))),
        (None, Some(Ty::Scalar(s))) => Some(FieldTy::Scalar(s)),
        (None, Some(Ty::Vector(v))) => Some(FieldTy::Vector(v)),
        _ => None,
    };
    let name = |f: hirsel_core_ir::FuncId| {
        let function = &module.functions[f.index()];
        module.instances[function.instance.index()]
            .definition
            .to_string()
    };
    let chain = || {
        if run.calls.is_empty() {
            String::new()
        } else {
            format!(", in {}", call_chain(run.calls.iter().map(|&f| name(f))))
        }
    };
    let cause = match &run.outcome {
        hirsel_core_eval::Outcome::Returned(bits) => {
            let recipes =
                hirsel_core_layout::compute(&module.types).map_err(|e| tool(format!("{e:?}")))?;
            let value = match (&ty, &run.destination) {
                // A String or FrozenBytes: its bytes, stored static (LANG-20).
                (Some(FieldTy::Inline(_)), Some(_)) if run.held_bytes.is_some() => {
                    StaticValue::Bytes(run.held_bytes.take().unwrap_or_default())
                }
                (Some(ty @ FieldTy::Inline(_)), Some(bytes)) => {
                    hirsel_core_ir::static_data::read_value(ty, bytes, &module.types, &recipes)
                }
                (Some(ty @ FieldTy::Vector(v)), _) => {
                    let mut bytes = Vec::with_capacity(v.size() as usize);
                    for word in bits {
                        bytes.extend_from_slice(&word.to_le_bytes());
                    }
                    hirsel_core_ir::static_data::read_value(ty, &bytes, &module.types, &recipes)
                }
                (Some(_), _) => StaticValue::Bits(bits.first().copied().unwrap_or(0)),
                (None, _) => StaticValue::Fields {
                    case: None,
                    fields: vec![],
                },
            };
            use hirsel_core_ir::static_data as data;
            let hash = match ty
                .as_ref()
                .and_then(|ty| Some((ty, data::value_closure(&module, ty)?)))
            {
                Some((ty, closure)) => {
                    data::value_hash(closure, ty, &value, &module.types, &recipes)
                }
                // `()` reaches no row and has no value bytes.
                None => ContentHash::of_parts(
                    data::VALUE_HASH_DOMAIN,
                    [
                        ContentHash::of_parts(data::SCALAR_CLOSURE_DOMAIN, [b"()".as_slice()])
                            .0
                            .as_slice(),
                        &[],
                    ],
                ),
            };
            return Ok(Arc::new(Value {
                value,
                hash,
                steps: run.steps,
            }));
        }
        hirsel_core_eval::Outcome::Failed(chain) => {
            format!(
                "it fails with {}",
                chain.first().map_or("a failure", String::as_str)
            )
        }
        hirsel_core_eval::Outcome::Stopped(hirsel_core_eval::PureStop::Closed) => format!(
            "it reaches {}, on the closed list",
            run.reached.unwrap_or("a closed function")
        ),
        hirsel_core_eval::Outcome::Stopped(hirsel_core_eval::PureStop::Foreign) => format!(
            "it reaches foreign function {}",
            run.foreign.map_or_else(|| "?".to_owned(), name)
        ),
        hirsel_core_eval::Outcome::Stopped(stop) => {
            use hirsel_core_eval::PureStop::*;
            let (kind, limit) = match stop {
                OutOfTime => ("steps", policy.steps),
                Capacity => ("bytes", policy.bytes),
                Activations => ("activations", policy.activations.into()),
                HostMemory | Instructions => {
                    return Err(Failure::Implementation(Arc::new(
                        InstanceStop::EvaluatorResource {
                            next: root.clone(),
                            resource: if *stop == HostMemory {
                                "available host memory"
                            } else {
                                "evaluator instructions"
                            },
                        },
                    )));
                }
                Code | Enclosing | WorldOperation | WorldHandle => {
                    return Err(tool(format!("initializer evaluator stopped: {stop:?}")));
                }
                Null => return Err(Failure::Language("it fails with Null".into())),
                Closed | Foreign => unreachable!("handled above"),
            };
            return Err(Failure::Budget {
                kind,
                limit,
                stop: *stop,
                chain: chain(),
            });
        }
    };
    Err(Failure::Language(format!("{cause}{}", chain()).into()))
}

/// The calls of a stopped run, innermost first: a run of calls to one
/// function is named once with its count, and past [`CHAIN_NAMES`] names the
/// rest are counted.
fn call_chain(calls: impl Iterator<Item = String>) -> String {
    let mut runs: Vec<(String, usize)> = Vec::new();
    for call in calls {
        match runs.last_mut() {
            Some((last, n)) if *last == call => *n += 1,
            _ => runs.push((call, 1)),
        }
    }
    let mut names: Vec<String> = runs
        .iter()
        .take(CHAIN_NAMES)
        .map(|(f, n)| {
            if *n == 1 {
                f.clone()
            } else {
                format!("{f} ({n} calls)")
            }
        })
        .collect();
    if runs.len() > CHAIN_NAMES {
        names.push(format!("{} more", runs.len() - CHAIN_NAMES));
    }
    names.join(" from ")
}

const CHAIN_NAMES: usize = 16;

/// The refusal text of constant `path`'s `cause`, with its target when the
/// constant depends on it.
pub(crate) fn refusal(path: &DefPath, cause: &str, target: Option<Target>) -> String {
    match target {
        Some(target) => format!(
            "constant {path} is refused: {cause}, for target {}",
            target.triple()
        ),
        None => format!("constant {path} is refused: {cause}"),
    }
}

impl CheckProduct {
    /// The refusal of each computed constant in `constants` (LANG-20): each is
    /// evaluated on every target; one that depends on the target, its code
    /// address differing between targets, names the first target that fails.
    pub(crate) fn constant_refusals(
        &mut self,
        constants: &[(DefPath, hirsel_core_resolve::Site)],
    ) -> io::Result<Vec<hirsel_core_resolve::Refusal>> {
        let mut out = Vec::new();
        let refuse = |path: &DefPath, site, cause: &str, target| hirsel_core_resolve::Refusal {
            rule: "LANG-20".into(),
            primary: site,
            causal: vec![],
            declared: None,
            required: None,
            message: refusal(path, cause, target),
            unresolved: None,
            detail: None,
            callee: None,
            comparison: None,
        };
        // By package and target, the steps its accepted constants took so far,
        // and the first constant past the package budget (MEM-34).
        type Spent = ([u64; Target::ALL.len()], [Option<usize>; Target::ALL.len()]);
        let mut packages: std::collections::BTreeMap<&hirsel_core_ids::PackageId, Spent> =
            std::collections::BTreeMap::new();
        for (at, (path, site)) in constants.iter().enumerate() {
            let (spent, past) = packages.entry(&path.0.package).or_default();
            let runs: Vec<(Target, Evaluation)> = Target::ALL
                .iter()
                .map(|&t| (t, self.computed(path, t)))
                .collect();
            for (i, (_, e)) in runs.iter().enumerate() {
                let owner = self.index.module_package(site.module);
                if let Ok(value) = &e.value
                    && past[i].is_none()
                    && !spend(
                        &mut spent[i],
                        value.steps,
                        self.index.packages[owner.0 as usize].comptime.package_steps,
                    )
                {
                    past[i] = Some(at);
                }
            }
            let depends = runs.windows(2).any(|w| w[0].1.address != w[1].1.address);
            if let Some(stop) = runs.iter().find_map(|(_, e)| match &e.value {
                Err(Failure::Implementation(s)) => Some(s),
                _ => None,
            }) {
                if stop.resource_instance().is_none() {
                    return Err(io::Error::other(stop.to_string()));
                }
                self.comptime_resource_stop = true;
                self.resources.push(crate::ResourceRefusal {
                    primary: *site,
                    message: stop.resource_message(),
                    budget: stop.resource_budget(),
                });
                continue;
            }
            if runs.iter().any(|(_, e)| e.refused_elsewhere) {
                continue;
            }
            let Some((target, cause)) = runs
                .iter()
                .find_map(|(t, e)| Some((*t, e.value.clone().err()?)))
            else {
                continue;
            };
            out.push(refuse(
                path,
                *site,
                &cause.to_string(),
                depends.then_some(target),
            ));
        }
        for (_, past) in packages.values() {
            let Some(first) = past.iter().flatten().min().copied() else {
                continue;
            };
            let (path, site) = &constants[first];
            let target = past
                .iter()
                .position(|p| *p == Some(first))
                .map(|i| Target::ALL[i]);
            let depends = past.iter().any(|p| *p != Some(first));
            out.push(refuse(
                path,
                *site,
                &format!(
                    "it exceeds its package's budget (OutOfTime, MEM-34, package_steps={})",
                    self.index.packages[self.index.module_package(site.module).0 as usize]
                        .comptime
                        .package_steps
                ),
                target.filter(|_| depends),
            ));
        }
        Ok(out)
    }
}

impl CheckProduct {
    /// LANG-20's source constants: every own constant, which check evaluates
    /// before a body, including unused ones. Installed constants already carry
    /// their published value.
    pub(crate) fn own_constants(&self) -> io::Result<Vec<DefPath>> {
        let image_directory = self.image.as_ref().map(|i| i.directory()).transpose()?;
        let mut constants = Vec::new();
        for (id, definition) in self
            .index
            .definitions
            .own_iter()
            .enumerate()
            .map(|(i, d)| (self.index.definitions.base_len() + i, d))
        {
            if definition.kind == hirsel_core_resolve::DefinitionKind::Constant {
                let path = self
                    .index
                    .definition_path(hirsel_core_resolve::DefinitionId(id as u32));
                if !image_directory
                    .as_ref()
                    .is_some_and(|i| i.headers.contains_key(&path))
                {
                    constants.push(path);
                }
            }
        }
        constants.sort();
        Ok(constants)
    }
    /// The value on `target` of each constant in `computed`, which
    /// `definition`'s body reads; the first refused one stops its instance.
    pub(crate) fn constant_values(
        &self,
        definition: &DefPath,
        computed: &std::collections::BTreeSet<DefPath>,
        target: Target,
    ) -> Result<Vec<(DefPath, Arc<Value>)>, crate::instances::InstanceStop> {
        computed
            .iter()
            .map(|path| match self.computed(path, target).value {
                Ok(value) => Ok((path.clone(), value)),
                Err(Failure::Implementation(stop)) => Err((*stop).clone()),
                Err(cause) => Err(crate::instances::InstanceStop::Incomplete {
                    definition: definition.clone(),
                    // A cycle names its constants already.
                    message: if ACTIVE.with_borrow(|a| a.iter().any(|(p, _)| p == path)) {
                        cause.to_string()
                    } else {
                        refusal(path, &cause.to_string(), None)
                    },
                }),
            })
            .collect()
    }
}

/// `path`'s instance own on `target` (the walk's default when `None`): its
/// body record with its constant values folded in, or the zero hash when one
/// is refused, which no published record holds.
pub(crate) fn instance_own(
    product: &CheckProduct,
    path: &DefPath,
    target: Option<hirsel_core_layout::Target>,
) -> Option<ContentHash> {
    let definition = product.definitions.get(path)?;
    let computed = &definition.check.computed;
    if computed.is_empty() {
        return Some(definition.record);
    }
    let target = target.map_or_else(|| crate::reachability::default_target().into(), Into::into);
    let values = product.constant_values(path, computed, target).ok();
    Some(values.map_or_else(ContentHash::default, |v| {
        own_with_values(definition.record, &v)
    }))
}

/// An instance's own record with the hashes of the values its body reads
/// folded in, so a changed value misses every record and memo keyed by it.
pub(crate) fn own_with_values(
    record: ContentHash,
    values: &[(DefPath, Arc<Value>)],
) -> ContentHash {
    if values.is_empty() {
        return record;
    }
    let mut parts: Vec<&[u8]> = vec![record.0.as_slice()];
    parts.extend(values.iter().map(|(_, v)| v.hash.0.as_slice()));
    ContentHash::of_parts("hirsel.core-own-values.v1", parts)
}

#[cfg(test)]
mod tests;
