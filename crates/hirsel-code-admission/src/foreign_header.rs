//! FFI-3's C declaration and ABI text, derived from the checked headers.
use hirsel_core_ids::{DefPath, ForeignThread};
use hirsel_core_ir::{Loan, Module, Param, PlaceTy, Signature};
use hirsel_core_layout::{Body, Carried, FieldTy, Repr, Scalar, Ty};

#[derive(Clone, Copy)]
pub enum Argument<'a> {
    Scalar(Scalar),
    List { element: Scalar, mutable: bool },
    Handle { kind: &'a str, release: bool },
    Dir,
}

#[derive(Clone, Copy)]
pub enum Return<'a> {
    Unit,
    Scalar(Scalar),
    New(&'a str),
}

/// A PROG-9 header as carried by a foreign leaf. Admission and codegen must
/// interpret the same header the archive's ABI text was checked against.
pub struct Abi<'a> {
    pub interface: &'a str,
    pub waits: bool,
    arguments: &'a str,
    pub result: Return<'a>,
}

impl<'a> Abi<'a> {
    pub fn parse(header: &'a str) -> Option<Self> {
        let (parameters, tail) = header.strip_prefix('(')?.split_once(')')?;
        let (waits, tail) = tail
            .strip_prefix("waits")
            .map_or((false, tail), |t| (true, t));
        let result = tail.strip_prefix("->")?;
        let (interface, arguments) = match parameters.split_once(',') {
            Some((_, "")) => return None,
            Some(parts) => parts,
            None => (parameters, ""),
        };
        let interface = definition_path(
            interface
                .strip_prefix("core@1/core/Foreign[")?
                .strip_suffix(']')?,
        )?;
        let result = match result {
            "()" => Return::Unit,
            scalar if ffi_scalar(scalar).is_some() => Return::Scalar(ffi_scalar(scalar)?),
            result => Return::New(handle_kind(
                result
                    .strip_prefix("core@1/core/Option[")?
                    .strip_suffix(']')?,
            )?),
        };
        let mut releases = 0;
        let mut count = 0;
        if !arguments.is_empty() {
            for argument in arguments.split(',') {
                releases += usize::from(matches!(
                    argument_kind(argument)?,
                    Argument::Handle { release: true, .. }
                ));
                count += 1;
            }
        }
        if releases != 0 && (count != 1 || matches!(result, Return::New(_))) {
            return None;
        }
        Some(Self {
            interface,
            waits,
            arguments,
            result,
        })
    }

    pub fn arguments(&self) -> impl Iterator<Item = Argument<'a>> {
        self.arguments
            .split_terminator(',')
            .map(|arg| argument_kind(arg).unwrap())
    }

    pub fn line(&self, symbol: &str, thread: ForeignThread) -> String {
        let mode = match thread {
            ForeignThread::Any => {
                if self.waits {
                    "waits"
                } else {
                    "stack"
                }
            }
            ForeignThread::Own => "own",
            ForeignThread::Initial => "initial",
        };
        self.format_line(symbol, mode)
    }

    /// FFI-11's line for a contained module: the native line with MODE `contained`.
    pub fn contained_line(&self, symbol: &str) -> String {
        self.format_line(symbol, "contained")
    }

    fn format_line(&self, symbol: &str, mode: &str) -> String {
        let args: Vec<_> = self
            .arguments()
            .map(|arg| match arg {
                Argument::Scalar(s) => s.name().to_owned(),
                Argument::List {
                    element,
                    mutable: false,
                } => format!("list {}", element.name()),
                Argument::List {
                    element,
                    mutable: true,
                } => format!("mut list {}", element.name()),
                Argument::Dir => "dir".into(),
                Argument::Handle { kind, release } => {
                    let mode = if release { "take" } else { "handle" };
                    format!("{mode} {kind}")
                }
            })
            .collect();
        let result = match self.result {
            Return::Unit => "()".into(),
            Return::Scalar(s) => s.name().to_owned(),
            Return::New(kind) => format!("new {kind}"),
        };
        format!("{symbol} {mode} ({}) -> {result}", args.join(", "))
    }

    /// FFI-12's Wasm core type of a contained function.
    pub fn matches_slot(&self, slot: &Signature, module: &Module) -> bool {
        let Some((&Param::Value(Ty::Scalar(Scalar::U64)), params)) = slot.params.split_first()
        else {
            return false;
        };
        if slot.never || params.len() != self.arguments().count() {
            return false;
        }
        if !params.iter().zip(self.arguments()).all(|(&param, arg)| match arg {
            Argument::Scalar(s) => param == Param::Value(Ty::Scalar(s)),
            Argument::Handle { .. } | Argument::Dir => param == Param::Value(Ty::Scalar(Scalar::U64)),
            Argument::List { element, mutable } => {
                let Param::Address { place: PlaceTy::Declared(ty), loan } = param else {
                    return false;
                };
                let shape = &module.types[ty.index()];
                let items = |ty: &FieldTy| {
                    matches!(ty, FieldTy::Seq(item) if **item == FieldTy::Scalar(element))
                };
                loan == (if mutable { Loan::Mut } else { Loan::View })
                    && shape
                        .name
                        .strip_prefix("core@1/core/List[")
                        .and_then(|rest| rest.strip_suffix(']'))
                        == Some(element.name())
                    && shape.carried == Carried::Address
                    && shape.repr == Repr::Own
                    && matches!(&shape.body, Body::Record(fields) if matches!(fields.as_slice(), [field] if items(&field.ty)))
                    && shape.held.as_ref().is_some_and(items)
                    && shape.finalizer.is_none()
            }
        }) {
            return false;
        }
        match self.result {
            Return::Unit => slot.results.is_empty() && slot.dest.is_none(),
            Return::Scalar(s) => slot.results == [Ty::Scalar(s)] && slot.dest.is_none(),
            Return::New(kind) => slot.results.is_empty() && slot.dest.is_some_and(|ty| {
                let shape = &module.types[ty.index()];
                shape.name.strip_prefix("core@1/core/Option[")
                    .and_then(|name| name.strip_suffix(']'))
                    .and_then(handle_kind)
                    .is_some_and(|row| names_kind(row, kind))
                    && shape.carried == Carried::Address
                    && shape.repr == Repr::Own
                    && shape.finalizer.is_none()
                    && matches!(&shape.body, Body::Variant(cases) if matches!(cases.as_slice(),
                        [none, some] if none.name == "None" && none.fields.is_empty()
                            && some.name == "Some"
                            && matches!(some.fields.as_slice(), [field] if matches!(field.ty,
                                FieldTy::Inline(row) if hirsel_core_layout::foreign_kind(&module.types[row.index()]).is_some_and(|row| names_kind(row, kind))))))
            }),
        }
    }
}

fn argument_kind(text: &str) -> Option<Argument<'_>> {
    if text == "core@1/core/Dir" {
        return Some(Argument::Dir);
    }
    if let Some(element) = text
        .strip_prefix("core@1/core/List[")
        .and_then(|rest| rest.strip_suffix(']'))
        .and_then(ffi_scalar)
    {
        return Some(Argument::List {
            element,
            mutable: false,
        });
    }
    if let Some(element) = text
        .strip_prefix("mut core@1/core/List[")
        .and_then(|rest| rest.strip_suffix(']'))
        .and_then(ffi_scalar)
    {
        return Some(Argument::List {
            element,
            mutable: true,
        });
    }
    if let Some(scalar) = ffi_scalar(text) {
        return Some(Argument::Scalar(scalar));
    }
    let (value, release) = text
        .strip_prefix("take ")
        .map_or((text, false), |value| (value, true));
    Some(Argument::Handle {
        kind: handle_kind(value)?,
        release,
    })
}

fn ffi_scalar(text: &str) -> Option<Scalar> {
    Scalar::from_name(text).filter(|s| !matches!(s, Scalar::Bool | Scalar::Char))
}

/// Whether a layout row's kind, spelled as `Display` writes a path, is the header's kind,
/// spelled as PROG-9's identity text.
fn names_kind(row: &str, kind: &str) -> bool {
    DefPath::from_full(row).is_some_and(|path| path.definition_identity() == kind)
}

fn handle_kind(text: &str) -> Option<&str> {
    definition_path(
        text.strip_prefix("core@1/foreign/Ptr[")?
            .strip_suffix(']')?,
    )
}

fn definition_path(text: &str) -> Option<&str> {
    (text
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_@/%.-".contains(&b))
        && DefPath::from_full(text).is_some())
    .then_some(text)
}

/// What `inspect` prints for a foreign module: its C header, or the ABI text
/// a contained module's build adds as its `hirsel_abi` section (FFI-10).
pub fn c_scalar(scalar: Scalar) -> &'static str {
    match scalar {
        Scalar::I8 => "int8_t",
        Scalar::I16 => "int16_t",
        Scalar::I32 => "int32_t",
        Scalar::I64 => "int64_t",
        Scalar::U8 => "uint8_t",
        Scalar::U16 => "uint16_t",
        Scalar::U32 => "uint32_t",
        Scalar::U64 => "uint64_t",
        Scalar::F32 => "float",
        Scalar::F64 => "double",
        Scalar::Bool | Scalar::Char => unreachable!("not FFI-5 scalars"),
    }
}
