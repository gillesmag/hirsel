use super::*;
use crate::decoded::{host_memory, storage};
use hirsel_core_syntax::{DataParseError, parse_data, parse_data_file};

#[derive(Debug)]
pub(super) struct Index<'s> {
    pub origin: Origin,
    pub key: Option<Origin>,
    pub field: Option<&'s str>,
    pub children: Vec<Index<'s>>,
    pub map: bool,
    pub record: bool,
    pub tagged: bool,
}

impl Index<'_> {
    fn leaf(role: Role, span: Span) -> Self {
        Self {
            origin: Origin { role, span },
            key: None,
            field: None,
            children: Vec::new(),
            map: false,
            record: false,
            tagged: false,
        }
    }
    pub fn written(&self) -> bool {
        !matches!(self.origin.role, Role::Omitted | Role::DeclaredDefault)
    }
}

type Checked<'s> = (Decoded<'s>, Index<'s>);
type Pay<'a> = dyn FnMut(u64) -> std::result::Result<(), ReadFault> + 'a;

enum Stop {
    Fault(ReadFault),
    Full,
}
impl From<ReadFault> for Stop {
    fn from(f: ReadFault) -> Self {
        Self::Fault(f)
    }
}
type Walk<T> = Result<T, Stop>;

struct Collector<'a, 's> {
    pay: &'a mut Pay<'a>,
    cap: usize,
    decoded_bytes: usize,
    issues: Vec<Issue>,
    path: Vec<&'s str>,
}

impl<'a, 's> Collector<'a, 's> {
    fn new(limits: Limits, pay: &'a mut Pay<'a>) -> Self {
        Self {
            cap: limits.diagnostics,
            decoded_bytes: limits.decoded_bytes,
            pay,
            issues: Vec::new(),
            path: Vec::new(),
        }
    }
    fn remaining(&self) -> usize {
        self.cap - self.issues.len()
    }
    fn emit(
        &mut self,
        code: &'static str,
        message: &'static str,
        primary: Origin,
        related: Option<Origin>,
    ) -> Walk<()> {
        if self.remaining() == 0 {
            return Err(Stop::Full);
        }
        let size = self
            .path
            .iter()
            .try_fold(128u64, |n, name| n.checked_add(24 + name.len() as u64))
            .ok_or_else(host_memory)?;
        self.decoded_bytes = self
            .decoded_bytes
            .checked_sub(usize::try_from(size).map_err(|_| host_memory())?)
            .ok_or_else(|| error(ErrorKind::Limit("decoded bytes"), primary.span))?;
        (self.pay)(size)?;
        let mut path = storage(self.path.len())?;
        for name in &self.path {
            path.push(copy_name(name)?);
        }
        self.issues.try_reserve(1).map_err(|_| host_memory())?;
        self.issues.push(Issue {
            code: code.into(),
            message: message.into(),
            path,
            primary,
            related,
            hint: None,
        });
        Ok(())
    }
    fn collect<T>(&mut self, result: Walk<Option<T>>) -> Walk<Option<T>> {
        if let Err(Stop::Fault(ReadFault {
            kind: ErrorKind::Invalid(message),
            span,
        })) = result
        {
            let code = match message {
                "data syntax" => "data.syntax",
                "expected scalar literal" => "data.scalar",
                "wrong nominal root" | "ambiguous schema digest" => "data.root",
                _ => "data.structure",
            };
            self.emit(
                code,
                message,
                Origin {
                    role: Role::Value,
                    span,
                },
                None,
            )?;
            Ok(None)
        } else {
            result
        }
    }
    fn finish<T>(mut self, result: Walk<Option<T>>) -> Result<T, Report> {
        let result = self.collect(result);
        let (outcome, truncated) = match result {
            Ok(Some(value)) if self.issues.is_empty() => return Ok(value),
            Ok(_) => (Outcome::Invalid, false),
            Err(Stop::Full) if self.cap == 0 => (Outcome::Limit("diagnostics"), true),
            Err(Stop::Full) => (Outcome::Invalid, true),
            Err(Stop::Fault(fault)) => (Report::from(fault).outcome, false),
        };
        Err(Report {
            outcome,
            issues: self.issues,
            truncated,
        })
    }
}

pub fn decode<'s>(
    bytes: &[u8],
    roots: &[&'s Descriptor],
    limits: Limits,
) -> Result<Document<'s>, Report> {
    decode_with_root(bytes, roots, limits, &mut |_| ())
}

pub fn decode_with_root<'s>(
    bytes: &[u8],
    roots: &[&'s Descriptor],
    limits: Limits,
    selected: &mut dyn FnMut(&Descriptor),
) -> Result<Document<'s>, Report> {
    read_document(bytes, roots, limits, selected, true)
}

/// Bootstrap discovery of a whole document: the structural read alone, with
/// no validation hook run. Only build tooling uses it, to discover the
/// repository's own packages before a toolchain that runs their rules exists;
/// it admits nothing to a program, and every toolchain read of the same file
/// runs the rules (HCFG-VALIDATE-1).
pub fn structure<'s>(
    bytes: &[u8],
    roots: &[&'s Descriptor],
    limits: Limits,
) -> Result<Document<'s>, Report> {
    read_document(bytes, roots, limits, &mut |_| (), false)
}

fn read_document<'s>(
    bytes: &[u8],
    roots: &[&'s Descriptor],
    limits: Limits,
    selected: &mut dyn FnMut(&Descriptor),
    admit: bool,
) -> Result<Document<'s>, Report> {
    let mut pay = |_| Ok(());
    let mut collector = Collector::new(limits, &mut pay);
    let result = (|| {
        input_limit(bytes, limits)?;
        let syntax = parse_data_file(bytes).map_err(parse_error)?;
        let checked = semantic(
            syntax.item(0),
            roots,
            limits,
            &mut collector,
            selected,
            !admit,
        )?;
        Ok(checked.map(|(schema, value, index)| (schema, syntax, value, index)))
    })();
    let (schema, syntax, value, index) = collector.finish(result)?;
    if admit && let Some(report) = crate::validate::host(schema, &value, &index, limits)? {
        return Err(report);
    }
    Ok(Document {
        schema,
        syntax,
        value: value.projection(),
        index,
    })
}

fn input_limit(bytes: &[u8], limits: Limits) -> Result<(), ReadFault> {
    if bytes.len() > limits.input_bytes {
        return Err(error(ErrorKind::Limit("input bytes"), Span::default()));
    }
    Ok(())
}

fn parse_error(e: DataParseError) -> ReadFault {
    match e {
        DataParseError::HostMemory => host_memory(),
        DataParseError::Syntax(at) => error(ErrorKind::Invalid("data syntax"), at),
        DataParseError::Resource(r) => error(ErrorKind::Limit("parser nesting"), r.site()),
    }
}
pub(crate) fn guest_with_budget<'s, T>(
    bytes: &[u8],
    schema: &'s Descriptor,
    limits: Limits,
    pay: &mut Pay<'_>,
    admit: impl FnOnce(Decoded<'s>, Index<'s>) -> T,
) -> Result<T, Report> {
    let mut collector = Collector::new(limits, pay);
    let result = (|| {
        input_limit(bytes, limits)?;
        (collector.pay)(128 * (bytes.len() as u64).saturating_add(1))?;
        let parsed = parse_data(bytes).map_err(parse_error)?;
        Ok(semantic(
            parsed.item(),
            &[schema],
            limits,
            &mut collector,
            &mut |_| (),
            true,
        )?
        .map(|(_, value, index)| (value, index)))
    })();
    collector
        .finish(result)
        .map(|(value, index)| admit(value, index))
}

fn semantic<'s>(
    item: Item<'_>,
    roots: &[&'s Descriptor],
    limits: Limits,
    collector: &mut Collector<'_, 's>,
    selected: &mut dyn FnMut(&Descriptor),
    hooks: bool,
) -> Walk<Option<(&'s Descriptor, Decoded<'s>, Index<'s>)>> {
    let root = Site(item, item.root);
    if item.tree.nodes.len() > limits.nodes {
        return Err(error(ErrorKind::Limit("nodes"), root.span()).into());
    }
    let mut kids = root.kids();
    let head = kids.next().unwrap();
    let schema = nominal(head, roots)?;
    if !hooks && let Some(missing) = schema.unrunnable() {
        // HCFG-VALIDATE-1: a hooked schema is read only with its validation
        // artifact and an engine to run it.
        return Err(head.error(missing).into());
    }
    selected(schema);
    let mut reader = Reader {
        schema,
        limits,
        collector,
    };
    let Body::Record(fields) = &schema.types[0].body else {
        unreachable!()
    };
    Ok(reader
        .record(root, kids, fields, 1)?
        .map(|(value, index)| (schema, value, index)))
}

fn nominal<'s>(head: Site, roots: &[&'s Descriptor]) -> Result<&'s Descriptor, ReadFault> {
    let mut words = head.words();
    let module = words.next().unwrap();
    let name = words.nth(1).unwrap();
    let mut accepted = roots
        .iter()
        .copied()
        .filter(|s| s.module() == module && s.root() == name);
    let schema = accepted
        .next()
        .ok_or_else(|| head.error("wrong nominal root"))?;
    if accepted.any(|s| s.digest() != schema.digest()) {
        return Err(head.error("ambiguous schema digest"));
    }
    Ok(schema)
}

/// A tolerant pre-read of one record's top-level string fields, for fields whose
/// position and spelling a schema family freezes (hcfg.md "Manifest refusals").
/// The root is `<family><digits>.<root>` for one of `roots`, of any generation.
/// When `nested` names a field of that root, the record read is the one in
/// `nested: Some(<Ctor>(...))` instead. Nothing else is checked, so other fields
/// may use labels, types and constructors this reader does not know. Returns, for
/// each of `names`, its value when it is a string literal; `None` when the
/// document does not parse or has another root.
pub fn pre_read_strings(
    bytes: &[u8],
    family: &str,
    roots: &[(&str, Option<&str>)],
    names: &[&str],
) -> Option<Vec<Option<String>>> {
    let limits = Limits::default();
    input_limit(bytes, limits).ok()?;
    let parsed = parse_data(bytes).ok()?;
    let item = parsed.item();
    let root = Site(item, item.root);
    if item.tree.nodes.len() > limits.nodes {
        return None;
    }
    let mut kids = root.kids();
    let mut words = kids.next()?.words();
    let module = words.next()?;
    let generation = module.strip_prefix(family)?;
    if generation.is_empty() || !generation.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let name = words.nth(1)?;
    let (_, nested) = roots.iter().find(|(root, _)| *root == name)?;
    fn labelled<'a>(site: Site<'a>, label: &str) -> Option<Site<'a>> {
        site.kids()
            .filter(|arg| arg.kind() == NodeKind::LabelledArgument)
            .find(|arg| arg.token() == Some(label))
            .and_then(|arg| arg.kids().next())
    }
    let record = match nested {
        None => root,
        Some(field) => {
            let some = labelled(root, field)?;
            let (head, mut args) = constructor(some).ok()?;
            let inner = args.next().filter(|_| head == "Some" && args.len() == 0)?;
            let _ = constructor(inner).ok()?;
            inner
        }
    };
    let string = |at: Site<'_>| match crate::Scalar::String.literal(at).ok()? {
        Some((Decoded::Scalar(Value::String(text)), _)) => Some(text),
        _ => None,
    };
    Some(
        names
            .iter()
            .map(|name| labelled(record, name).and_then(string))
            .collect(),
    )
}

/// Whether a value of `shape` contains a nominal that declares a hook.
fn reaches_hook(schema: &Descriptor, shape: &Shape, seen: &mut [bool]) -> bool {
    match shape {
        Shape::Scalar(_) | Shape::Unit => false,
        Shape::List(inner) | Shape::Map(inner) | Shape::Option(inner) => {
            reaches_hook(schema, inner, seen)
        }
        Shape::Tuple(items) => items.iter().any(|s| reaches_hook(schema, s, seen)),
        Shape::Named(i) => {
            if std::mem::replace(&mut seen[*i], true) {
                return false;
            }
            let nominal = &schema.types[*i];
            nominal.validate.is_some()
                || match &nominal.body {
                    Body::Record(fields) => {
                        fields.iter().any(|f| reaches_hook(schema, &f.shape, seen))
                    }
                    Body::Sum(cases) => cases.iter().any(|c| match &c.fields {
                        Fields::Labelled(fields) => {
                            fields.iter().any(|f| reaches_hook(schema, &f.shape, seen))
                        }
                        Fields::Positional(shapes) => {
                            shapes.iter().any(|s| reaches_hook(schema, s, seen))
                        }
                    }),
                }
        }
    }
}

/// Bootstrap discovery only checks the requested field. Other fields can belong to a newer compiler.
pub fn project_field<'s>(
    bytes: &[u8],
    roots: &[&'s Descriptor],
    name: Option<&str>,
    limits: Limits,
) -> Result<(&'s Descriptor, Option<Value>, Span), Report> {
    let mut pay = |_| Ok(());
    let mut collector = Collector::new(limits, &mut pay);
    let result = (|| {
        input_limit(bytes, limits)?;
        let parsed = parse_data(bytes).map_err(parse_error)?;
        let item = parsed.item();
        let root = Site(item, item.root);
        if item.tree.nodes.len() > limits.nodes {
            return Err(error(ErrorKind::Limit("nodes"), root.span()).into());
        }
        let mut kids = root.kids();
        let head = kids.next().unwrap();
        let schema = nominal(head, roots)?;
        let insert = root
            .kids()
            .nth(1)
            .map_or(root.span().end - 1, |arg| arg.span().start);
        let mut span = Span {
            start: insert,
            end: insert,
        };
        let Some(name) = name else {
            return Ok(Some((schema, None, span)));
        };
        let Body::Record(fields) = &schema.types[0].body else {
            unreachable!()
        };
        let field = fields
            .iter()
            .find(|f| f.name == name)
            .ok_or_else(|| root.error("unknown projection field"))?;
        // A hook on an enclosing type is a whole-document rule the full read
        // runs; one the projected value reaches would run on it here.
        if reaches_hook(schema, &field.shape, &mut vec![false; schema.types.len()]) {
            return Err(head
                .error("schema declares a validation hook this reader cannot run")
                .into());
        }
        let mut reader = Reader {
            schema,
            limits,
            collector: &mut collector,
        };
        reader.length(kids.len(), root)?;
        let mut first = None;
        let mut value = None;
        for arg in kids {
            if arg.kind() != NodeKind::LabelledArgument {
                return Err(arg.error("expected a labelled field").into());
            }
            let label = arg.token().unwrap();
            spend(
                &mut reader.limits.comparison_bytes,
                1 + label.len().min(name.len()),
                "key comparisons",
                arg,
            )?;
            if label != name {
                continue;
            }
            reader
                .collector
                .path
                .try_reserve(1)
                .map_err(|_| host_memory())?;
            reader.collector.path.push(&field.name);
            let key = label_origin(arg);
            if let Some(original) = first {
                reader.collector.emit(
                    "data.duplicate_field",
                    "duplicate field",
                    key,
                    Some(original),
                )?;
            } else {
                first = Some(key);
                let node = arg.kids().next().unwrap();
                span = node.span();
                value = reader.check(node, &field.shape, 2)?.map(|(v, _)| v);
            }
            reader.collector.path.pop();
        }
        Ok(Some((schema, value, span)))
    })();
    collector
        .finish(result)
        .map(|(schema, value, span)| (schema, value.map(Decoded::projection), span))
}

struct Reader<'s, 'a, 'p> {
    schema: &'s Descriptor,
    limits: Limits,
    collector: &'a mut Collector<'p, 's>,
}
fn spend(budget: &mut usize, n: usize, label: &'static str, at: Site) -> Walk<()> {
    *budget = budget
        .checked_sub(n)
        .ok_or_else(|| error(ErrorKind::Limit(label), at.span()))?;
    Ok(())
}
impl<'s> Reader<'s, '_, '_> {
    fn length(&self, n: usize, at: Site) -> Walk<()> {
        if n > self.limits.collection {
            return Err(error(ErrorKind::Limit("collection length"), at.span()).into());
        }
        Ok(())
    }

    fn children(&mut self, at: Site, n: usize) -> Walk<Vec<Index<'s>>> {
        spend(&mut self.limits.nodes, n, "nodes", at)?;
        (self.collector.pay)((n as u64).checked_mul(96).ok_or_else(host_memory)?)?;
        Ok(storage(n)?)
    }

    fn check(&mut self, at: Site, shape: &Shape, depth: usize) -> Walk<Option<Checked<'s>>> {
        let result = self.value(at, shape, depth);
        self.collector.collect(result)
    }
    fn value(&mut self, at: Site, shape: &Shape, depth: usize) -> Walk<Option<Checked<'s>>> {
        if depth > self.limits.depth {
            return Err(error(ErrorKind::Limit("depth"), at.span()).into());
        }
        let mut kids = at.kids();
        if at.kind() == NodeKind::Group {
            let Some((value, mut index)) = self.check(kids.next().unwrap(), shape, depth + 1)?
            else {
                return Ok(None);
            };
            index.origin.span = at.span();
            return Ok(Some((value, index)));
        }
        let leaf = Index::leaf(Role::Value, at.span());
        match shape {
            Shape::Unit if at.kind() == NodeKind::Unit => {
                Ok(Some((Decoded::Scalar(Value::Null), leaf)))
            }
            Shape::Scalar(s) => {
                let (value, size) = s
                    .literal(at)?
                    .ok_or_else(|| at.error("expected scalar literal"))?;
                spend(&mut self.collector.decoded_bytes, size, "decoded bytes", at)?;
                Ok(Some((value, leaf)))
            }
            Shape::Tuple(types) if at.kind() == NodeKind::Tuple => {
                self.sequence(at, kids, types, depth)
            }
            Shape::List(shape) if at.kind() == NodeKind::Array => {
                self.length(kids.len(), at)?;
                self.sequence_items(at, kids.map(|kid| (kid, shape.as_ref())), depth)
            }
            Shape::Map(shape) if at.kind() == NodeKind::Array => self.map(at, shape, depth),
            Shape::Option(shape) => {
                let (name, arguments) = constructor(at)?;
                let Some((values, mut index)) = (match (name, arguments.len(), at.kind()) {
                    ("None", 0, NodeKind::Path) => {
                        Some((Decoded::Members(Members::Positional(Vec::new())), leaf))
                    }
                    ("Some", 1, NodeKind::Call) => {
                        self.sequence(at, arguments, std::slice::from_ref(shape.as_ref()), depth)?
                    }
                    _ => return Err(at.error("expected an option constructor").into()),
                }) else {
                    return Ok(None);
                };
                spend(&mut self.collector.decoded_bytes, 4, "decoded bytes", at)?;
                index.tagged = true;
                Ok(Some((
                    tag(if name == "None" { "None" } else { "Some" }, values),
                    index,
                )))
            }
            Shape::Named(i) => {
                let (name, arguments) = constructor(at)?;
                let nominal = &self.schema.types[*i];
                match &nominal.body {
                    Body::Record(fields) if name == nominal.name && at.kind() == NodeKind::Call => {
                        self.record(at, arguments, fields, depth)
                    }
                    Body::Sum(cases) => {
                        let case = cases
                            .iter()
                            .find(|c| c.name == name)
                            .ok_or_else(|| at.error("unexpected data case"))?;
                        let Some((fields, mut index)) = (match &case.fields {
                            Fields::Positional(types)
                                if types.is_empty() && at.kind() != NodeKind::Path =>
                            {
                                return Err(at.error("expected bare case").into());
                            }
                            Fields::Positional(types) => {
                                self.sequence(at, arguments, types, depth)?
                            }
                            Fields::Labelled(_) if at.kind() != NodeKind::Call => {
                                return Err(at.error("expected labelled case arguments").into());
                            }
                            Fields::Labelled(fields) => {
                                self.record(at, arguments, fields, depth)?
                            }
                        }) else {
                            return Ok(None);
                        };
                        spend(&mut self.collector.decoded_bytes, 4, "decoded bytes", at)?;
                        index.tagged = true;
                        Ok(Some((tag(&case.name, fields), index)))
                    }
                    _ => Err(at.error("wrong record constructor").into()),
                }
            }
            _ => Err(at.error("expected literal data").into()),
        }
    }
    fn sequence<'a>(
        &mut self,
        at: Site,
        kids: impl ExactSizeIterator<Item = Site<'a>>,
        types: &[Shape],
        depth: usize,
    ) -> Walk<Option<Checked<'s>>> {
        self.length(kids.len(), at)?;
        if kids.len() != types.len() {
            return Err(at.error("wrong positional arity").into());
        }
        self.sequence_items(at, kids.zip(types), depth)
    }
    fn sequence_items<'a, 't>(
        &mut self,
        at: Site,
        items: impl ExactSizeIterator<Item = (Site<'a>, &'t Shape)>,
        depth: usize,
    ) -> Walk<Option<Checked<'s>>> {
        let mut index = Index::leaf(Role::Value, at.span());
        index.children = self.children(at, items.len())?;
        let mut out = storage(items.len())?;
        let mut valid = true;
        for (kid, ty) in items {
            if let Some((value, child)) = self.check(kid, ty, depth + 1)? {
                out.push(value);
                index.children.push(child);
            } else {
                valid = false;
            }
        }
        Ok(valid.then_some((Decoded::Members(Members::Positional(out)), index)))
    }

    fn record<'a>(
        &mut self,
        at: Site,
        kids: impl ExactSizeIterator<Item = Site<'a>>,
        fields: &'s [Field],
        depth: usize,
    ) -> Walk<Option<Checked<'s>>> {
        if depth > self.limits.depth {
            return Err(error(ErrorKind::Limit("depth"), at.span()).into());
        }
        self.length(kids.len().max(fields.len()), at)?;
        (self.collector.pay)(fields.len() as u64 * 128 + kids.len() as u64 * 48)?;
        let mut slots = storage(fields.len())?;
        slots.resize_with(fields.len(), Vec::new);
        let mut unknown = Unknowns::default();
        let mut unlabelled = Vec::new();
        let mut valid = true;
        for arg in kids {
            if arg.kind() != NodeKind::LabelledArgument {
                unlabelled.try_reserve(1).map_err(|_| host_memory())?;
                unlabelled.push(arg.span());
                valid = false;
                continue;
            }
            let label = arg.token().unwrap();
            let mut found = None;
            for (i, field) in fields.iter().enumerate() {
                spend(
                    &mut self.limits.comparison_bytes,
                    1 + label.len().min(field.name.len()),
                    "key comparisons",
                    arg,
                )?;
                if label == field.name {
                    found = Some(i);
                    break;
                }
            }
            if let Some(i) = found {
                slots[i].try_reserve(1).map_err(|_| host_memory())?;
                slots[i].push(arg);
            } else {
                valid = false;
                unknown.insert(
                    arg,
                    self.collector.remaining(),
                    &mut self.limits.comparison_bytes,
                    self.collector.pay,
                )?;
            }
        }
        unknown.emit(self.collector, fields, &mut self.limits.comparison_bytes)?;
        for span in unlabelled {
            self.collector.emit(
                "data.field",
                "expected a labelled field",
                Origin {
                    role: Role::Value,
                    span,
                },
                None,
            )?;
        }
        let mut values = storage(fields.len())?;
        let mut index = Index::leaf(Role::Value, at.span());
        index.record = true;
        index.children = self.children(at, fields.len())?;
        for (field, args) in fields.iter().zip(slots) {
            self.collector
                .path
                .try_reserve(1)
                .map_err(|_| host_memory())?;
            self.collector.path.push(&field.name);
            let child = if let Some((arg, repeats)) = args.split_first() {
                let key = label_origin(*arg);
                for repeat in repeats {
                    self.collector.emit(
                        "data.duplicate_field",
                        "duplicate field",
                        label_origin(*repeat),
                        Some(key),
                    )?;
                    valid = false;
                }
                self.check(arg.kids().next().unwrap(), &field.shape, depth + 1)?
                    .map(|(value, mut child)| {
                        child.key = Some(key);
                        (value, child)
                    })
            } else {
                let anchor = at.span().end - 1;
                let span = Span {
                    start: anchor,
                    end: anchor,
                };
                match (&field.shape, &field.default) {
                    (Shape::Option(_), _) => {
                        spend(&mut self.collector.decoded_bytes, 4, "decoded bytes", at)?;
                        Some((
                            Decoded::Case("None", Members::Positional(Vec::new())),
                            Index::leaf(Role::Omitted, span),
                        ))
                    }
                    (Shape::Scalar(s), Some(default)) => {
                        let size = match s {
                            Scalar::String => default.as_str().unwrap().len(),
                            Scalar::Bytes => default.as_array().unwrap().len(),
                            Scalar::Bool | Scalar::U8 | Scalar::I8 => 1,
                            Scalar::U16 | Scalar::I16 => 2,
                            Scalar::U32 | Scalar::I32 | Scalar::Char | Scalar::F32 => 4,
                            _ => 8,
                        };
                        spend(&mut self.collector.decoded_bytes, size, "decoded bytes", at)?;
                        Some((
                            Decoded::Default(default),
                            Index::leaf(Role::DeclaredDefault, span),
                        ))
                    }
                    _ => {
                        self.collector.emit(
                            "data.missing_field",
                            "missing required field",
                            Origin {
                                role: Role::Omitted,
                                span,
                            },
                            None,
                        )?;
                        None
                    }
                }
            };
            self.collector.path.pop();
            if let Some((value, mut child)) = child {
                child.field = Some(&field.name);
                values.push((field.name.as_str(), value));
                index.children.push(child);
            } else {
                valid = false;
            }
        }
        Ok(valid.then_some((Decoded::Members(Members::Labelled(values)), index)))
    }

    fn map(&mut self, at: Site, shape: &Shape, depth: usize) -> Walk<Option<Checked<'s>>> {
        self.length(at.kids().len(), at)?;
        let mut trie = storage(1)?;
        trie.push(Trie::default());
        let mut pairs = storage(at.kids().len())?;
        let mut index = Index::leaf(Role::Value, at.span());
        index.map = true;
        index.children = self.children(at, at.kids().len())?;
        let mut valid = true;
        for pair in at.kids() {
            if pair.kind() != NodeKind::Tuple || pair.kids().len() != 2 {
                self.collector.emit(
                    "data.map_pair",
                    "expected a string-key pair",
                    Origin {
                        role: Role::Value,
                        span: pair.span(),
                    },
                    None,
                )?;
                valid = false;
                continue;
            }
            let mut kids = pair.kids();
            let key = kids.next().unwrap();
            let origin = Origin {
                role: Role::MapKey,
                span: key.span(),
            };
            let text = if let Some((Decoded::Scalar(Value::String(text)), len)) =
                Scalar::String.literal(key)?
            {
                spend(&mut self.collector.decoded_bytes, len, "decoded bytes", key)?;
                spend(
                    &mut self.limits.comparison_bytes,
                    len + 1,
                    "key comparisons",
                    key,
                )?;
                let mut pos = 0;
                for byte in text.bytes() {
                    let edges = &mut trie[pos].edges;
                    pos = match edges.binary_search_by_key(&byte, |&(b, _)| b) {
                        Ok(i) => edges[i].1,
                        Err(i) => {
                            edges.try_reserve(1).map_err(|_| host_memory())?;
                            let next = trie.len();
                            trie[pos].edges.insert(i, (byte, next));
                            trie.try_reserve(1).map_err(|_| host_memory())?;
                            trie.push(Trie::default());
                            next
                        }
                    };
                }
                if let Some(first) = trie[pos].first {
                    self.collector.emit(
                        "data.duplicate_key",
                        "duplicate map key",
                        origin,
                        Some(first),
                    )?;
                    valid = false;
                } else {
                    trie[pos].first = Some(origin);
                }
                Some(text)
            } else {
                self.collector
                    .emit("data.map_key", "expected string key", origin, None)?;
                valid = false;
                None
            };
            match (text, self.check(kids.next().unwrap(), shape, depth + 1)?) {
                (Some(text), Some((value, mut child))) => {
                    child.key = Some(origin);
                    index.children.push(child);
                    pairs.push((text, value));
                }
                _ => valid = false,
            }
        }
        Ok(valid.then_some((Decoded::Map(pairs), index)))
    }
}

fn label_origin(arg: Site) -> Origin {
    let start = arg.span().start;
    Origin {
        role: Role::Label,
        span: Span {
            start,
            end: start + arg.token().unwrap().len() as u32,
        },
    }
}

#[derive(Default)]
struct Unknowns<'a> {
    heap: Vec<Site<'a>>,
    overflow: bool,
}
impl<'a> Unknowns<'a> {
    fn greater(a: Site, b: Site, budget: &mut usize) -> Walk<bool> {
        let (left, right) = (a.token().unwrap(), b.token().unwrap());
        spend(
            budget,
            1 + left.len().min(right.len()),
            "key comparisons",
            a,
        )?;
        Ok((left, a.span().start) > (right, b.span().start))
    }
    fn sift(&mut self, end: usize, budget: &mut usize) -> Walk<()> {
        let mut parent = 0;
        while parent < end / 2 {
            let mut child = parent * 2 + 1;
            if child + 1 < end && Self::greater(self.heap[child + 1], self.heap[child], budget)? {
                child += 1;
            }
            if !Self::greater(self.heap[child], self.heap[parent], budget)? {
                break;
            }
            self.heap.swap(parent, child);
            parent = child;
        }
        Ok(())
    }
    fn insert(
        &mut self,
        arg: Site<'a>,
        cap: usize,
        budget: &mut usize,
        pay: &mut Pay<'_>,
    ) -> Walk<()> {
        if cap == 0 {
            return Err(Stop::Full);
        }
        if self.heap.len() == cap {
            self.overflow = true;
            if Self::greater(self.heap[0], arg, budget)? {
                self.heap[0] = arg;
                self.sift(cap, budget)?;
            }
        } else {
            pay(64)?;
            self.heap.try_reserve(1).map_err(|_| host_memory())?;
            let mut child = self.heap.len();
            self.heap.push(arg);
            while child > 0 {
                let parent = (child - 1) / 2;
                if !Self::greater(self.heap[child], self.heap[parent], budget)? {
                    break;
                }
                self.heap.swap(parent, child);
                child = parent;
            }
        }
        Ok(())
    }
    fn emit(mut self, collector: &mut Collector, fields: &[Field], budget: &mut usize) -> Walk<()> {
        for end in (1..self.heap.len()).rev() {
            self.heap.swap(0, end);
            self.sift(end, budget)?;
        }
        for arg in self.heap {
            collector.emit(
                "data.unknown_field",
                "unknown field",
                label_origin(arg),
                None,
            )?;
            if let Some(issue) = collector.issues.last_mut() {
                issue.hint = crate::report::unknown_field_hint(arg.token().unwrap_or(""), fields);
            }
        }
        if self.overflow {
            Err(Stop::Full)
        } else {
            Ok(())
        }
    }
}
#[derive(Default)]
struct Trie {
    edges: Vec<(u8, usize)>,
    first: Option<Origin>,
}
fn constructor(at: Site<'_>) -> Result<(&str, impl ExactSizeIterator<Item = Site<'_>>), ReadFault> {
    let mut args = at.kids();
    let head = match at.kind() {
        NodeKind::Call => args.next().unwrap(),
        NodeKind::Path => at,
        _ => return Err(at.error("expected constructor")),
    };
    if head.kind() != NodeKind::Path || head.words().count() != 1 {
        return Err(head.error("expected unqualified constructor"));
    }
    Ok((head.token().unwrap(), args))
}

fn tag<'s>(name: &'s str, fields: Decoded<'s>) -> Decoded<'s> {
    let Decoded::Members(fields) = fields else {
        unreachable!()
    };
    Decoded::Case(name, fields)
}
fn copy_name(name: &str) -> Result<String, ReadFault> {
    let mut out = String::new();
    out.try_reserve_exact(name.len())
        .map_err(|_| host_memory())?;
    out.push_str(name);
    Ok(out)
}
