//! Validation artifacts (HCFG-VALIDATE-1): each `@validate` hook's closed call
//! graph is admitted when its declaration is checked, and the artifact's
//! identity follows the code the hook reaches, the report ABI and the cost
//! schedule. The schema source map is a separate product with its own digest:
//! a change that moves or documents a declaration changes only the map.
use std::collections::{HashMap, VecDeque};

use hirsel_core_front::{SourceMapRow, ValidationHook};
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::{Callee, FuncId, Identity, Inst, Module, RtOp};
use hirsel_core_layout::BuildTarget as Target;

use crate::CheckProduct;
use crate::instances::{InstanceSet, Units};

/// The layout of `data.Check`'s findings and of `data.Report`.
pub const REPORT_ABI: u32 = 1;
/// HCFG-VALIDATE-1's price schedule.
pub const COST_SCHEDULE: u32 = 1;
pub const SOURCE_MAP_VERSION: u32 = 1;
const ARTIFACT_DOMAIN: &str = "hirsel validation artifact";
const SOURCE_MAP_DOMAIN: &str = "hirsel validation source map";

/// One hook's validation artifact identity on each target, and its source map.
#[derive(Clone, Debug)]
pub struct Artifact {
    pub ty: DefPath,
    pub hook: DefPath,
    /// By [`Target::ALL`]: the artifact's identity, absent where the hook is refused.
    pub digests: Vec<Option<ContentHash>>,
    pub source_map: SourceMap,
}

/// Where a schema's declarations, fields and rules are written. Editors and
/// `ValidatorFault` rule sites read it. It is no part of the artifact identity.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SourceMap {
    pub version: u32,
    pub rows: Vec<SourceMapRow>,
    pub digest: ContentHash,
}

impl SourceMap {
    fn new(rows: Vec<SourceMapRow>) -> Self {
        let bytes = serde_json::to_vec(&(SOURCE_MAP_VERSION, &rows)).unwrap();
        Self {
            version: SOURCE_MAP_VERSION,
            digest: ContentHash::of_parts(SOURCE_MAP_DOMAIN, [bytes.as_slice()]),
            rows,
        }
    }
}

impl CheckProduct {
    /// Admit the code checking evaluates or attaches: each computed constant
    /// (LANG-20) and each validation hook, whose artifact is recorded.
    pub(crate) fn admit_checked_code(
        &mut self,
        constants: &[(DefPath, hirsel_core_resolve::Site)],
        hooks: &[ValidationHook],
    ) -> std::io::Result<()> {
        let refusals = self.constant_refusals(constants)?;
        self.diagnostics.extend(refusals);
        if hooks.is_empty() {
            return Ok(());
        }
        let (artifacts, refusals) = self.validation(hooks);
        self.validation = artifacts;
        self.diagnostics.extend(refusals);
        Ok(())
    }

    /// Admit each hook's code and record its artifact. A hook whose code a
    /// body refusal already reports adds no refusal of its own.
    fn validation(
        &self,
        hooks: &[ValidationHook],
    ) -> (Vec<Artifact>, Vec<hirsel_core_resolve::Refusal>) {
        let mut artifacts = Vec::new();
        let mut refusals = Vec::new();
        for hook in hooks {
            let runs: Vec<_> = Target::ALL
                .iter()
                .map(|&target| {
                    self.validation_code(&hook.function, target)
                        .map(|(address, ..)| address)
                })
                .collect();
            let refused = runs.iter().find_map(|run| match run {
                Err(Refused::Code(cause)) => Some(cause),
                _ => None,
            });
            if let Some(cause) = refused {
                refusals.push(hirsel_core_resolve::Refusal {
                    rule: "HCFG-VALIDATE-1".into(),
                    primary: hook.site,
                    causal: vec![],
                    declared: None,
                    required: None,
                    message: format!("validation hook {} is refused: {cause}", hook.function),
                    unresolved: None,
                    detail: None,
                    callee: None,
                    comparison: None,
                });
            }
            let ty = hook.ty.to_string();
            artifacts.push(Artifact {
                ty: hook.ty.clone(),
                hook: hook.function.clone(),
                digests: runs
                    .into_iter()
                    .map(|code| Some(artifact_digest(&ty, code.ok()?)))
                    .collect(),
                source_map: SourceMap::new(hook.sites.clone()),
            });
        }
        (artifacts, refusals)
    }

    /// The compiler witness and rule image that `function`, a function of no
    /// arguments returning `data.Witness[T]`, builds on `target`: what a host
    /// reader validates `T` with (`hirsel_data::Descriptor::validated`).
    pub fn witness_artifact(
        &self,
        function: &DefPath,
        target: Target,
    ) -> Result<(Vec<u8>, Vec<u8>), String> {
        let (_, mut module, entry) = self
            .joined(function, target)
            .map_err(|_| format!("{function} is not built"))?;
        module
            .bind_constants(|p| self.computed(p, target).value.ok().map(|v| v.value.clone()))
            .map_err(|constant| format!("{function} reads {constant}, which has no value"))?;
        hirsel_core_eval::validate::witness_artifact(module, entry)
    }

    /// PACK-3 `evaluate`: the closed module of `adapter` on `target` with its
    /// constants bound, once its call graph is admitted under the hook rule.
    pub fn evaluate_code(
        &self,
        adapter: &DefPath,
        target: Target,
    ) -> Result<(Module, FuncId), EvaluateRefused> {
        self.eval_code(adapter, target, &[])
    }

    /// `hirsel eval`: the closed module of `entry` on `target` with its
    /// constants bound, once its call graph is admitted with only the named
    /// host functions allowed (`&[]` for pure eval, `compiler.evaluate` and
    /// `@validate` hooks).
    pub fn eval_code(
        &self,
        entry: &DefPath,
        target: Target,
        allowed: &[&str],
    ) -> Result<(Module, FuncId), EvaluateRefused> {
        self.eval_code_with_scopes(entry, target, allowed, false)
    }

    /// Like [`eval_code`], optionally admitting local `isolate` and sub-budget
    /// (`bound bytes`/`bound steps`/`byte_grant`) scopes for `hirsel dev replay`
    /// executing package `store` schemas/transactions against `DeskHost`.
    /// `Stop::Run(PureStop::*)` (all root/host caps) remains uncatchable (Law E-L2).
    pub fn eval_code_with_scopes(
        &self,
        entry: &DefPath,
        target: Target,
        allowed: &[&str],
        allow_scopes: bool,
    ) -> Result<(Module, FuncId), EvaluateRefused> {
        let (_, mut module, func) =
            self.joined(entry, target)
                .map_err(|refused| match refused {
                    Refused::Code(cause) => EvaluateRefused::Code(cause),
                    Refused::Elsewhere(why) => {
                        EvaluateRefused::Unbuilt(format!("{entry} is not built: {why}"))
                    }
                })?;
        admit_with_scopes(&module, func, allowed, allow_scopes).map_err(EvaluateRefused::Code)?;
        module
            .bind_constants(|p| self.computed(p, target).value.ok().map(|v| v.value.clone()))
            .map_err(|constant| {
                EvaluateRefused::Unbuilt(format!("{entry} reads {constant}, which has no value"))
            })?;
        Ok((module, func))
    }

    /// Run the package's closed sizing adapter under the pure evaluator. The
    /// successful payload is Runner's sizing evidence codec, shared with Describe.
    pub fn sizing_evidence(
        &self,
        entry: &DefPath,
        triple: &str,
        root: Option<u64>,
    ) -> Result<Vec<u8>, String> {
        use hirsel_core_eval::validate::{Evaluated, evaluate};
        use hirsel_core_ids::launch::MAX_SIZING_EVIDENCE;
        let target = hirsel_core_layout::Target::from_triple(triple)
            .ok_or("sizing requires a native target")?;
        let (module, function) = self.evaluate_code(entry, target.into()).map_err(|why| {
            format!("program.sizing {entry} must be a closed, pure fn(Bytes) -> Bytes: {why:?}")
        })?;
        let mut input = (triple.len() as u32).to_le_bytes().to_vec();
        input.extend_from_slice(triple.as_bytes());
        input.extend_from_slice(&u32::from(root.is_some()).to_le_bytes());
        if let Some(root) = root {
            input.extend_from_slice(&root.to_le_bytes());
        }
        let (outcome, _) = evaluate(module, function, input, 120_000_000, 32 << 20);
        let Evaluated::Returned(raw) = outcome else {
            return Err(format!(
                "program.sizing {entry} exceeded its evaluation limits or failed"
            ));
        };
        let mut reader = hirsel_sdk::Reader::new(&raw);
        match reader.count().map_err(|error| error.to_string())? {
            0 if raw.len() - reader.position() <= MAX_SIZING_EVIDENCE => {
                Ok(raw[reader.position()..].to_vec())
            }
            1 => {
                let reason = reader.name().map_err(|e| e.to_string())?;
                reader.done().map_err(|e| e.to_string())?;
                Err(reason)
            }
            _ => Err("invalid program.sizing result".into()),
        }
    }

    /// The code address of `hook`'s closure on `target`, once every function
    /// it reaches is admitted, with its joined module and entry.
    fn validation_code(
        &self,
        hook: &DefPath,
        target: Target,
    ) -> Result<(ContentHash, Module, FuncId), Refused> {
        let (address, module, entry) = self.joined(hook, target)?;
        admit(&module, entry).map_err(Refused::Code)?;
        let address = address.ok_or_else(|| Refused::Elsewhere("it has no code address".into()))?;
        Ok((address, module, entry))
    }

    /// The closed module of `function` on `target`, and its code address.
    fn joined(
        &self,
        function: &DefPath,
        target: Target,
    ) -> Result<(Option<ContentHash>, Module, FuncId), Refused> {
        let root = Identity::plain(function.clone());
        let mut set = InstanceSet::for_reach().for_target(Some(target));
        let reached = self
            .instances_into(
                [root.clone()],
                crate::InstanceLimit::fixed(crate::native::DEFAULT_INSTANCE_LIMIT),
                &mut set,
            )
            .map_err(|stop| Refused::Elsewhere(format!("{stop:?}")))?;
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
        let units = Units::new(reached, set);
        let modules = units
            .modules()
            .map_err(|e| Refused::Elsewhere(e.to_string()))?;
        let (module, entry) =
            hirsel_core_materialize::join(&modules, &root).map_err(Refused::Elsewhere)?;
        Ok((address, module, entry))
    }

    /// The closure hash and row of `core.String` in `module`, if it reaches it.
    fn string_row(module: &Module) -> Option<(ContentHash, usize)> {
        module
            .types
            .iter()
            .position(|row| row.name == "core@1/core/String")
            .map(|i| (module.closure(hirsel_core_ir::TypeId(i as u32)).hash, i))
    }

    /// The rule image a witness's [`RULES`] constant names on `target`: each
    /// hook's closed module with its constants bound, in plan order. Its
    /// address follows the hooks' artifact identities.
    pub(crate) fn rule_image(&self, path: &DefPath, target: Target) -> Rules {
        let entries = path.0.name.strip_prefix(RULES).expect("a rules constant");
        let mut digests = Vec::new();
        let mut rules = Vec::new();
        let mut string = None;
        for entry in entries.split(',') {
            let mut parts = entry.splitn(3, ':');
            let (modules, ty, hook) = (
                parts.next().unwrap_or_default(),
                parts.next().unwrap_or_default(),
                parts.next().unwrap_or_default(),
            );
            let at = |name: &str| {
                DefPath::from(hirsel_core_ids::ItemPath {
                    package: path.0.package.clone(),
                    modules: modules
                        .split('.')
                        .filter(|m| !m.is_empty())
                        .map(str::to_owned)
                        .collect(),
                    name: name.to_owned(),
                })
            };
            let (ty, hook) = (at(ty), at(hook));
            let (address, mut module, entry) = match self.validation_code(&hook, target) {
                Ok(code) => code,
                Err(Refused::Code(cause)) => {
                    return Rules::refused(
                        format!("validation hook {hook} is refused: {cause}"),
                        false,
                    );
                }
                Err(Refused::Elsewhere(_)) => {
                    return Rules::refused(format!("validation hook {hook} is not built"), true);
                }
            };
            let bound = module
                .bind_constants(|p| self.computed(p, target).value.ok().map(|v| v.value.clone()));
            if let Err(constant) = bound {
                return Rules::refused(
                    format!("{hook} reads {constant}, which has no value"),
                    true,
                );
            }
            digests.push(artifact_digest(&ty.to_string(), address));
            if string.is_none() {
                string = Self::string_row(&module);
            }
            rules.push((entry, hirsel_core_ir::text::print(&module)));
        }
        let image = hirsel_core_eval::validate::encode_rules(&rules);
        let address = ContentHash::of_parts(RULES_DOMAIN, digests.iter().map(|d| d.0.as_slice()));
        // A hook that never touches a String reaches no String row; the image's
        // own type is then read from `core.string.from`, whose result is one.
        if string.is_none() {
            string = match self.joined(&DefPath::core("string.from"), target) {
                Ok((_, module, _)) => Self::string_row(&module),
                Err(_) => return Rules::refused("core.string.from is not built".into(), true),
            };
        }
        let (closure, row) = string.expect("core.string.from returns a String");
        let ty = hirsel_core_layout::FieldTy::Inline(hirsel_core_layout::TypeRef(row as u32));
        let value = hirsel_core_ir::StaticValue::Bytes(image);
        let hash = hirsel_core_ir::static_data::value_hash(closure, &ty, &value, &[], &[]);
        Rules {
            address: Some(address),
            value: Ok((value, hash)),
            refused_elsewhere: false,
        }
    }
}

/// The prefix of the computed constant naming a witness's rule image. The
/// rest lists its hooks in plan order, comma-separated, each as
/// `modules:Type:hook`, the modules dot-separated, in the witness's package.
pub const RULES: &str = "#rules:";
const RULES_DOMAIN: &str = "hirsel validation rules";

/// A rule image on one target, or why it is refused.
pub(crate) struct Rules {
    pub address: Option<ContentHash>,
    pub value: Result<(hirsel_core_ir::StaticValue, ContentHash), String>,
    pub refused_elsewhere: bool,
}

impl Rules {
    fn refused(cause: String, refused_elsewhere: bool) -> Self {
        Self {
            address: None,
            value: Err(cause),
            refused_elsewhere,
        }
    }
}

/// A hook's artifact identity: its code address with the report ABI, the cost
/// schedule and the validated type.
fn artifact_digest(ty: &str, code: ContentHash) -> ContentHash {
    ContentHash::of_parts(
        ARTIFACT_DOMAIN,
        [
            REPORT_ABI.to_le_bytes().as_slice(),
            COST_SCHEDULE.to_le_bytes().as_slice(),
            ty.as_bytes(),
            code.0.as_slice(),
        ],
    )
}

/// Why an evaluated guest has no code.
#[derive(Debug)]
pub enum EvaluateRefused {
    /// The closed call graph reaches something it may not: the cause, naming
    /// the function and the calls that reach it.
    Code(String),
    /// The code was not built.
    Unbuilt(String),
}

enum Refused {
    /// The closed call graph reaches something a hook may not: the cause.
    Code(String),
    /// A body the code reaches is refused or unbuilt, which is reported there:
    /// why the closed module could not be formed.
    Elsewhere(String),
}

/// The closed call graph of a hook or an evaluated guest: `entry` and every
/// function a member calls directly or names as a value (a function or closure
/// reference, or a `code.describe` descriptor). Each member has a body here and
/// reaches no closed-list function other than `code.revision`, host operation,
/// granted authority, wait, or
/// scope that catches a failure or rebinds a budget. A call through a function
/// value is admitted because nothing outside the graph can produce one: a
/// function value is made only by a reference in a member's body, statics hold
/// no function word, and the run's inputs are data. The cause names the nearest
/// offending function and the calls and references that reach it.
pub(crate) fn admit(m: &Module, entry: FuncId) -> Result<(), String> {
    admit_allowing(m, entry, &[])
}

/// Like [`admit`], admitting bodiless functions whose exact full definition path
/// appears in `allowed` (never closed-list functions). `compiler.evaluate`,
/// `@validate` hooks and pure `hirsel eval` always pass `&[]`.
pub fn admit_allowing(m: &Module, entry: FuncId, allowed: &[&str]) -> Result<(), String> {
    admit_with_scopes(m, entry, allowed, false)
}

fn admit_with_scopes(
    m: &Module,
    entry: FuncId,
    allowed: &[&str],
    allow_scopes: bool,
) -> Result<(), String> {
    let name = |f: FuncId| {
        m.instances[m.functions[f.index()].instance.index()]
            .definition
            .to_string()
    };
    let mut parent: HashMap<FuncId, FuncId> = HashMap::new();
    let mut queue = VecDeque::from([entry]);
    while let Some(f) = queue.pop_front() {
        let refuse = |parent: &HashMap<FuncId, FuncId>, what: String| {
            let mut text = what;
            let mut at = f;
            text.push_str(", in ");
            text.push_str(&name(at));
            while let Some(&caller) = parent.get(&at) {
                text.push_str(" called by ");
                text.push_str(&name(caller));
                at = caller;
            }
            text
        };
        let function = &m.functions[f.index()];
        let Some(body) = &function.body else {
            let definition = &m.instances[function.instance.index()].definition;
            let closed = hirsel_core_ir::CLOSED
                .iter()
                .find(|entry| definition.is_core(entry));
            if closed.is_none() {
                let full = definition.to_string();
                if allowed.contains(&full.as_str()) {
                    continue;
                }
            }
            let mut text = match closed {
                Some(entry) => format!("it reaches {entry}, on the closed list"),
                None => format!("it reaches foreign function {definition}"),
            };
            let mut at = f;
            let mut joint = ", in ";
            while let Some(&caller) = parent.get(&at) {
                text.push_str(joint);
                text.push_str(&name(caller));
                joint = " called by ";
                at = caller;
            }
            return Err(text);
        };
        let mut members = Vec::new();
        for inst in &body.insts {
            match *inst {
                Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                    members.push(function);
                }
                Inst::LimitEnter { .. } if !allow_scopes => {
                    return Err(refuse(&parent, "it opens a byte limit scope".into()));
                }
                _ => {}
            }
        }
        for call in &body.calls {
            match call.callee {
                Callee::Direct(g) => members.push(g),
                // Its target is a member: see above.
                Callee::Indirect(_) | Callee::Closure(_) => {}
                Callee::PackExport(_) => {
                    return Err(refuse(&parent, "it calls a pack export".into()));
                }
                Callee::Runtime(RtOp::Closed(i)) => {
                    let entry = hirsel_core_ir::CLOSED
                        .get(usize::from(i))
                        .copied()
                        .unwrap_or("a closed function");
                    // HCFG-VALIDATE-1: a hook's code is assembled without
                    // revisions (PROG-9), so the read is fixed by its code
                    // address, which the artifact identity covers.
                    if entry == "code.revision" {
                        continue;
                    }
                    return Err(refuse(
                        &parent,
                        format!("it reaches {entry}, on the closed list"),
                    ));
                }
                Callee::Runtime(op) => {
                    if let Some(what) = refused_operation(op, allow_scopes) {
                        return Err(refuse(&parent, format!("it reaches {what} ({op:?})")));
                    }
                }
            }
        }
        for g in members {
            if g != entry && !parent.contains_key(&g) {
                parent.insert(g, f);
                queue.push_back(g);
            }
        }
    }
    Ok(())
}

/// Why a hook may not reach runtime operation `op`, if it may not.
fn refused_operation(op: RtOp, allow_scopes: bool) -> Option<&'static str> {
    Some(match op {
        RtOp::Host(_) => "a host operation",
        RtOp::ArgsLen
        | RtOp::ArgsGet
        | RtOp::Spawn { .. }
        | RtOp::SpawnUnit { .. }
        | RtOp::SpawnUnitOn { .. }
        | RtOp::CoresAvailable
        | RtOp::CoresSplit
        | RtOp::Join { .. }
        | RtOp::TryJoin { .. }
        | RtOp::Cancel
        | RtOp::Widen
        | RtOp::CodeLoad
        | RtOp::CodeSlotNew
        | RtOp::SecretShare => "a granted authority",
        RtOp::CheckCancel
        | RtOp::ChannelNew { .. }
        | RtOp::ChannelDepth
        | RtOp::ChannelSender
        | RtOp::Send { .. }
        | RtOp::TrySend { .. }
        | RtOp::Receive { .. }
        | RtOp::ReceiveUntil { .. }
        | RtOp::TryReceive { .. }
        | RtOp::LatestNew { .. }
        | RtOp::LatestHandle
        | RtOp::LatestPublish { .. }
        | RtOp::LatestRead { .. }
        | RtOp::PostedNew { .. }
        | RtOp::PostedReader
        | RtOp::PostedPublish { .. }
        | RtOp::PostedRead { .. }
        | RtOp::PostedReadIfNewer { .. }
        | RtOp::ConnNew { .. }
        | RtOp::ConnClient
        | RtOp::ConnSend { .. }
        | RtOp::ConnTrySend { .. }
        | RtOp::ConnReceive { .. }
        | RtOp::ConnTryReceive { .. }
        | RtOp::ConnReceiveUntil { .. }
        | RtOp::Returnable(_)
        | RtOp::ReceiveRec { .. }
        | RtOp::Transfer { .. } => "a wait or a task channel",
        RtOp::IsolateEnter
        | RtOp::IsolateLeave
        | RtOp::IsolateCatch
        | RtOp::StepEnter
        | RtOp::StepRemaining
        | RtOp::StepEnterClamped
        | RtOp::StepLeave
        | RtOp::StepCatch
        | RtOp::ByteGrant { .. }
            if !allow_scopes =>
        {
            "a scope that catches a failure or rebinds a budget"
        }
        RtOp::GiveBack => "a scope that catches a failure or rebinds a budget",
        RtOp::LaunchWord
        | RtOp::LaunchTarget { .. }
        | RtOp::InstalledBindings { .. }
        | RtOp::PrepareFields { .. }
        | RtOp::ClassInstallFields { .. }
        | RtOp::ClassInstallReply
        | RtOp::ServingFields { .. }
        | RtOp::DescribeEmit
        | RtOp::Flow(_)
        | RtOp::FrontSession
        | RtOp::SeatRight
        | RtOp::LifecycleSession
        | RtOp::StartupScratch
        | RtOp::DataDecode { .. } => "a launch, serving or decoding operation",
        _ => return None,
    })
}

pub mod builtin;
#[cfg(test)]
mod tests;
