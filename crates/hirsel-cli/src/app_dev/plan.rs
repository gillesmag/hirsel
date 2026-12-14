//! Derive the local dev session from a checked plan without effects. Every choice comes
//! from `CheckedPlan`; nothing here rediscovers members or reinterprets author code.
use super::wire::{EndpointArg, ServiceArg};
use hirsel_core_driver::app::{Binding, CheckedPlan, Command, Diagnostic, Kind, Protocol};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runtime {
    /// A Place in its own dev Catalog group, launched with `DevLaunch`.
    Place,
    /// A plain local `ProgramRef` process (`app.entry`, `app.local_program`).
    Program,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Predicate {
    Started,
    Healthy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Export {
    pub name: String,
    pub protocol: Protocol,
    /// The author's fixed address, or empty for a session-reserved loopback address.
    pub fixed: String,
}

/// A reserved per-invocation Env name: set it to the bound endpoint, or clear it so an
/// unrelated shell value never stands in for an absent optional link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnvValue {
    Endpoint(EndpointArg),
    Clear,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub key: String,
    pub runtime: Runtime,
    /// The workspace package selector of the declaration that made this a member
    /// (`app.entry`, `app.local_program`, `app.local`, ...).
    pub package: String,
    pub foreground: bool,
    pub exports: Vec<Export>,
    /// Service arguments in declaration order, after the guest's own argument zero.
    pub args: Vec<ServiceArg>,
    pub env: Vec<(String, EnvValue)>,
    pub waits: Vec<(String, Predicate)>,
}

/// A separately built development tool bound to one declared input (APP-6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    pub tool: String,
    /// The tool's workspace package selector, from its `ProgramRef`.
    pub package: String,
    /// `input:<consumer>/<slot>` for `app.tool`, `route:<host><path>` for `app.route_tool`.
    pub input: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionPlan {
    pub workspace: PathBuf,
    pub app: String,
    /// Launch order: blocking predicates first, then declaration order, foreground last.
    pub members: Vec<Member>,
    pub tools: Vec<Tool>,
    pub disconnected: bool,
}

/// The listener name of a Place that publishes an HTTP site but declares no export.
const SITE_LISTENER: &str = "site";

/// The ready input of an `app.route_tool` site path.
pub(super) fn route_input(host: &str, path: &str) -> String {
    format!("route:{host}{path}")
}

pub(super) fn refusal(plan: &CheckedPlan, key: &str, slot: &str, message: String) -> Diagnostic {
    let sites = plan
        .provenance
        .iter()
        .find(|(f, _)| f.key == key && (slot.is_empty() || f.slot == slot))
        .map(|(_, s)| vec![s.clone()])
        .unwrap_or_default();
    Diagnostic {
        category: "APP-DEV".into(),
        message,
        key: key.into(),
        slot: slot.into(),
        sites,
    }
}

impl SessionPlan {
    /// `receipts` names Job members with a matching durable successful result. Dev never
    /// starts a job, so a `CompletedJob` edge without one is refused.
    pub fn from_checked(
        plan: &CheckedPlan,
        receipts: &BTreeSet<String>,
    ) -> Result<Self, Diagnostic> {
        let refuse = |key: &str, slot: &str, why: &str| refusal(plan, key, slot, why.into());
        if plan.selection.command != Command::Dev {
            return Err(refuse(
                &plan.key,
                "",
                "a dev session needs a plan checked for dev",
            ));
        }
        if plan.selection.offline {
            return Err(refuse(
                &plan.key,
                "",
                "offline is the deploy planner's no-network guarantee; dev omits local providers only when disconnected",
            ));
        }
        let mut keys: Vec<(&str, bool)> = plan
            .own
            .providers
            .iter()
            .map(|k| (k.as_str(), false))
            .collect();
        if let Some(fg) = &plan.own.foreground {
            keys.push((fg, true));
        }
        let mut members = Vec::new();
        for (key, foreground) in keys {
            // Attached providers have no local group: never register or stop them.
            if plan.local_group(key).is_none() {
                continue;
            }
            members.push(member(plan, key, foreground, receipts)?);
        }
        let tools = plan
            .own
            .tools
            .iter()
            .map(|f| Tool {
                tool: f.peer.clone(),
                package: f.selector.clone(),
                input: match f.kind {
                    Kind::RouteTool => route_input(&f.slot, &f.value),
                    _ => format!("input:{}/{}", f.key, f.slot),
                },
            })
            .collect();
        Ok(Self {
            workspace: plan.workspace.clone(),
            app: plan.key.clone(),
            members: order(members),
            tools,
            disconnected: plan.selection.disconnected,
        })
    }
}

fn member(
    plan: &CheckedPlan,
    key: &str,
    foreground: bool,
    receipts: &BTreeSet<String>,
) -> Result<Member, Diagnostic> {
    let rows = || {
        plan.provenance
            .iter()
            .map(|(f, _)| f)
            .filter(|f| f.key == key)
    };
    // A member is a program by the kind of its declaration, never by `Fact::program`, which
    // on input rows describes the provider and is unset on a plain entry or local program.
    let declaration = |kinds: &[Kind]| rows().find(|f| kinds.contains(&f.kind));
    let (runtime, declared) = match declaration(&[Kind::Entry, Kind::LocalProgram]) {
        Some(f) => (Runtime::Program, Some(f)),
        None => (Runtime::Place, declaration(&[Kind::Local, Kind::Host])),
    };
    let package = declared.map(|f| f.package.clone()).unwrap_or_default();
    let binding = |slot: &str, kinds: &[Kind]| {
        plan.connect
            .bindings
            .iter()
            .find(|b| b.consumer == key && b.slot == slot && kinds.contains(&b.delivery))
    };
    let mut env = Vec::new();
    let mut seen = BTreeSet::new();
    // Arguments follow the checker's 1-based `argv_index` (declaration order), never slot
    // names: `connect.bindings` is sorted and is not argv order.
    let mut ordered = Vec::new();
    for f in rows() {
        if !seen.insert((f.kind, f.slot.as_str())) {
            continue;
        }
        match f.kind {
            Kind::Argument => {
                let Some(b) = binding(&f.slot, &[Kind::Argument]) else {
                    continue;
                };
                if plan.selection.disconnected && b.source == Binding::Session {
                    return Err(refusal(
                        plan,
                        key,
                        &f.slot,
                        "disconnected dev bound a local provider".into(),
                    ));
                }
                let index = b.argv_index.ok_or_else(|| {
                    refusal(
                        plan,
                        key,
                        &f.slot,
                        "an argument binding has no argv index".into(),
                    )
                })?;
                ordered.push((
                    index,
                    ServiceArg::ArgEndpoint(EndpointArg::of(b).expect("argument delivery")),
                ));
            }
            Kind::ProgramInput | Kind::PrivateEnv | Kind::Link => {
                let Some(b) = binding(&f.slot, &[Kind::ProgramInput, Kind::PrivateEnv, Kind::Link])
                else {
                    continue;
                };
                let value = match b.source {
                    Binding::Absent if b.required => {
                        return Err(refusal(
                            plan,
                            key,
                            &f.slot,
                            "required input has no binding".into(),
                        ));
                    }
                    Binding::Absent => EnvValue::Clear,
                    Binding::Session if plan.selection.disconnected => {
                        return Err(refusal(
                            plan,
                            key,
                            &f.slot,
                            "disconnected dev bound a local provider".into(),
                        ));
                    }
                    Binding::Session | Binding::External => EnvValue::Endpoint(EndpointArg {
                        consumer: b.consumer.clone(),
                        slot: b.slot.clone(),
                        provider: b.provider.clone(),
                        export: match (b.delivery, b.source) {
                            (Kind::Link, Binding::Session) => listener(plan, &b.provider)
                                .map_or_else(|| b.export.clone(), |e| e.name),
                            _ => b.export.clone(),
                        },
                        address: b.address.clone(),
                        protocol: b.protocol,
                        required: b.required,
                        source: b.source,
                    }),
                    Binding::Contract => {
                        return Err(refusal(
                            plan,
                            key,
                            &f.slot,
                            "a contract binding is not an Env delivery".into(),
                        ));
                    }
                };
                env.push((f.slot.clone(), value));
            }
            _ => {}
        }
    }
    ordered.sort_by_key(|(i, _)| *i);
    let args: Vec<ServiceArg> = ordered.into_iter().map(|(_, a)| a).collect();
    let mut exports = declared_exports(plan, key);
    if runtime == Runtime::Place && exports.is_empty() {
        exports.extend(listener(plan, key));
    }
    if runtime == Runtime::Place {
        if let Some(e) = exports.get(1) {
            return Err(refusal(
                plan,
                key,
                &e.name,
                "a dev Place serves one listener".into(),
            ));
        }
        if let Some((name, _)) = env.first() {
            return Err(refusal(
                plan,
                key,
                name,
                "a dev Place takes service arguments, not Env".into(),
            ));
        }
    }
    let mut waits = Vec::new();
    for f in plan.own.readiness.iter().filter(|f| f.key == key) {
        let predicate = match f.value.as_str() {
            "started" => Predicate::Started,
            "healthy" => Predicate::Healthy,
            "completed_job" if receipts.contains(&f.peer) => continue,
            "completed_job" => {
                return Err(refusal(
                    plan,
                    key,
                    &f.slot,
                    format!(
                        "{key} waits for job {} to complete, which needs a completion receipt; dev never starts a release job",
                        f.peer
                    ),
                ));
            }
            other => {
                return Err(refusal(
                    plan,
                    key,
                    &f.slot,
                    format!("unknown readiness {other}"),
                ));
            }
        };
        waits.push((f.peer.clone(), predicate));
    }
    Ok(Member {
        key: key.into(),
        runtime,
        package,
        foreground,
        exports,
        args,
        env,
        waits,
    })
}

fn declared_exports(plan: &CheckedPlan, key: &str) -> Vec<Export> {
    plan.connect
        .exports
        .iter()
        .filter(|f| f.key == key && matches!(f.kind, Kind::Export | Kind::ProgramExport))
        .map(|f| Export {
            name: f.slot.clone(),
            protocol: f.protocol,
            fixed: f.address.clone(),
        })
        .collect()
}

/// A dev Place's one listener, which serves every site it publishes: its declared export,
/// or a session-reserved [`SITE_LISTENER`] when it publishes an HTTP site and declares none.
fn listener(plan: &CheckedPlan, key: &str) -> Option<Export> {
    declared_exports(plan, key).into_iter().next().or_else(|| {
        plan.connect
            .exports
            .iter()
            .any(|f| f.key == key && f.kind == Kind::Publish && f.protocol == Protocol::Http)
            .then(|| Export {
                name: SITE_LISTENER.into(),
                protocol: Protocol::Http,
                fixed: String::new(),
            })
    })
}

/// Order launches so a member starts after the members it blocks on. The checker already
/// refused blocking cycles; a wait on a member outside the session never blocks.
fn order(mut pending: Vec<Member>) -> Vec<Member> {
    let local: BTreeSet<String> = pending.iter().map(|m| m.key.clone()).collect();
    let mut started = BTreeSet::new();
    let mut out = Vec::new();
    while !pending.is_empty() {
        let last = pending.len() == 1;
        let next = pending
            .iter()
            .position(|m| {
                (!m.foreground || last)
                    && m.waits
                        .iter()
                        .all(|(p, _)| !local.contains(p) || started.contains(p))
            })
            .unwrap_or(0);
        let m = pending.remove(next);
        started.insert(m.key.clone());
        out.push(m);
    }
    out
}
