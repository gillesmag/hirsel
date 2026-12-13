//! Decode the admitted Projection directly from its layout and borrowed evaluator memory.
//! No display, JSON, or guest-provided length controls an unbounded allocation.
use super::{Fact, Kind, Protocol};
use hirsel_core_eval::PureStop;
use hirsel_core_eval::eval_host::{EvalHost, EvalHostCall, EvalHostResult};
use hirsel_core_ids::DefPath;
use hirsel_core_layout::{
    Scalar, case_of,
    show::{Memory, Node, Show},
};
use serde::{
    Deserialize,
    de::value::{Error, StrDeserializer},
};

#[derive(Clone, Copy, Deserialize)]
pub(super) enum Decision {
    Ship,
    Absent,
    External,
    Session,
    Contract,
    Foreground,
    Provider,
    DeveloperTool,
    Attached,
    Ready,
    Hosted,
    Recipe,
    OptionalRecipe,
    Configuration,
    Route,
}

pub(super) struct Projection {
    pub key: String,
    pub rows: Vec<(Fact, usize)>,
    pub selected: Vec<String>,
    pub choices: Vec<(usize, Decision)>,
    pub error: String,
    pub first: usize,
    pub second: usize,
}

#[derive(Clone, Copy)]
struct Value<'a> {
    layout: &'a Show,
    mem: &'a dyn Memory,
    id: u32,
    at: u64,
}

impl<'a> Value<'a> {
    fn node(self) -> &'a Node {
        &self.layout.nodes[self.id as usize]
    }
    fn word(self, offset: u64, size: usize) -> u64 {
        let mut bytes = [0; 8];
        self.mem.read(self.at + offset, &mut bytes[..size]);
        u64::from_le_bytes(bytes)
    }
    fn field(self, name: &str) -> Option<Self> {
        let Node::Record { parts, .. } = self.node() else {
            return None;
        };
        let p = parts.iter().find(|p| p.label.as_deref() == Some(name))?;
        Some(Self {
            id: p.node,
            at: self.at + p.offset,
            ..self
        })
    }
    fn number(self, name: &str) -> Option<u64> {
        let v = self.field(name)?;
        matches!(v.node(), Node::Scalar(Scalar::U64)).then(|| v.word(0, 8))
    }
    fn index(self, name: &str) -> Option<usize> {
        self.number(name)?.try_into().ok()
    }
    fn string(self) -> Option<String> {
        if !matches!(self.node(), Node::Str) {
            return None;
        }
        let len = usize::try_from(self.word(8, 8)).ok()?;
        if len > 65536 {
            return None;
        }
        let mut bytes = vec![0; len];
        if len != 0 {
            self.mem.read(self.word(0, 8), &mut bytes);
        }
        String::from_utf8(bytes).ok()
    }
    fn text(self, name: &str) -> Option<String> {
        self.field(name)?.string()
    }
    fn variant<T: for<'de> Deserialize<'de>>(self, name: &str) -> Option<T> {
        let v = self.field(name)?;
        let Node::Variant { tag, cases } = v.node() else {
            return None;
        };
        let i = tag
            .as_ref()
            .map_or(0, |t| case_of(t, v.word(t.offset, t.width as usize)));
        let name = &cases.get(i as usize)?.name;
        T::deserialize(StrDeserializer::<Error>::new(name)).ok()
    }
    fn list<T>(self, name: &str, read: impl Fn(Self) -> Option<T>) -> Option<Vec<T>> {
        let v = self.field(name)?;
        let Node::List { element, stride } = v.node() else {
            return None;
        };
        let data = v.word(0, 8);
        let len = v.word(8, 8);
        if len > 16384 {
            return None;
        }
        (0..len)
            .map(|i| {
                read(Self {
                    id: *element,
                    at: data + i * stride,
                    ..self
                })
            })
            .collect()
    }
    fn row(self) -> Option<(Fact, usize)> {
        let required = self.field("required")?;
        if !matches!(required.node(), Node::Scalar(Scalar::Bool)) {
            return None;
        }
        Some((
            Fact {
                address: self.text("address")?,
                room: self.variant("room")?,
                program: self.field("program")?.word(0, 1) != 0,
                fork: self.field("fork")?.word(0, 1) != 0,
                kind: self.variant::<Kind>("kind")?,
                key: self.text("key")?,
                package: self.text("package")?,
                slot: self.text("slot")?,
                value: self.text("value")?,
                peer: self.text("peer")?,
                selector: self.text("selector")?,
                protocol: self.variant::<Protocol>("protocol")?,
                required: required.word(0, 1) != 0,
                amount: self.number("amount")?,
                memory: self.number("memory")?,
                publications: self.number("publications")?,
            },
            self.index("origin")?,
        ))
    }
    fn projection(self) -> Option<Projection> {
        Some(Projection {
            key: self.text("key")?,
            rows: self.list("rows", Self::row)?,
            selected: self.list("selected", Self::string)?,
            choices: self.list("choices", |v| {
                Some((v.index("index")?, v.variant("decision")?))
            })?,
            error: self.text("error")?,
            first: self.index("first")?,
            second: self.index("second")?,
        })
    }
}

pub(super) struct Sink {
    pub def: DefPath,
    pub result: Option<Projection>,
}

impl EvalHost for Sink {
    fn handles(&self, def: &DefPath) -> bool {
        self.def == *def
    }
    fn call(&mut self, call: &EvalHostCall<'_>) -> Result<(EvalHostResult, u64), PureStop> {
        if *call.def != self.def || self.result.is_some() {
            return Err(PureStop::WorldOperation);
        }
        let (layout, base, mem) = call.show_arg(0);
        let v = Value {
            layout: &layout,
            mem: &mem,
            id: layout.root,
            at: base + layout.offset,
        };
        self.result = Some(v.projection().ok_or(PureStop::WorldOperation)?);
        Ok((EvalHostResult::Unit, 0))
    }
}
