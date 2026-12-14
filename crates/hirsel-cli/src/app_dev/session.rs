//! Drive one live dev session from a checked plan: revalidate the reviewed inputs, reserve
//! stable listeners, register and launch each local member in its own keyed group, and start
//! plain programs through the ordinary process path, which keeps argument zero, signals and
//! the guest exit outcome.
use super::plan::{EnvValue, Member, Predicate, Runtime, SessionPlan, refusal};
use super::ready::ReadyGate;
use super::wire::{Catalog, EndpointArg, ServiceArg};
use hirsel_core_driver::app::{Binding, Capture, CheckedPlan, Diagnostic, Evaluator, Protocol};
use hirsel_core_net::ReservedEnv;
use std::collections::{BTreeMap, BTreeSet};
use std::io;

/// Reopen the reviewed inputs. Implemented by the W1 [`Evaluator`].
pub trait Review {
    /// The revalidated snapshot that compilation reads.
    type Capture;
    fn revalidate(&self, plan: &CheckedPlan) -> Result<Self::Capture, Diagnostic>;
}

impl Review for Evaluator {
    type Capture = Box<Capture>;
    fn revalidate(&self, plan: &CheckedPlan) -> Result<Box<Capture>, Diagnostic> {
        Evaluator::revalidate(self, plan)
    }
}

/// A plain process start. The process path owns argument zero, the terminal, signal
/// forwarding and the exit outcome; `argv` follows argument zero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramLaunch {
    pub key: String,
    pub argv: Vec<String>,
    /// The invocation's reserved Env names (APP-4), applied by `child_env::application`
    /// after inheritance: nothing else in the invoker's environment or settings changes.
    pub reserved: ReservedEnv,
    pub foreground: bool,
}

/// Local effects outside the Catalog.
pub trait Local {
    /// Reserve a stable address for `key`'s export before any peer starts.
    fn reserve(
        &mut self,
        key: &str,
        export: &str,
        protocol: Protocol,
        fixed: &str,
    ) -> io::Result<String>;
    /// Start a background provider or a tool. The foreground is returned to the caller.
    fn spawn(&mut self, launch: &ProgramLaunch) -> io::Result<()>;
    fn wait(&mut self, key: &str, predicate: Predicate) -> io::Result<()>;
}

#[derive(Debug)]
pub enum Error {
    Refused(Diagnostic),
    Io(io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(d) => d.fmt(f),
            Self::Io(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<Diagnostic> for Error {
    fn from(d: Diagnostic) -> Self {
        Self::Refused(d)
    }
}

pub struct Options<M> {
    pub mode: M,
    pub receipts: BTreeSet<String>,
}

pub struct DevSession<C: Catalog> {
    pub catalog: C,
    pub plan: SessionPlan,
    pub gate: ReadyGate,
    mode: C::Mode,
    receipts: BTreeSet<String>,
    /// `(member, export)` to its reserved address.
    listeners: BTreeMap<(String, String), String>,
    /// Each member's durable Place, as the Catalog reported it.
    pub places: BTreeMap<String, u64>,
    pub children: BTreeMap<String, C::Child>,
    programs: BTreeMap<String, ProgramLaunch>,
}

/// What a reload changed. Programs are never rerun silently.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reload {
    pub relaunched: Vec<String>,
    pub restart_needed: Vec<String>,
}

impl<C: Catalog> DevSession<C> {
    /// Start a session. Returns the foreground program, if the foreground is a plain
    /// program, for the caller's ordinary run path.
    pub fn start<R: Review>(
        review: &R,
        checked: &CheckedPlan,
        assemble: &mut impl FnMut(&R::Capture, &str) -> io::Result<[u8; 32]>,
        local: &mut impl Local,
        catalog: C,
        gate: ReadyGate,
        options: Options<C::Mode>,
    ) -> Result<(Self, Option<ProgramLaunch>), Error> {
        let capture = review.revalidate(checked)?;
        let plan = SessionPlan::from_checked(checked, &options.receipts)?;
        let mut session = Self {
            catalog,
            plan: plan.clone(),
            gate,
            mode: options.mode,
            receipts: options.receipts,
            listeners: BTreeMap::new(),
            places: BTreeMap::new(),
            children: BTreeMap::new(),
            programs: BTreeMap::new(),
        };
        for m in &plan.members {
            for e in &m.exports {
                let address = local.reserve(&m.key, &e.name, e.protocol, &e.fixed)?;
                session
                    .listeners
                    .insert((m.key.clone(), e.name.clone()), address);
            }
        }
        // Resolve every program before the first start so a refusal has no side effects.
        let mut programs = BTreeMap::new();
        for m in plan
            .members
            .iter()
            .filter(|m| m.runtime == Runtime::Program)
        {
            let launch =
                session.program(checked, &m.key, &m.args, &m.env, Vec::new(), m.foreground)?;
            programs.insert(m.key.clone(), launch);
        }
        let mut tools = Vec::new();
        for t in &plan.tools {
            let channel = session.gate.start(&t.input);
            tools.push(session.program(checked, &t.tool, &[], &[], channel, false)?);
        }
        // Tools prepare inputs their consumers wait on.
        for launch in &tools {
            local.spawn(launch)?;
        }
        let mut foreground = None;
        for m in &plan.members {
            for (peer, predicate) in &m.waits {
                if plan.members.iter().any(|o| &o.key == peer) {
                    local.wait(peer, *predicate)?;
                }
            }
            match m.runtime {
                Runtime::Place => session.launch_place(checked, &capture, assemble, m, true)?,
                Runtime::Program => {
                    let launch = programs[&m.key].clone();
                    if m.foreground {
                        foreground = Some(launch.clone());
                    } else {
                        local.spawn(&launch)?;
                    }
                    session.programs.insert(m.key.clone(), launch);
                }
            }
        }
        Ok((session, foreground))
    }

    /// Recheck an edited composition before mutating the live session. On refusal the last
    /// good session is untouched. Settings carry over unchanged.
    pub fn reload<R: Review>(
        &mut self,
        review: &R,
        checked: &CheckedPlan,
        assemble: &mut impl FnMut(&R::Capture, &str) -> io::Result<[u8; 32]>,
    ) -> Result<Reload, Error> {
        let capture = review.revalidate(checked)?;
        let plan = SessionPlan::from_checked(checked, &self.receipts)?;
        if plan.workspace != self.plan.workspace || plan.app != self.plan.app {
            return Err(
                refusal(checked, &plan.app, "", "a reload names another app".into()).into(),
            );
        }
        for m in &plan.members {
            for e in &m.exports {
                if !self
                    .listeners
                    .contains_key(&(m.key.clone(), e.name.clone()))
                {
                    return Err(refusal(
                        checked,
                        &m.key,
                        &e.name,
                        "a new listener needs a session restart".into(),
                    )
                    .into());
                }
            }
        }
        // Resolve every program first so a refusal leaves the session untouched.
        let mut programs = BTreeMap::new();
        for m in plan
            .members
            .iter()
            .filter(|m| m.runtime == Runtime::Program)
        {
            programs.insert(
                m.key.clone(),
                self.program(checked, &m.key, &m.args, &m.env, Vec::new(), m.foreground)?,
            );
        }
        let mut report = Reload::default();
        for m in &plan.members {
            match m.runtime {
                Runtime::Place => {
                    let first = !self.places.contains_key(&m.key);
                    self.launch_place(checked, &capture, assemble, m, first)?;
                    report.relaunched.push(m.key.clone());
                }
                Runtime::Program => {
                    if self.programs.get(&m.key) != programs.get(&m.key) {
                        report.restart_needed.push(m.key.clone());
                    }
                }
            }
        }
        self.plan = plan;
        Ok(report)
    }

    fn launch_place<K>(
        &mut self,
        checked: &CheckedPlan,
        capture: &K,
        assemble: &mut impl FnMut(&K, &str) -> io::Result<[u8; 32]>,
        m: &Member,
        register: bool,
    ) -> Result<(), Error> {
        if register {
            let listen = m
                .exports
                .first()
                .map(|e| self.listeners[&(m.key.clone(), e.name.clone())].clone())
                .unwrap_or_default();
            let reply = self.catalog.register(&m.key, &listen)?;
            self.answer(checked, &m.key, reply)?;
        }
        let assembly = assemble(capture, &m.key)?;
        let reply = self
            .catalog
            .launch(&m.key, &assembly, &m.args, &self.mode)?;
        self.answer(checked, &m.key, reply)
    }

    fn answer(
        &mut self,
        checked: &CheckedPlan,
        key: &str,
        reply: super::wire::DevReply<C::Child>,
    ) -> Result<(), Error> {
        if !reply.error.is_empty() {
            return Err(refusal(checked, key, "", reply.error).into());
        }
        if let Some(place) = reply.place {
            self.places.insert(key.into(), place);
        }
        if let Some(child) = reply.child {
            self.children.insert(key.into(), child);
        }
        Ok(())
    }

    /// Resolve a plain program's argv and Env exactly as the Catalog resolves service
    /// arguments: a session endpoint is the provider's reserved listener (`http://` for
    /// HTTP), an absent optional one is dropped, and anything else is refused.
    fn program(
        &self,
        checked: &CheckedPlan,
        key: &str,
        args: &[ServiceArg],
        env: &[(String, EnvValue)],
        channel: Vec<(String, String)>,
        foreground: bool,
    ) -> Result<ProgramLaunch, Error> {
        let mut argv = Vec::new();
        for a in args {
            match a {
                ServiceArg::ArgText(t) => argv.push(t.clone()),
                ServiceArg::ArgEndpoint(e) => {
                    if let Some(v) = self.resolve(checked, key, e)? {
                        argv.push(v)
                    }
                }
            }
        }
        let mut bindings: Vec<(String, Option<Vec<u8>>)> = channel
            .into_iter()
            .map(|(k, v)| (k, Some(v.into_bytes())))
            .collect();
        for (name, value) in env {
            let v = match value {
                EnvValue::Clear => None,
                EnvValue::Endpoint(e) => self.resolve(checked, key, e)?,
            };
            bindings.push((name.clone(), v.map(String::into_bytes)));
        }
        let reserved = ReservedEnv::new(bindings)
            .map_err(|why| Error::from(refusal(checked, key, "", why.to_string())))?;
        Ok(ProgramLaunch {
            key: key.into(),
            argv,
            reserved,
            foreground,
        })
    }

    fn resolve(
        &self,
        checked: &CheckedPlan,
        key: &str,
        e: &EndpointArg,
    ) -> Result<Option<String>, Error> {
        resolve(&self.listeners, key, e)
            .map_err(|why| Error::from(refusal(checked, key, &e.slot, why.into())))
    }

    /// Start the next generation of the tool bound to `input`: the gate drops the dead
    /// generation's upstream now, and the returned launch carries the new generation's
    /// channel names.
    pub fn restart_tool(
        &mut self,
        checked: &CheckedPlan,
        input: &str,
    ) -> Result<ProgramLaunch, Error> {
        let tool = self
            .plan
            .tools
            .iter()
            .find(|t| t.input == input)
            .map(|t| t.tool.clone())
            .ok_or_else(|| {
                Error::from(refusal(
                    checked,
                    &self.plan.app,
                    "",
                    format!("no tool is bound to {input}"),
                ))
            })?;
        let channel = self.gate.start(input);
        self.program(checked, &tool, &[], &[], channel, false)
    }
}

/// One endpoint's delivered text for `key`: a session endpoint is the provider's reserved
/// listener (`http://` for HTTP), an attached one its address, and an absent optional one
/// nothing. The Catalog and the process path resolve through this one rule.
pub fn resolve(
    listeners: &BTreeMap<(String, String), String>,
    key: &str,
    e: &EndpointArg,
) -> Result<Option<String>, &'static str> {
    if e.consumer != key {
        return Err("a service argument names another consumer");
    }
    let address = match e.source {
        Binding::Absent if e.required => return Err("a required input has no provider"),
        Binding::Absent => return Ok(None),
        Binding::Contract => return Err("a contract binding is not a local delivery"),
        Binding::External => e.address.clone(),
        Binding::Session => listeners
            .get(&(e.provider.clone(), e.export.clone()))
            .cloned()
            .ok_or("a service argument names no session provider")?,
    };
    Ok(Some(
        if e.protocol == Protocol::Http && !address.contains("://") {
            format!("http://{address}")
        } else {
            address
        },
    ))
}
