//! HCFG-VALIDATE-1 admission: run each hook on every occurrence of its type,
//! children before parent, and turn the issues they file into a report. The
//! engine executes the hooks; this module walks the document, builds their
//! argument images, resolves the places they name and keeps the issue cap.
use super::decoded::{host_memory, storage};
use super::guest::{Construction, Field, Hook, Plan};
use super::image::{Builder, Image};
use super::read::Index;
use super::*;
use hirsel_core_layout::{case_of, map_hash};

type Result<T> = std::result::Result<T, ReadFault>;

/// How one hook invocation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Returned,
    /// The hook failed: a fault, or the issue past the diagnostic cap.
    Failed,
    Steps,
    Bytes,
    Activations,
}

/// The invocation's memory after it ended, where the sink is read.
pub trait Memory {
    fn load(&self, at: u64, size: u64) -> u64;
    fn bytes(&self, at: u64, len: u64) -> Vec<u8>;
}

/// The engine side: the hooks' code, in [`Plan::hooks`] order.
pub trait Rules {
    /// The key the engine's maps are indexed with in an invocation.
    fn key(&self) -> map_hash::PreparedKey;
    /// Invoke hook `rule` on `value` (absent for a zero-sized `T`) and the
    /// sink `check`. `canonical` is the argument image's price. When the hook
    /// was entered, `read` sees the sink once the invocation ends.
    fn run(
        &mut self,
        rule: usize,
        canonical: u64,
        value: Option<Image>,
        check: Image,
        read: &mut dyn FnMut(&dyn Memory, u64) -> Result<()>,
    ) -> Result<Exit>;
}

/// A hooked root's compiler witness and rule image. A host reader runs them
/// on the installed [`Engine`] exactly as a guest decode runs them.
pub struct Validation {
    plan: Plan,
    rules: Vec<u8>,
}

impl std::fmt::Debug for Validation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Validation")
    }
}

/// Builds the executor of a rule image. The canonical evaluator installs
/// itself in each host process; `hirsel-data` sits below it.
pub trait Engine: Sync {
    fn rules<'a>(&'a self, image: &[u8], limits: &Limits) -> Box<dyn Rules + 'a>;
}

static ENGINE: std::sync::OnceLock<&'static dyn Engine> = std::sync::OnceLock::new();

/// Install the process's validation engine. The first one stays.
pub fn install(engine: &'static dyn Engine) {
    let _ = ENGINE.set(engine);
}

impl Descriptor {
    /// A root a host reader validates: the compiler witness of its type and
    /// the rule image the compiler built with it.
    pub fn validated(witness: &[u8], rules: Vec<u8>) -> Result<Self> {
        let (mut schema, plan) = Plan::from_compiler(witness)?;
        schema.validation = Some(std::sync::Arc::new(Validation { plan, rules }));
        Ok(schema)
    }

    /// Why a host reader cannot run this root's hooks, if it cannot.
    pub(crate) fn unrunnable(&self) -> Option<&'static str> {
        self.hooked()?;
        if self.validation.is_none() {
            Some(
                "schema declares a validation hook but carries no rule image (a built-in root's is rebuilt by `hirsel builtin-rules`)",
            )
        } else if ENGINE.get().is_none() {
            Some(
                "schema declares a validation hook but this process installed no validation engine (hirsel_core_eval::validate::install)",
            )
        } else {
            None
        }
    }
}

/// Run a host-read root's hooks, if it has any, on the installed engine.
pub(crate) fn host(
    schema: &Descriptor,
    value: &Decoded,
    index: &Index,
    limits: Limits,
) -> Result<Option<Report>> {
    let (Some(validation), Some(engine)) = (&schema.validation, ENGINE.get()) else {
        return Ok(None);
    };
    let mut rules = engine.rules(&validation.rules, &limits);
    admit(schema, &validation.plan, value, index, limits, &mut *rules)
}

/// The validated root, or the report that rejects it.
pub(crate) fn admit(
    schema: &Descriptor,
    plan: &Plan,
    value: &Decoded,
    index: &Index,
    limits: Limits,
    rules: &mut dyn Rules,
) -> Result<Option<Report>> {
    let mut walk = Walk {
        schema,
        plan,
        rules,
        key: None,
        cap: limits.diagnostics,
        issues: Vec::new(),
        path: Vec::new(),
    };
    let end = walk.visit(&Shape::Named(0), value, index);
    let issues = std::mem::take(&mut walk.issues);
    let (outcome, truncated) = match end? {
        Ok(()) if issues.is_empty() => return Ok(None),
        Ok(()) => (Outcome::Invalid, false),
        Err(Halt::Full) if walk.cap == 0 => (Outcome::Limit("diagnostics"), true),
        Err(Halt::Full) => (Outcome::Invalid, true),
        Err(Halt::Limit(kind)) => (Outcome::Limit(kind), false),
        Err(Halt::Fault(site)) => (Outcome::ValidatorFault(site), false),
    };
    Ok(Some(Report {
        outcome,
        issues,
        truncated,
    }))
}

/// Why validation ended before the last hook returned.
enum Halt {
    Full,
    Limit(&'static str),
    Fault(RuleSite),
}

struct Walk<'s, 'r> {
    schema: &'s Descriptor,
    plan: &'s Plan,
    rules: &'r mut dyn Rules,
    key: Option<map_hash::PreparedKey>,
    cap: usize,
    issues: Vec<Issue>,
    path: Vec<&'s str>,
}

type Step = Result<std::result::Result<(), Halt>>;

fn members<'d, 's>(m: &'d Members<'s>) -> impl Iterator<Item = &'d Decoded<'s>> {
    let (positional, labelled) = match m {
        Members::Positional(xs) => (&xs[..], &[][..]),
        Members::Labelled(xs) => (&[][..], &xs[..]),
    };
    positional.iter().chain(labelled.iter().map(|(_, v)| v))
}

fn shapes<'a>(fields: &'a Fields) -> Vec<(&'a Shape, Option<&'a str>)> {
    match fields {
        Fields::Labelled(fs) => fs.iter().map(|f| (&f.shape, Some(&*f.name))).collect(),
        Fields::Positional(ts) => ts.iter().map(|t| (t, None)).collect(),
    }
}

impl<'s> Walk<'s, '_> {
    /// Visit each occurrence below `value`, then `value`'s own hook.
    fn visit(&mut self, shape: &'s Shape, value: &Decoded, index: &Index) -> Step {
        let kids = &index.children;
        match (shape, value) {
            (Shape::List(item), Decoded::Members(Members::Positional(xs))) => {
                for (x, at) in xs.iter().zip(kids) {
                    if let Err(halt) = self.visit(item, x, at)? {
                        return Ok(Err(halt));
                    }
                }
            }
            (Shape::Map(item), Decoded::Map(pairs)) => {
                for ((_, x), at) in pairs.iter().zip(kids) {
                    if let Err(halt) = self.visit(item, x, at)? {
                        return Ok(Err(halt));
                    }
                }
            }
            (Shape::Option(item), Decoded::Case("Some", Members::Positional(xs))) => {
                return self.visit(item, &xs[0], &kids[0]);
            }
            (Shape::Tuple(types), Decoded::Members(Members::Positional(xs))) => {
                for ((ty, x), at) in types.iter().zip(xs).zip(kids) {
                    if let Err(halt) = self.visit(ty, x, at)? {
                        return Ok(Err(halt));
                    }
                }
            }
            (Shape::Named(i), _) => {
                let nominal = &self.schema.types[*i];
                let fields: Vec<(&'s Shape, Option<&'s str>)> = match (&nominal.body, value) {
                    (Body::Record(fs), _) => {
                        fs.iter().map(|f| (&f.shape, Some(&*f.name))).collect()
                    }
                    (Body::Sum(cases), Decoded::Case(name, _)) => {
                        let case = cases.iter().find(|c| c.name == *name).unwrap();
                        shapes(&case.fields)
                    }
                    _ => unreachable!("reader and schema disagree"),
                };
                let values = match value {
                    Decoded::Members(m) | Decoded::Case(_, m) => m,
                    _ => unreachable!("reader and schema disagree"),
                };
                for (((ty, name), x), at) in fields.into_iter().zip(members(values)).zip(kids) {
                    if let Some(name) = name {
                        self.path.push(name);
                    }
                    let end = self.visit(ty, x, at)?;
                    if name.is_some() {
                        self.path.pop();
                    }
                    if let Err(halt) = end {
                        return Ok(Err(halt));
                    }
                }
                if nominal.validate.is_some() {
                    return self.hook(*i, value, index);
                }
            }
            _ => {}
        }
        Ok(Ok(()))
    }

    fn hook(&mut self, nominal: usize, value: &Decoded, index: &Index) -> Step {
        let rule = self
            .plan
            .hooks
            .iter()
            .position(|h| h.nominal == nominal)
            .expect("each hooked nominal has a rule");
        let hook = &self.plan.hooks[rule];
        let key = *self.key.get_or_insert_with(|| self.rules.key());
        let canonical = canonical(&self.schema.types, &Shape::Named(nominal), value);
        let node = &self.plan.nodes[hook.value];
        let image = if node.size == 0 {
            None
        } else {
            let mut free = |_: u64| -> Result<()> { Ok(()) };
            let mut out = Builder::new(self.plan, key, &mut free);
            out.block(None, node.size, node.align, Some(0), false)?;
            out.value((0, 0), hook.value, value)?;
            Some(out.image)
        };
        let room = (self.cap - self.issues.len()) as u64;
        let check = sink(self.plan, hook, key, room)?;
        let mut found = None;
        let exit = self
            .rules
            .run(rule, canonical, image, check, &mut |memory, at| {
                found = Some(findings(self.plan, hook.check, memory, at)?);
                Ok(())
            })?;
        let site = || RuleSite {
            source: format!(
                "{}.{}",
                self.schema.types[nominal].module,
                self.schema.types[nominal]
                    .validate
                    .as_deref()
                    .unwrap_or_default()
            ),
            span: Span::default(),
        };
        let (filed, truncated) = found.unwrap_or_default();
        for finding in filed {
            match self.resolve(nominal, value, index, &finding)? {
                Some(issue) => {
                    self.issues.try_reserve(1).map_err(|_| host_memory())?;
                    self.issues.push(issue);
                }
                None => return Ok(Err(Halt::Fault(site()))),
            }
        }
        Ok(match exit {
            Exit::Returned => Ok(()),
            Exit::Failed if truncated => Err(Halt::Full),
            Exit::Failed => Err(Halt::Fault(site())),
            Exit::Steps => Err(Halt::Limit("validation_steps")),
            Exit::Bytes => Err(Halt::Limit("validation_bytes")),
            Exit::Activations => Err(Halt::Limit("activations")),
        })
    }

    /// The issue a finding names, or `None` when a place selects nothing in
    /// this occurrence, which faults the hook.
    fn resolve(
        &self,
        nominal: usize,
        value: &Decoded,
        index: &Index,
        finding: &Finding,
    ) -> Result<Option<Issue>> {
        let mut path = storage(self.path.len())?;
        path.extend(self.path.iter().map(|s| s.to_string()));
        let Some(primary) = self.place(nominal, value, index, &finding.primary, &mut path) else {
            return Ok(None);
        };
        let related = match &finding.related {
            Some(mark) => match self.place(nominal, value, index, mark, &mut Vec::new()) {
                Some(origin) => Some(origin),
                None => return Ok(None),
            },
            None => None,
        };
        Ok(Some(Issue {
            code: finding.code.clone(),
            message: finding.message.clone(),
            path,
            primary,
            related,
            hint: None,
            fix: None,
        }))
    }

    /// The origin `mark` selects from the occurrence, extending `path` with
    /// the schema field names it passes.
    fn place(
        &self,
        nominal: usize,
        value: &Decoded,
        index: &Index,
        mark: &Mark,
        path: &mut Vec<String>,
    ) -> Option<Origin> {
        let types = &self.schema.types;
        let mut shape = &Shape::Named(nominal);
        let mut value = value;
        let mut index = index;
        // A sum's case step leaves its payload fields for the next step.
        let mut payload: Option<&Fields> = None;
        let steps = mark
            .selector
            .split('.')
            .filter(|_| !mark.selector.is_empty());
        for step in steps {
            let (fields, m) = match payload.take() {
                Some(fields) => match value {
                    Decoded::Case(_, m) => (fields, m),
                    _ => return None,
                },
                None => {
                    while let (Shape::Option(inner), Decoded::Case(case, m)) = (shape, value) {
                        if *case != "Some" {
                            return None;
                        }
                        shape = inner;
                        value = members(m).next()?;
                        index = index.children.first()?;
                    }
                    match (shape, value) {
                        (Shape::List(item), Decoded::Members(Members::Positional(xs)))
                            if step == "[]" =>
                        {
                            let at = usize::try_from(mark.ordinal?).ok()?;
                            shape = item;
                            value = xs.get(at)?;
                            index = index.children.get(at)?;
                            continue;
                        }
                        (Shape::Map(item), Decoded::Map(pairs)) if step == "[]" => {
                            let at = usize::try_from(mark.ordinal?).ok()?;
                            shape = item;
                            value = &pairs.get(at)?.1;
                            index = index.children.get(at)?;
                            continue;
                        }
                        (Shape::Tuple(ts), Decoded::Members(Members::Positional(xs))) => {
                            let at: usize = step.parse().ok()?;
                            shape = ts.get(at)?;
                            value = xs.get(at)?;
                            index = index.children.get(at)?;
                            continue;
                        }
                        (Shape::Named(i), _) => match (&types[*i].body, value) {
                            (Body::Record(fs), Decoded::Members(m)) => {
                                let at = fs.iter().position(|f| f.name == step)?;
                                path.push(fs[at].name.clone());
                                shape = &fs[at].shape;
                                value = members(m).nth(at)?;
                                index = index.children.get(at)?;
                                continue;
                            }
                            (Body::Sum(cases), Decoded::Case(active, _)) => {
                                let case = cases.iter().find(|c| c.name == step)?;
                                if case.name != *active {
                                    return None;
                                }
                                payload = Some(&case.fields);
                                continue;
                            }
                            _ => return None,
                        },
                        _ => return None,
                    }
                }
            };
            let at = match fields {
                Fields::Labelled(fs) => {
                    let at = fs.iter().position(|f| f.name == step)?;
                    path.push(fs[at].name.clone());
                    shape = &fs[at].shape;
                    at
                }
                Fields::Positional(ts) => {
                    let at: usize = step.parse().ok()?;
                    shape = ts.get(at)?;
                    at
                }
            };
            value = members(m).nth(at)?;
            index = index.children.get(at)?;
        }
        Some(index.origin)
    }
}

/// HCFG-VALIDATE-1's canonical argument image size: a list or map has an
/// eight-byte count, a string or byte string an eight-byte length then its
/// bytes, a map entry its key then its value, a sum or option an eight-byte
/// case ordinal then its payload, and a scalar its width.
pub fn canonical(types: &[Nominal], shape: &Shape, value: &Decoded) -> u64 {
    let all = |shapes: &mut dyn Iterator<Item = &Shape>, m: &Members| {
        shapes
            .zip(members(m))
            .fold(0u64, |n, (s, v)| n.saturating_add(canonical(types, s, v)))
    };
    match (shape, value) {
        (Shape::Unit, _) => 0,
        (Shape::Scalar(s), v) => match (s, v) {
            (Scalar::String, Decoded::Scalar(v)) => 8 + v.as_str().map_or(0, str::len) as u64,
            (Scalar::String, Decoded::Default(v)) => 8 + v.as_str().map_or(0, str::len) as u64,
            (Scalar::Bytes, Decoded::Bytes(b)) => 8 + b.len() as u64,
            (Scalar::Bytes, Decoded::Default(v)) => 8 + v.as_array().map_or(0, Vec::len) as u64,
            (Scalar::Bool | Scalar::U8 | Scalar::I8, _) => 1,
            (Scalar::U16 | Scalar::I16, _) => 2,
            (Scalar::U32 | Scalar::I32 | Scalar::Char | Scalar::F32, _) => 4,
            _ => 8,
        },
        (Shape::List(item), Decoded::Members(Members::Positional(xs))) => xs
            .iter()
            .fold(8u64, |n, x| n.saturating_add(canonical(types, item, x))),
        (Shape::Map(item), Decoded::Map(pairs)) => pairs.iter().fold(8u64, |n, (k, x)| {
            n.saturating_add(8 + k.len() as u64)
                .saturating_add(canonical(types, item, x))
        }),
        (Shape::Option(item), Decoded::Case(_, m)) => {
            8u64.saturating_add(all(&mut std::iter::repeat(item.as_ref()), m))
        }
        (Shape::Tuple(ts), Decoded::Members(m)) => all(&mut ts.iter(), m),
        (Shape::Named(i), _) => match (&types[*i].body, value) {
            (Body::Record(fs), Decoded::Members(m)) => all(&mut fs.iter().map(|f| &f.shape), m),
            (Body::Sum(cases), Decoded::Case(name, m)) => {
                let case = cases.iter().find(|c| c.name == *name).unwrap();
                let shapes = shapes(&case.fields);
                8u64.saturating_add(all(&mut shapes.iter().map(|(s, _)| *s), m))
            }
            _ => unreachable!("reader and schema disagree"),
        },
        _ => unreachable!("reader and schema disagree"),
    }
}

/// A fresh `data.Check[T]`: no findings, `room` issues left, not truncated.
fn sink(plan: &Plan, hook: &Hook, key: map_hash::PreparedKey, room: u64) -> Result<Image> {
    let node = &plan.nodes[hook.check];
    let mut free = |_: u64| -> Result<()> { Ok(()) };
    let mut out = Builder::new(plan, key, &mut free);
    out.block(None, node.size, node.align, Some(0), false)?;
    let Construction::Record(fields) = &node.body else {
        unreachable!("a sink is a record")
    };
    let room_at = field(fields, "room");
    out.word(
        (0, room_at.offset as usize),
        plan.nodes[room_at.node].size,
        room,
    );
    Ok(out.image)
}

fn field<'p>(fields: &'p [Field], name: &str) -> &'p Field {
    fields
        .iter()
        .find(|f| f.name == name)
        .expect("std.data layout")
}

/// A place a hook named, before it is resolved: a selector and the ordinal
/// of its `[]` step.
struct Mark {
    selector: String,
    ordinal: Option<u64>,
}

struct Finding {
    code: String,
    message: String,
    primary: Mark,
    related: Option<Mark>,
}

/// The findings of the sink at `at` and whether its cap was exceeded.
fn findings(
    plan: &Plan,
    check: usize,
    memory: &dyn Memory,
    at: u64,
) -> Result<(Vec<Finding>, bool)> {
    let Construction::Record(fields) = &plan.nodes[check].body else {
        unreachable!("a sink is a record")
    };
    let list = field(fields, "findings");
    let truncated = field(fields, "truncated");
    let truncated = memory.load(at + truncated.offset, 1) != 0;
    let Construction::List { item, .. } = plan.nodes[list.node].body else {
        unreachable!("findings are a list")
    };
    let at = at + list.offset;
    let n = memory.load(at + 8, 8);
    let stride = plan.nodes[item].size;
    let base = memory.load(at, 8);
    let mut out = storage(usize::try_from(n).map_err(|_| host_memory())?)?;
    let Construction::Record(parts) = &plan.nodes[item].body else {
        unreachable!("a finding is a record")
    };
    for i in 0..n {
        let at = base + i * stride;
        let part = |name| {
            let f = field(parts, name);
            (at + f.offset, f.node)
        };
        let (code, _) = part("code");
        let (message, _) = part("message");
        let (primary, mark) = part("primary");
        let (related, option) = part("related");
        out.push(Finding {
            code: text(memory, code)?,
            message: text(memory, message)?,
            primary: read_mark(plan, mark, memory, primary)?,
            related: match some(plan, option, memory, related) {
                Some((at, node)) => Some(read_mark(plan, node, memory, at)?),
                None => None,
            },
        });
    }
    Ok((out, truncated))
}

fn read_mark(plan: &Plan, node: usize, memory: &dyn Memory, at: u64) -> Result<Mark> {
    let Construction::Record(fields) = &plan.nodes[node].body else {
        unreachable!("a mark is a record")
    };
    let selector = field(fields, "selector");
    let ordinal = field(fields, "ordinal");
    Ok(Mark {
        selector: text(memory, at + selector.offset)?,
        ordinal: some(plan, ordinal.node, memory, at + ordinal.offset)
            .map(|(at, node)| memory.load(at, plan.nodes[node].size)),
    })
}

/// The payload address and row of a present option at `at`.
fn some(plan: &Plan, node: usize, memory: &dyn Memory, at: u64) -> Option<(u64, usize)> {
    let Construction::Sum { tag, cases } = &plan.nodes[node].body else {
        unreachable!("an option is a sum")
    };
    let case = tag.as_ref().map_or(0, |tag| {
        case_of(tag, memory.load(at + tag.offset, tag.width)) as usize
    });
    let (name, fields) = &cases[case];
    (name == "Some").then(|| (at + fields[0].offset, fields[0].node))
}

fn text(memory: &dyn Memory, at: u64) -> Result<String> {
    let len = memory.load(at + 8, 8);
    let bytes = if len == 0 {
        Vec::new()
    } else {
        memory.bytes(memory.load(at, 8), len)
    };
    String::from_utf8(bytes).map_err(|_| host_memory())
}

/// The rules of a witness whose plan has no hooks.
pub struct NoRules;

impl Rules for NoRules {
    fn key(&self) -> map_hash::PreparedKey {
        unreachable!("a plan without hooks runs no rule")
    }
    fn run(
        &mut self,
        _: usize,
        _: u64,
        _: Option<Image>,
        _: Image,
        _: &mut dyn FnMut(&dyn Memory, u64) -> Result<()>,
    ) -> Result<Exit> {
        unreachable!("a plan without hooks runs no rule")
    }
}
