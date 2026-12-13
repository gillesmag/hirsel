//! A3 native differential generator (Cranelift `cranelift-fuzzgen` pattern).
//!
//! Bug class: a native backend disagrees with the in-process evaluator on a
//! program no fixture author wrote: checked integer arithmetic and its
//! overflow and division edges, float words, record, tuple and enum values
//! packed across calls, resource drop order with failing finalizers, and the
//! failure edges of `core/front/cases/body/failure-sites.hirsel` (a checked op,
//! bounds, `fail` raised directly and through a call, a generic instance,
//! `option.unwrap`, a finalizer, and a body failure plus a finalizer failure),
//! a `bound steps` account that runs out between step-free calls and the
//! checked operations among them, and recursion that ends in `Stack`.
//!
//! A seed names one source program. Every program the generator writes must
//! check without refusal and lower to a module that passes `wf::module`; one
//! that does not is a generator bug. Entries take and return scalars only, so
//! aggregates cross calls between generated functions, never the C boundary.
//! The oracle is the evaluator on the same module, never a stored expectation.
//! Shapes whose answer follows from their own parameters also carry an
//! [`Expected`] outcome derived before lowering, so a translation error every
//! engine shares still disagrees with the generator.

use hirsel_core_eval::Outcome;

/// The seeds every PR smoke run executes. Seed `k` below
/// [`Shape::ALL`]`.len()` leads with shape `k`, so this set reproduces every
/// failure-sites shape before random shapes follow.
pub const SMOKE_SEEDS: std::ops::Range<u64> = 0..24;

/// One generated program and the runs that exercise it.
pub struct Program {
    pub seed: u64,
    pub source: String,
    /// Each run's entry and its arguments as `eval::scalar` text at the
    /// entry's parameter types.
    pub runs: Vec<(String, Vec<String>)>,
    /// Runs that need a task stack: recursion that ends in `Stack` and its
    /// shallow calls. A runner without a task stack skips them.
    pub stack_runs: Vec<(String, Vec<String>)>,
    /// Outcomes known from the generator's parameters alone, by index into
    /// `runs`, which every engine must report.
    pub expected: Vec<(usize, Expected)>,
}

/// A run's outcome as the source program defines it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Expected {
    /// The entry returns this one word.
    Returns(u64),
    /// The run fails with this primary cause.
    Fails(&'static str),
}

/// splitmix64, shared with the A4 ownership shape generator.
pub(crate) struct Rng(pub(crate) u64);
impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    pub(crate) fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    pub(crate) fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len() as u64) as usize]
    }
    pub(crate) fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Int {
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
}
impl Int {
    const ALL: [Self; 8] = [
        Self::U8,
        Self::U16,
        Self::U32,
        Self::U64,
        Self::I8,
        Self::I16,
        Self::I32,
        Self::I64,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
        }
    }
    fn bits(self) -> u32 {
        match self {
            Self::U8 | Self::I8 => 8,
            Self::U16 | Self::I16 => 16,
            Self::U32 | Self::I32 => 32,
            Self::U64 | Self::I64 => 64,
        }
    }
    fn signed(self) -> bool {
        matches!(self, Self::I8 | Self::I16 | Self::I32 | Self::I64)
    }
    fn range(self) -> (i128, i128) {
        let bits = self.bits();
        if self.signed() {
            (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
        } else {
            (0, (1i128 << bits) - 1)
        }
    }
    /// A run argument biased to the edges checked arithmetic fails on.
    fn argument(self, rng: &mut Rng) -> String {
        let (lo, hi) = self.range();
        let value = match rng.below(9) {
            0 => 0,
            1 => 1,
            2 => hi,
            3 => hi - 1,
            4 => lo,
            5 if self.signed() => -1,
            6 => rng.below(16) as i128,
            7 => hi / 2 + rng.below(3) as i128 - 1,
            _ => lo + (u128::from(rng.next()) % (hi - lo + 1) as u128) as i128,
        };
        value.to_string()
    }
    /// A small nonzero literal of this type. A zero divisor or an
    /// all-literal operation would be the checker's to refuse, not a run's.
    fn literal(self, rng: &mut Rng) -> String {
        format!("{}{}", 1 + rng.below(9), self.name())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Field {
    Int(Int),
    F32,
    F64,
    Bool,
}
impl Field {
    fn any(rng: &mut Rng) -> Self {
        match rng.below(10) {
            0 => Self::F32,
            1 => Self::F64,
            2 => Self::Bool,
            _ => Self::Int(*rng.pick(&Int::ALL)),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Int(t) => t.name(),
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::Bool => "bool",
        }
    }
    fn argument(self, rng: &mut Rng) -> String {
        match self {
            Self::Int(t) => t.argument(rng),
            Self::F32 => format!("{:#x}", float_word(rng, false)),
            Self::F64 => format!("{:#x}", float_word(rng, true)),
            Self::Bool => rng.pick(&["true", "false"]).to_string(),
        }
    }
    fn literal(self, rng: &mut Rng) -> String {
        match self {
            Self::Int(t) => t.literal(rng),
            Self::F32 | Self::F64 => format!("{}.5", rng.below(8)),
            Self::Bool => "true".into(),
        }
    }
    /// `x` changed in a way that can fail: checked addition for an integer.
    fn bump(self, x: &str, rng: &mut Rng) -> String {
        match self {
            Self::Int(t) => format!("{x} + {}", t.literal(rng)),
            Self::F32 | Self::F64 => format!("{x} * 2.0"),
            Self::Bool => format!("!{x}"),
        }
    }
}

/// Float words that reach NaN payloads, signed zeros, infinities, subnormals
/// and ordinary values.
fn float_word(rng: &mut Rng, wide: bool) -> u64 {
    let special: [u64; 8] = if wide {
        [
            0,
            0x8000_0000_0000_0000,
            0x7ff0_0000_0000_0000,
            0xfff0_0000_0000_0000,
            0x7ff8_0000_0000_0001,
            0x0000_0000_0000_0001,
            0x3ff0_0000_0000_0000,
            0x4059_0000_0000_0000,
        ]
    } else {
        [
            0,
            0x8000_0000,
            0x7f80_0000,
            0xff80_0000,
            0x7fc0_0001,
            0x0000_0001,
            0x3f80_0000,
            0x42c8_0000,
        ]
    };
    if rng.chance(50) {
        *rng.pick(&special)
    } else if wide {
        // An exponent near 1.0 keeps most arithmetic finite.
        (0x3f8u64 + rng.below(0x10)) << 52 | rng.next() >> 12
    } else {
        (0x78u64 + rng.below(0x10)) << 23 | (rng.next() >> 41)
    }
}

/// The shapes a program is made of.
#[derive(Clone, Copy, Debug)]
pub enum Shape {
    /// `add`: a checked op at the edge of its type.
    Checked,
    /// `at`: an index past an array's end.
    Bounds,
    /// `raise`: `fail` with a String message.
    Raise,
    /// `relay`: the same failure through a call.
    Relay,
    /// `twice`: a checked op inside generic instances.
    Generic,
    /// `first`: `option.unwrap` of `None`.
    Unwrap,
    /// `finalize`: a finalizer that fails on the drop edge.
    Finalize,
    /// `both`: a body failure, then a finalizer failure during cleanup.
    Both,
    /// An expression tree of mixed checked and wrapping integer operations.
    Arithmetic,
    /// Checked narrowing and wrapping truncation between widths.
    Widths,
    /// Float arithmetic observed as words, and checked float-to-int.
    Float,
    /// A record built in one call, changed in another and read in a third.
    Record,
    /// A tuple returned and destructured across calls.
    Tuple,
    /// An enum chosen in one call and matched in another.
    Enum,
    /// Nested resources dropped in reverse order, some finalizers failing.
    Drops,
    /// Step-free calls and checked operations inside `bound steps k`, with
    /// `k` swept across the body's charges: every charge where the account
    /// can run out, before and after a failure.
    Budget,
    /// Self, mutual, bounded and resource-holding recursion with 4 KiB
    /// frames: shallow calls return, a deep one fails with `Stack`.
    Recursion,
}
impl Shape {
    pub const ALL: [Self; 17] = [
        Self::Checked,
        Self::Bounds,
        Self::Raise,
        Self::Relay,
        Self::Generic,
        Self::Unwrap,
        Self::Finalize,
        Self::Both,
        Self::Arithmetic,
        Self::Widths,
        Self::Float,
        Self::Record,
        Self::Tuple,
        Self::Enum,
        Self::Drops,
        Self::Budget,
        Self::Recursion,
    ];
}

/// Shapes per program. Several shapes share one lowering and one link.
const SHAPES: usize = 6;
/// Runs per entry.
const RUNS: usize = 3;

struct Writer {
    rng: Rng,
    source: String,
    runs: Vec<(String, Vec<String>)>,
    stack_runs: Vec<(String, Vec<String>)>,
    expected: Vec<(usize, Expected)>,
    next: usize,
}

impl Writer {
    fn fresh(&mut self) -> usize {
        self.next += 1;
        self.next
    }
    /// An entry with `params`, each run drawing fresh arguments.
    fn entry(&mut self, name: &str, params: &[Field]) {
        for _ in 0..RUNS {
            let args = params.iter().map(|p| p.argument(&mut self.rng)).collect();
            self.runs.push((name.to_owned(), args));
        }
    }
    fn line(&mut self, text: impl AsRef<str>) {
        self.source.push_str(text.as_ref());
        self.source.push('\n');
    }

    fn shape(&mut self, shape: Shape) {
        let n = self.fresh();
        match shape {
            Shape::Checked => {
                let t = *self.rng.pick(&Int::ALL);
                let op = *self.rng.pick(&["+", "-", "*"]);
                let lit = format!("{}{}", 1 + self.rng.below(3), t.name());
                self.line(format!(
                    "fn checked{n}(x: {0}) -> {0} {{\n    x {op} {lit}\n}}",
                    t.name()
                ));
                self.entry(&format!("checked{n}"), &[Field::Int(t)]);
            }
            Shape::Bounds => {
                let len = 1 + self.rng.below(4);
                let items = (0..len)
                    .map(|i| format!("{}u64", i * 3 + 1))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.line(format!(
                    "fn at{n}(i: u64) -> u64 {{\n    let xs = [{items}]\n    xs[i]\n}}"
                ));
                let name = format!("at{n}");
                for i in [len - 1, len, u64::MAX] {
                    self.runs.push((name.clone(), vec![i.to_string()]));
                }
            }
            Shape::Raise | Shape::Relay => {
                let limit = self.rng.below(4);
                let message = *self.rng.pick(&["big", "tail-message", ""]);
                self.line(format!(
                    "fn raise{n}(n: u64) -> u64 {{\n    let msg: String = \"{message}\"\n    if n > {limit} {{\n        fail(take msg)\n    }}\n    n\n}}"
                ));
                let name = if matches!(shape, Shape::Relay) {
                    self.line(format!(
                        "fn relay{n}(n: u64) -> u64 {{\n    raise{n}(n) + 1\n}}"
                    ));
                    format!("relay{n}")
                } else {
                    format!("raise{n}")
                };
                for x in [limit, limit + 1, u64::MAX] {
                    self.runs.push((name.clone(), vec![x.to_string()]));
                }
            }
            Shape::Generic => {
                let t = *self.rng.pick(&Int::ALL);
                self.line(format!(
                    "fn inc{n}[T](x: {0}, t: T) -> {0} {{\n    x + 1{0}\n}}\n\nfn twice{n}(x: {0}) -> {0} {{\n    inc{n}(1{0}, 1u8) + inc{n}(x, 2u32)\n}}",
                    t.name()
                ));
                self.entry(&format!("twice{n}"), &[Field::Int(t)]);
            }
            Shape::Unwrap => {
                let limit = self.rng.below(3);
                self.line(format!(
                    "fn first{n}(n: u64) -> u64 {{\n    let o: Option[u64] = if n > {limit} {{ Some(n) }} else {{ None }}\n    option.unwrap(take o) + n\n}}"
                ));
                let name = format!("first{n}");
                // `None` at the limit; above it, `x + x`, which overflows at
                // the top of `u64`.
                for x in [limit, limit + 1, u64::MAX] {
                    let expected = if x <= limit {
                        Expected::Fails("Unwrap")
                    } else {
                        x.checked_add(x)
                            .map_or(Expected::Fails("Overflow"), Expected::Returns)
                    };
                    self.expected.push((self.runs.len(), expected));
                    self.runs.push((name.clone(), vec![x.to_string()]));
                }
            }
            Shape::Finalize => {
                let id = self.fresh();
                self.line(format!(
                    "fn finalize{n}(d: u64) -> u64 {{\n    match R(id: {id}, d: d) {{\n        Ok(_r) => 1,\n        Error(_) => 0,\n    }}\n}}"
                ));
                let name = format!("finalize{n}");
                for d in ["0", "1", "200"] {
                    self.runs.push((name.clone(), vec![d.into()]));
                }
            }
            Shape::Both => {
                let id = self.fresh();
                self.line(format!(
                    "fn both{n}(d: u64) -> u64 {{\n    match R(id: {id}, d: d) {{\n        Ok(r) => r.d - 1,\n        Error(_) => 0,\n    }}\n}}"
                ));
                let name = format!("both{n}");
                for d in ["0", "1", "7"] {
                    self.runs.push((name.clone(), vec![d.into()]));
                }
            }
            Shape::Arithmetic => {
                let t = *self.rng.pick(&Int::ALL);
                let body = self.expression(t, 3);
                self.line(format!(
                    "fn arith{n}(a: {0}, b: {0}, c: {0}) -> {0} {{\n    {body}\n}}",
                    t.name()
                ));
                let p = Field::Int(t);
                self.entry(&format!("arith{n}"), &[p, p, p]);
            }
            Shape::Widths => {
                let from = *self.rng.pick(&Int::ALL);
                let mut to = *self.rng.pick(&Int::ALL);
                while to == from {
                    to = *self.rng.pick(&Int::ALL);
                }
                // `widen` is exact; `narrow` checks; `truncate` drops high bits.
                let op = if from.signed() == to.signed() && from.bits() < to.bits() {
                    "widen"
                } else if from.bits() >= to.bits() && self.rng.chance(50) {
                    "truncate"
                } else {
                    "narrow"
                };
                self.line(format!(
                    "fn width{n}(x: {0}, y: {1}) -> {1} {{\n    let z: {1} = int.{op}(x)\n    z + y\n}}",
                    from.name(),
                    to.name()
                ));
                self.entry(&format!("width{n}"), &[Field::Int(from), Field::Int(to)]);
            }
            Shape::Float => {
                let wide = self.rng.chance(50);
                let (t, bits) = if wide {
                    (Field::F64, "64")
                } else {
                    (Field::F32, "32")
                };
                let body = self.float_expression(2);
                let int = *self.rng.pick(&Int::ALL);
                self.line(format!(
                    "fn float{n}(a: {0}, b: {0}) -> u{bits} {{\n    float.to_bits{bits}({body})\n}}\n\nfn to_int{n}(a: {0}) -> {1} {{\n    let r: Result[{1}, FloatError] = float.to_int(a)\n    match r {{\n        Ok(v) => v,\n        Error(NaN) => 3{1},\n        Error(OutOfRange) => 5{1},\n    }}\n}}",
                    t.name(),
                    int.name()
                ));
                self.entry(&format!("float{n}"), &[t, t]);
                self.entry(&format!("to_int{n}"), &[t]);
            }
            Shape::Record => {
                let fields: Vec<Field> = (0..1 + self.rng.below(5))
                    .map(|_| Field::any(&mut self.rng))
                    .collect();
                let decl = fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| format!("    f{i}: {},", f.name()))
                    .collect::<Vec<_>>()
                    .join("\n");
                let params = fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| format!("a{i}: {}", f.name()))
                    .collect::<Vec<_>>()
                    .join(", ");
                let build = |prefix: &str| {
                    (0..fields.len())
                        .map(|i| format!("f{i}: {prefix}{i}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let changed = self.rng.below(fields.len() as u64) as usize;
                let rebuilt = fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        let x = format!("p.f{i}");
                        if i == changed {
                            format!("f{i}: {}", f.bump(&x, &mut self.rng))
                        } else {
                            format!("f{i}: {x}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let args = (0..fields.len())
                    .map(|i| format!("a{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.line(format!(
                    "type P{n} {{\n{decl}\n}}\n\nfn make{n}({params}) -> P{n} {{\n    P{n}({})\n}}\n\nfn change{n}(p: P{n}) -> P{n} {{\n    P{n}({rebuilt})\n}}",
                    build("a")
                ));
                for (i, f) in fields.iter().enumerate() {
                    self.line(format!(
                        "fn record{n}_{i}({params}) -> {} {{\n    let p = change{n}(make{n}({args}))\n    p.f{i}\n}}",
                        f.name()
                    ));
                    self.entry(&format!("record{n}_{i}"), &fields);
                }
            }
            Shape::Tuple => {
                let fields: Vec<Field> = (0..2 + self.rng.below(3))
                    .map(|_| Field::any(&mut self.rng))
                    .collect();
                // The callee returns its parameters rotated by one.
                let k = fields.len();
                let params = fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| format!("a{i}: {}", f.name()))
                    .collect::<Vec<_>>()
                    .join(", ");
                let order: Vec<usize> = (0..k).map(|i| (i + 1) % k).collect();
                let result = order
                    .iter()
                    .map(|&i| fields[i].name())
                    .collect::<Vec<_>>()
                    .join(", ");
                let value = order
                    .iter()
                    .map(|&i| format!("a{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let args = (0..k)
                    .map(|i| format!("a{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let names = (0..k)
                    .map(|i| format!("x{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.line(format!(
                    "fn rotate{n}({params}) -> ({result}) {{\n    ({value})\n}}"
                ));
                for i in 0..k {
                    self.line(format!(
                        "fn tuple{n}_{i}({params}) -> {} {{\n    let ({names}) = rotate{n}({args})\n    x{i}\n}}",
                        fields[order[i]].name()
                    ));
                    self.entry(&format!("tuple{n}_{i}"), &fields);
                }
            }
            Shape::Enum => {
                let a: Vec<Field> = (0..1 + self.rng.below(3))
                    .map(|_| Field::any(&mut self.rng))
                    .collect();
                let b = Field::any(&mut self.rng);
                let mut params = vec![Field::Int(Int::U8)];
                params.extend(&a);
                params.push(b);
                let list =
                    |fs: &[Field]| fs.iter().map(|f| f.name()).collect::<Vec<_>>().join(", ");
                let decl_params = params
                    .iter()
                    .enumerate()
                    .map(|(i, f)| format!("a{i}: {}", f.name()))
                    .collect::<Vec<_>>()
                    .join(", ");
                let a_args = (1..=a.len())
                    .map(|i| format!("a{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let b_arg = format!("a{}", a.len() + 1);
                let all_args = (0..params.len())
                    .map(|i| format!("a{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.line(format!(
                    "type E{n} = A{n}({}) | B{n}({}) | C{n}\n\nfn choose{n}({decl_params}) -> E{n} {{\n    if a0 % 3u8 == 0u8 {{\n        A{n}({a_args})\n    }} else if a0 % 3u8 == 1u8 {{\n        B{n}({b_arg})\n    }} else {{\n        C{n}\n    }}\n}}",
                    list(&a),
                    b.name(),
                ));
                // One entry per payload field, each reading it in the arm that carries it.
                let binders = |skip: usize| {
                    (0..a.len())
                        .map(|i| {
                            if i == skip {
                                "x".into()
                            } else {
                                "_".to_string()
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                for (i, f) in a.iter().enumerate() {
                    let other = f.literal(&mut self.rng);
                    let third = f.literal(&mut self.rng);
                    self.line(format!(
                        "fn enum{n}_{i}({decl_params}) -> {} {{\n    match choose{n}({all_args}) {{\n        A{n}({}) => x,\n        B{n}(_) => {other},\n        C{n} => {third},\n    }}\n}}",
                        f.name(),
                        binders(i)
                    ));
                    self.entry(&format!("enum{n}_{i}"), &params);
                }
                let other = b.literal(&mut self.rng);
                let third = b.literal(&mut self.rng);
                self.line(format!(
                    "fn enum{n}_b({decl_params}) -> {} {{\n    match choose{n}({all_args}) {{\n        A{n}({}) => {other},\n        B{n}(y) => y,\n        C{n} => {third},\n    }}\n}}",
                    b.name(),
                    binders(usize::MAX)
                ));
                self.entry(&format!("enum{n}_b"), &params);
            }
            Shape::Drops => {
                let depth = 1 + self.rng.below(3) as usize;
                let ids: Vec<usize> = (0..depth).map(|_| self.fresh()).collect();
                let params = (0..depth)
                    .map(|i| format!("d{i}: u64"))
                    .collect::<Vec<_>>()
                    .join(", ");
                // The innermost value fails when its `d` is 0, like `both`.
                let mut body = if self.rng.chance(50) {
                    format!("r{}.d - 1", depth - 1)
                } else {
                    format!("r{}.id", depth - 1)
                };
                for i in (0..depth).rev() {
                    let indent = "    ".repeat(i + 1);
                    body = format!(
                        "match R(id: {}, d: d{i}) {{\n{indent}    Ok(r{i}) => {body},\n{indent}    Error(_) => 0,\n{indent}}}",
                        ids[i]
                    );
                }
                self.line(format!("fn drops{n}({params}) -> u64 {{\n    {body}\n}}"));
                let name = format!("drops{n}");
                for _ in 0..RUNS {
                    let args = (0..depth)
                        .map(|_| self.rng.pick(&["0", "1", "3"]).to_string())
                        .collect();
                    self.runs.push((name.clone(), args));
                }
            }
            Shape::Budget => {
                let op = *self.rng.pick(&["+", "-", "*"]);
                let lit = 1 + self.rng.below(3);
                let mid = 1 + self.rng.below(9);
                let trips = self.rng.below(4);
                self.line(format!(
                    "fn leaf{n}(x: u64) -> u64 {{\n    x {op} {lit}u64\n}}\n\nfn budget{n}(x: u64, k: u64) -> u64 {{\n    match (\n        bound steps k {{\n            let a = leaf{n}(x)\n            let b = a + {mid}u64\n            let mut acc = leaf{n}(b)\n            let mut i = 0u64\n            while i < {trips}u64 {{\n                acc = leaf{n}(acc)\n                i += 1u64\n            }}\n            acc\n        }}\n    ) {{\n        Ok(v) => v,\n        Error(e) => e.steps + 1000000007u64,\n    }}\n}}"
                ));
                // Each call and each trip charges at least one step, so the
                // sweep's top runs the whole body and its bottom refuses it.
                let charges = 2 + 2 * trips + 2;
                let name = format!("budget{n}");
                for x in [
                    Int::U64.argument(&mut self.rng),
                    self.rng.below(16).to_string(),
                ] {
                    for k in 0..=charges {
                        self.runs
                            .push((name.clone(), vec![x.clone(), k.to_string()]));
                    }
                }
            }
            Shape::Recursion => {
                const PAD: &str =
                    "let mut pad: Inline[u64, 512] = [0u64; 512]\n    pad[d % 512u64] = d";
                let name = match self.rng.below(4) {
                    0 => {
                        self.line(format!(
                            "fn deep{n}(d: u64) -> u64 {{\n    {PAD}\n    if d == 0u64 {{ pad[0u64] }} else {{ deep{n}(d - 1u64) + pad[d % 512u64] - d + 1u64 }}\n}}"
                        ));
                        format!("deep{n}")
                    }
                    1 => {
                        self.line(format!(
                            "fn even{n}(d: u64) -> u64 {{\n    {PAD}\n    if d == 0u64 {{ pad[0u64] + 1u64 }} else {{ odd{n}(d - 1u64) + pad[d % 512u64] - d }}\n}}\n\nfn odd{n}(d: u64) -> u64 {{\n    {PAD}\n    if d == 0u64 {{ pad[0u64] }} else {{ even{n}(d - 1u64) + pad[d % 512u64] - d }}\n}}"
                        ));
                        format!("even{n}")
                    }
                    2 => {
                        // `bound steps` does not catch `Stack`: its arms never run.
                        self.line(format!(
                            "fn sunk{n}(d: u64) -> u64 {{\n    {PAD}\n    if d == 0u64 {{ pad[0u64] }} else {{ sunk{n}(d - 1u64) + pad[d % 512u64] - d + 2u64 }}\n}}\n\nfn bounded{n}(d: u64) -> u64 {{\n    match (bound steps 1000000000 {{ sunk{n}(d) }}) {{\n        Ok(v) => v,\n        Error(e) => e.steps,\n    }}\n}}"
                        ));
                        format!("bounded{n}")
                    }
                    _ => {
                        // Every level holds a resource its unwinding drops.
                        let id = self.fresh();
                        self.line(format!(
                            "fn held{n}(d: u64) -> u64 {{\n    match R(id: {id}, d: 1) {{\n        Ok(r) => {{\n            {PAD}\n            if d == 0u64 {{ r.id + pad[0u64] }} else {{ held{n}(d - 1u64) + pad[d % 512u64] - d + r.d }}\n        }},\n        Error(_) => 0,\n    }}\n}}"
                        ));
                        format!("held{n}")
                    }
                };
                // Shallow depths stay far inside every build's stack; a
                // million levels of 4 KiB frames exceed every build's.
                for d in [0, 1 + self.rng.below(8), 1_000_000] {
                    self.stack_runs.push((name.clone(), vec![d.to_string()]));
                }
            }
        }
        self.line("");
    }

    /// An integer expression over `a`, `b` and `c` at `t`. Every operation
    /// reads a parameter, so none folds at check time.
    fn expression(&mut self, t: Int, depth: u32) -> String {
        self.term(t, depth).0
    }
    /// An expression and whether it reads a parameter.
    fn term(&mut self, t: Int, depth: u32) -> (String, bool) {
        if depth == 0 || self.rng.chance(25) {
            return match self.rng.below(4) {
                0 => ("a".into(), true),
                1 => ("b".into(), true),
                2 => ("c".into(), true),
                _ => (t.literal(&mut self.rng), false),
            };
        }
        let (x, read) = self.term(t, depth - 1);
        let (y, _) = self.term(t, depth - 1);
        let y = if read { y } else { "a".into() };
        let term = match self.rng.below(10) {
            0 => format!("({x} + {y})"),
            1 => format!("({x} - {y})"),
            2 => format!("({x} * {y})"),
            3 => format!("({x} / {y})"),
            4 => format!("({x} % {y})"),
            5 => format!("int.wrapping_add({x}, {y})"),
            6 => format!("int.wrapping_mul({x}, {y})"),
            7 => format!("({x} & {y})"),
            8 => format!("(if {x} < {y} {{ {x} }} else {{ {y} }})"),
            _ => format!("({x} ^ {y})"),
        };
        (term, true)
    }

    /// A float expression over `a` and `b`. Literals only scale a parameter's
    /// value, so every generic operation infers its type from a parameter.
    fn float_expression(&mut self, depth: u32) -> String {
        if depth == 0 || self.rng.chance(20) {
            return self.rng.pick(&["a", "b", "(a * 1.5)"]).to_string();
        }
        let x = self.float_expression(depth - 1);
        let y = self.float_expression(depth - 1);
        match self.rng.below(7) {
            0 => format!("({x} + {y})"),
            1 => format!("({x} - {y})"),
            2 => format!("({x} * {y})"),
            3 => format!("({x} / {y})"),
            4 => format!("float.mul_add({x}, {y}, a)"),
            5 => format!("float.sqrt({x})"),
            _ => format!("(if float.lt({x}, {y}) {{ {x} }} else {{ {y} }})"),
        }
    }
}

const PRELUDE: &str = "resource type R {
    id: u64,
    d: u64
} drop(t) {
    let _ = 100 / t.d
}
";

/// The program seed `seed` names.
pub fn generate(seed: u64) -> Program {
    let mut writer = Writer {
        rng: Rng(seed ^ 0xa3a3_a3a3_0068_0068),
        source: format!("// A3 native differential seed {seed}\n{PRELUDE}\n"),
        runs: Vec::new(),
        stack_runs: Vec::new(),
        expected: Vec::new(),
        next: 0,
    };
    let lead = Shape::ALL[(seed % Shape::ALL.len() as u64) as usize];
    writer.shape(lead);
    for _ in 1..SHAPES {
        let shape = *writer.rng.pick(&Shape::ALL);
        writer.shape(shape);
    }
    Program {
        seed,
        source: writer.source,
        runs: writer.runs,
        stack_runs: writer.stack_runs,
        expected: writer.expected,
    }
}

impl Program {
    /// Each run whose [`Expected`] outcome `outcome` (by run index)
    /// contradicts, naming the seed, run and both outcomes.
    pub fn unmet<'a>(&self, outcome: impl Fn(usize) -> &'a Outcome) -> Vec<String> {
        self.expected
            .iter()
            .filter_map(|&(k, expected)| {
                let actual = outcome(k);
                let met = match (expected, actual) {
                    (Expected::Returns(v), Outcome::Returned(values)) => values == &[v],
                    (Expected::Fails(cause), Outcome::Failed(causes)) => {
                        causes.first().is_some_and(|c| c == cause)
                    }
                    _ => false,
                };
                let (name, args) = &self.runs[k];
                (!met).then(|| {
                    format!(
                        "seed {} run {k} {name}({}): generator expects {expected:?}, got {actual:?}",
                        self.seed,
                        args.join(", ")
                    )
                })
            })
            .collect()
    }

    /// The source with one parameterless entry `closedK` per run `K`, which
    /// calls the run's entry with its arguments as typed literals: the shape a
    /// driver that supplies no arguments can run.
    pub fn closed(&self) -> String {
        let mut source = self.source.clone();
        for (k, (name, args)) in self.runs.iter().enumerate() {
            let signature = signature(&self.source, name)
                .unwrap_or_else(|| panic!("run entry {name} is a generated function"));
            let literals = signature
                .params
                .iter()
                .zip(args)
                .map(|(ty, arg)| typed_literal(ty, arg))
                .collect::<Vec<_>>()
                .join(", ");
            source.push_str(&format!(
                "fn closed{k}() -> {} {{\n    {name}({literals})\n}}\n\n",
                signature.result
            ));
        }
        source
    }
}

struct Signature {
    params: Vec<String>,
    result: String,
}

/// The parameter and result types of generated function `name`.
fn signature(source: &str, name: &str) -> Option<Signature> {
    let line = source
        .lines()
        .find(|l| l.starts_with(&format!("fn {name}(")))?;
    let (params, result) = line[format!("fn {name}(").len()..].split_once(") -> ")?;
    let params = params
        .split(", ")
        .filter(|p| !p.is_empty())
        .map(|p| p.split_once(": ").unwrap().1.to_owned())
        .collect();
    Some(Signature {
        params,
        result: result.trim_end_matches(" {").to_owned(),
    })
}

fn typed_literal(ty: &str, arg: &str) -> String {
    match ty {
        "bool" => arg.into(),
        "f32" => format!(
            "float.from_bits32({}u32)",
            u32::from_str_radix(arg.trim_start_matches("0x"), 16).unwrap()
        ),
        "f64" => format!(
            "float.from_bits64({}u64)",
            u64::from_str_radix(arg.trim_start_matches("0x"), 16).unwrap()
        ),
        int => format!("{arg}{int}"),
    }
}

/// The `Shape::Unwrap` expectation catches a comparison every engine shares:
/// with the emitted `>` turned into `>=`, the evaluator returns at the limit
/// where the source fails with `Unwrap`.
#[test]
fn unwrap_expectation_catches_a_shared_comparison_flip() {
    let seed = 5;
    let mut generated = generate(seed);
    let shared = generated
        .source
        .replace("Option[u64] = if n > ", "Option[u64] = if n >= ");
    assert_ne!(
        shared, generated.source,
        "seed {seed} leads with Shape::Unwrap"
    );
    generated.source = shared;
    let (program, names) = crate::SourceProgram::lower(&generated.source, None);
    hirsel_core_ir::wf::module(&program).unwrap();
    let outcomes: std::collections::BTreeMap<usize, Outcome> = generated
        .expected
        .iter()
        .map(|&(k, _)| {
            let (name, args) = &generated.runs[k];
            let args: Vec<u64> = args.iter().map(|a| a.parse().unwrap()).collect();
            let report =
                hirsel_core_eval::run_injected(&program, names[name], &args, 1_000_000, None);
            (k, report.outcome)
        })
        .collect();
    let unmet = generated.unmet(|k| &outcomes[&k]);
    assert!(
        unmet
            .iter()
            .any(|m| m.starts_with(&format!("seed {seed} "))
                && m.contains("expects Fails(\"Unwrap\")")),
        "{unmet:?}"
    );
}
