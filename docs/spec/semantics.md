# Semantics

### SEM-1: Integers

The integer types are `i8` to `i64` and `u8` to `u64`. `+`, `-`, `*` and unary `-` fail
with `Overflow` when the result does not fit ([FAIL-2](failure.md#fail-2-causes)). Other
arithmetic is named: `int.wrapping_add`, `int.checked_add` (an `Option`),
`int.saturating_add` and their siblings; the `checked_` operations return `Option[T]`. `/`
truncates toward zero and `%` takes the dividend's sign; division or remainder by zero
fails with `Division`, `MIN / -1` fails with `Overflow`, and `MIN % -1` is 0. A shift count
has the left operand's type; a count that is negative or at least the width fails with
`Overflow`; `<<` discards the bits shifted out and never fails otherwise, and `>>`
sign-extends signed and zero-extends unsigned values. Which operand types each operator
takes is [LANG-21](language.md#lang-21-operators). Conversions are named and take their
target from the expected type. `int.widen` is accepted only where every value of `T` fits
in `U`, and `int.truncate` only where `U` is no wider than `T`; any other instantiation is
refused at the call. `int.narrow` fails with `Overflow`, `int.try_narrow` returns
`Option[U]`, and `int.truncate` keeps the low bits. `int.mul_wide` gives the full 128-bit product of two `u64`
as its high and low halves. The bit counts are `int.leading_zeros`, the zero bits above the
highest one bit, `int.trailing_zeros`, the zero bits below the lowest one bit, and
`int.count_ones`, the one bits; each returns a `u32`, the first two the width for 0, and
reads a signed value's two's-complement bits. For an unsigned type, `int.ilog2(x)` returns
`Some(floor(log2(x)))` as a `u32` for positive `x` and `None` for 0; a signed instantiation
is refused. `int.rotate_left(x, n)` and
`int.rotate_right(x, n)` rotate those bits by the `u32` count `n` modulo the width, and
`int.swap_bytes(x)` reverses their byte order, so it is `x` on an 8-bit type; none fails. These are all of core's bit operations
besides the operators of [LANG-21](language.md#lang-21-operators).

```hirsel
fn add[I: integer](x: I) -> I { int.wrapping_add(x, 100) }
fn same_width[I: integer](x: I) -> I { int.widen(x) }
```
```hirsel
fn grow(x: u8) -> u32 { int.truncate(x) }                // refused: SEM-1, u32 is wider than u8
```

### SEM-2: Floats

`f32` and `f64` are IEEE 754 binary32 and binary64 with round-to-nearest-even and no mode
state. Expressions are evaluated as written: no contraction, reassociation or wider
intermediates; `float.mul_add` fuses explicitly. Subnormals are kept and zero is signed, as
IEEE 754 says. Every NaN an operation produces, `float.from_bits32` and `from_bits64`
included, has one bit pattern: `0x7fc00000` for `f32`,
`0x7ff8000000000000` for `f64`. `float.to_int` truncates toward zero and returns `NaN` or
`OutOfRange` as its error; conversions from integers to floats and from `f64` to `f32`
round to nearest even. [core](core.md) lists every numeric conversion. `%` is integer-only.
Floats are neither `key` nor `ordered`; `float.total_order` orders them by IEEE 754
totalOrder. The predicates `float.eq`, `float.lt`, `float.le`, `float.gt` and `float.ge`
perform the IEEE 754 quiet comparisons described in [core](core.md#contracts-the-signatures-do-not-state).
These rules apply at each float lane and reduction node of [SEM-11](#sem-11-vectors),
including on entry to Hirsel, after a foreign call and on resumption. A native entry
preserves its embedder's floating-point control state on return.

```hirsel
fn hypotenuse[F: float](x: F, y: F) -> F { float.sqrt(x * x + y * y) }
```

Freestanding wasm32 evaluates a separate multiply and add with a rounding at each
operation. An explicit fused multiply-add rounds once at its result width. Minimum
and maximum preserve the IEEE ordering of signed zeros. Their number forms return
the numeric operand when exactly one operand is NaN and the canonical NaN when both are NaN.

### SEM-3: Text

`char` is a Unicode scalar value; `char.to_u32` and `char.from_u32` (an `Option`, `None` for
surrogates and values above `0x10FFFF`) convert it. `String` is an opaque own type over
UTF-8 storage that is always valid; `Text` is the same text as region data, made from a `String` by `text.copy_in`; `Bytes` is `List[u8]`.
`string.from_utf8` validates a `Bytes` into a `String`, `string.into_bytes` gives its
owned storage back, copying a static literal into new storage, which admits
([core](core.md)), and `string.as_bytes` views it as bytes. `text.as_string(t)` views a `Text` as a `String`
anchored to `t`, with no copy, so every reading operation on strings, `==` and `<` against a
`String` included, reads a `Text`. Length is `byte_len`; scalars are
read with `string.next_scalar(s, at) -> Option[(char, u64)]`, which returns the scalar at
byte position `at` and the next position. `string.slice` fails with `Bounds` at a position
that would split a scalar, and so does `string.truncate(mut s, n)`, which keeps the first
`n` bytes, never shrinks the capacity and fails with `Bounds` past the length.
`string.reserve(mut s, n)` grows the capacity to at least the length plus `n`, as
`list.reserve` does (SEM-4). Equality, order and hashing are bytewise;
normalisation is explicit.

In a cooked string, `\(expression)` emits text. The default renderers read `String`,
its views and `Text` as UTF-8, encode a `char` as one scalar, and write `bool` as
`true` or `false`. All eight integer types render in decimal. Each float width uses
its own shortest round-trip decimal with no exponent, including `-0`, `NaN`, `inf`
and `-inf`. Other types require an explicit conversion. Text has no implicit
escaping for an enclosing protocol.

`d` selects decimal, and `x` or `X` selects lower- or uppercase hex for an unsigned
integer. A zero-prefixed width pads after the sign to the requested total width.
`.Nf` rounds a float to N fractional digits, ties to even. Text alignment `<N`,
`>N` and `^N` pads with spaces to N Unicode scalars on the right, left or both
sides respectively. Odd center padding puts the extra space on the right. A width
never clips a value. Refuse an incompatible type at its field.

Evaluate the destination place, then the fields once in source order. Views keep their
anchors frozen through rendering. An operand can fail or return before any outer
output. Prepare the exact UTF-8 length with checked arithmetic before admission.
A literal without fields is static. An empty dynamic result admits no bytes. A
nonempty owned result allocates one backing with `string.with_capacity` and its
ordinary rounded charge. Unwinding releases unpublished storage and its charge.

The resolved core `string.push(mut out, literal)` emits the checked literal directly
into a reservation on `out`. With enough spare capacity it allocates nothing.
Otherwise it grows once under MEM-26. Publish the suffix length once after writing
all bytes and paying the required copy debits. Failure before publication preserves
the old logical bytes. A successful reservation may have changed the capacity.
A nonliteral operand uses ordinary string copy. A user-defined function of the
same name has ordinary call behavior.

`std.format.write(mut w, literal)?` takes a text literal at a direct call and
streams its prepared pieces to the supplied `std.io.Out` without allocating
a result backing. A buffered writer may batch pieces across fields. A buffer
that fills exactly stays pending until the next nonempty write or an explicit
`std.io.flush`. With a zero-capacity writer a template may issue several direct
writes. A `WriteError.written` counts only the bytes committed in the failing
flush or direct write. The buffer retains its unwritten bytes, even inside a
UTF-8 scalar. No later pieces are submitted. Cancellation at issue preserves
the buffer. The writer does not flush on drop.

### SEM-4: Lists

`List[T]` is own and growable, with the capacity-based layout of
[MEM-13](memory.md#mem-13-own-layout). `xs[i]` and `list.get(xs, i)` read through a view and
fail with `Bounds`, or return `None`, when `i` is out of range. `list.push` and the other
growing operations grow as [MEM-24](budgets.md#mem-24-logical-charges) says, and a refused
growth raises `Capacity` ([MEM-21](budgets.md#mem-21-admission)); `list.capacity` reads the
capacity and `list.reserve(mut xs, n)` grows it to at least `len + n`, as
`list.try_reserve` does with the refusal as a value. Removing elements never
allocates or shrinks. An own `List`'s length is never more than its capacity: growing
operations admit capacity before they add elements, removing elements only shortens it,
and a host read fills only spare capacity ([core](core.md#contracts-the-signatures-do-not-state)). A view of a
list reports that list's length and capacity, and a slice's capacity is its length. A
`View[Bytes]` from `string.as_bytes` instead reports its `String`'s capacity, which for
static storage is 0, below its length ([core](core.md#contracts-the-signatures-do-not-state)). A `List[T]` whose `T` has size 0 ([core](core.md#built-in-types)) has
no element storage: its capacity is `2^64 − 1` from creation, and creating, reserving and
growing it admit nothing; only its length is bounded, so a `reserve` past `2^64 − 1`
elements and a push at that length are refused with `requested` `2^64 − 1`
([MEM-22](budgets.md#mem-22-the-capacity-value)). A view
returned by `list.get` or indexing is anchored to the list
([OWN-20](ownership.md#own-20-scoped-results-name-their-anchor)) and freezes it until the
view's extent ends ([OWN-10](ownership.md#own-10-freezes)); iteration freezes it for the
loop (SEM-6).

```hirsel
fn units() -> u64 { let xs: List[()] = list.new(); list.capacity(xs) }   // 2^64 − 1
```

### SEM-5: Maps

`Map[K: key, V]` is own and iterates in insertion order. Insertion, lookup and removal take
amortised expected constant time apart from hashing and comparing keys, which is linear in
a key's size, and from cleaning what they drop; removal keeps the order of the remaining entries.
Inserting an existing key installs the new value in place, keeps the stored key, cleans
the old value and then drops the incoming key; it admits nothing, so it is never refused. `map.get(m, k)` returns `Option[View[V]] in m`
([OWN-20](ownership.md#own-20-scoped-results-name-their-anchor)). Each `key`
type has exactly one equality, the structural one of SEM-7, and one hash, fixed by the type;
no program supplies or replaces them in v1 ([reserved](reserved.md), R11). The hash is keyed
by a per-run seed that the engine draws from host entropy at entry. The seed is not an input:
it does not pass the replay point ([CAP-8](capabilities.md#cap-8-the-replay-point)), no
recording holds it, and a replay draws a fresh one. No operation reveals a hash word and
iteration is in insertion order, so no value depends on the seed
([CAP-6](capabilities.md#cap-6-no-ambient-input)), and neither do cleanup order, admission,
refunds or steps, so a replay under another seed behaves as the recorded run did (SEM-8).
Lookups and insertions stay expected constant time
for keys chosen without the seed, even keys chosen to collide: a Map whose cheap placement
crowds rebuilds its index once under a keyed hash whose key is derived from the seed
([PROG-11](programs.md#prog-11-map-index)), and that rebuild is not observable either. A Map literal builds its index at run time.
Views from `map.get` are anchored to the map and freeze it as list views do.
`map.update` changes a present value in place through a scoped callback
([core](core.md)).

```hirsel
fn count(m: Map[String, u64], k: String) -> u64 { match map.get(m, k) { Some(v) => v, None => 0 } }
```
```hirsel
fn tally(mut m: Map[String, u64], take w: String) {
  match map.update(mut m, w, fn(mut n: u64) { n += 1 }) {
    Some(()) => (),
    None => map.insert(mut m, take w, 1),
  }
}
```
```hirsel
fn bump(mut m: Map[u64, u64]) -> Option[()] {
  map.update(mut m, 1, fn(mut n: u64) { n = map.len(m) })   // refused: OWN-9, m is lent to update
}
```

### SEM-6: Iteration

`for x in e` iterates a range, or a view of a `List` (a column `c.f` of a `Columns` is
one, [core](core.md)), an `Inline` array, a `FixedSpan`, a
`SeqSpan` or `IndexedSpan` ([MEM-12](memory.md#mem-12-region-sequences)) or a `Causes`
([core](core.md)), binding a view of each element from the lowest index. Over a view of a
`Map` it binds `(View[K], View[V])` for each entry in insertion order. `for take x in e`
consumes an own `List`, moving each element out from the lowest index, and `for take (k, v)
in e` consumes an own `Map`, moving each entry out as a `(K, V)` in insertion order; no
usable collection remains. When the loop ends, by exhaustion, `break`, `return` or failure,
the current iteration's bindings are cleaned first by the ordinary exit-edge rules
([FAIL-8](failure.md#fail-8-exit-edge-cleanup)), so a `(k, v)` pattern's value before its
key; then the elements or entries not yet reached are cleaned in that same order, a map's
each key before its value; then the storage, a map's index included, is freed. Each element
or entry is cleaned exactly once, and none of this hashes, probes or admits. Nothing
else is iterable; scalars are read with `string.next_scalar` (SEM-3). A range `a..b` is
half-open and `a..=b` closed; both are plain, iterate upward, and stop at the type's
maximum without overflow. Its endpoints are typed as a binary operator's operands and have
one integer type: an endpoint that is a literal operand takes the other endpoint's type,
whichever side it is on ([LANG-21](language.md#lang-21-operators)); a range of any other
type is refused here, at the range. `for` gives a range no expected type, so two literal
endpoints have none and are refused by
[LANG-11](language.md#lang-11-typing-is-local). The source is frozen for the loop
([OWN-10](ownership.md#own-10-freezes)), so iteration never observes a change.

```hirsel
fn sum(xs: List[u64]) -> u64 { let mut t: u64 = 0; for x in xs { t += x }; t }
fn upto(n: u64) -> u64 { let mut t: u64 = 0; for i in 0 .. n { t += i }; t }
fn three() -> u64 { let mut n: u64 = 0; for _ in 0u64..3 { n += 1 }; n }
fn total(take m: Map[String, u64]) -> u64 {
  let mut t: u64 = 0
  for take (k, v) in m { let _ = string.into_bytes(take k); t += v }
  t
}
```
```hirsel
fn three() { for _ in 0..3 {} }                           // refused: LANG-11, 0 has no expected type
```
```hirsel
fn again(take m: Map[String, u64]) -> u64 {
  for take (k, v) in m {}
  map.len(m)                                              // refused: OWN-5, m moved
}
```
```hirsel
fn letters() { for _ in 'a'..='c' {} }                    // refused: SEM-6, char is not an integer type
```
```hirsel
fn grow(mut xs: List[u64]) {
  for x in xs { list.push(mut xs, x) }                     // refused: OWN-10, xs frozen by the loop
}
```

### SEM-7: Equality and order

`==` and `!=` take `key` operands and `<`, `<=`, `>` and `>=` take `ordered` operands
([OWN-4](ownership.md#own-4-bounds)); any other operand is refused by
[LANG-21](language.md#lang-21-operators), at the operator. This rule says what equality and
order mean, and refuses nothing. Integers, `bool`, `char`, unit, `String` and `Text`
are both. Tuples, `Option`, `Result`, `List`, `Inline` and the region sequences have a
bound when their components do. `Unique` is `key` and not `ordered`
([MEM-18](memory.md#mem-18-pools-are-library-code)). A nominal type has a bound when it declares it and its fields have it.
Equality is structural. Order is numeric for integers and `char`, `false` before `true`,
bytewise for text, lexicographic for tuples, sequences and records (fields in declaration
order, a proper prefix first), and by declaration ordinal then payload for variants. A
counted value and a view compare by payload. Floats, maps, callables, capabilities, resources and
scoped types have neither bound. So an order on two keys is one tuple comparison, not an
`if` on the first key.

```hirsel
type P: key + ordered { x: i64, y: i64 }
fn first(a: P, b: P) -> bool { a < b }
fn pair_before(k1: u64, v1: u64, k2: u64, v2: u64) -> bool {
  (k1, v1) < (k2, v2)                       // k1 < k2, or k1 == k2 and v1 < v2
}
```
```hirsel
type Q: key { w: f64 }                                     // refused: OWN-4, f64 is not key
```

### SEM-8: Determinism

Given the same program, the same values at the replay point
([CAP-8](capabilities.md#cap-8-the-replay-point)), the same root limit and the same charge
policy, every run that no run stop ends ([FAIL-15](failure.md#fail-15-run-stops)) and whose
program reaches no native foreign function ([FFI-8](foreign.md#ffi-8-a-program-that-reaches-foreign-code-is-never-recorded-replayed-or-reused);
a contained one keeps this rule, [FFI-14](foreign.md#ffi-14-determinism-traps-and-replay)) behaves
identically on every run of one **build**: the program as one engine compiled it, for one
target, at one optimisation level. A recording or coverage build of it is the same build
([CAP-9](capabilities.md#cap-9-recording-is-outside-the-program)). Its **observables** are exactly:

- its values, its output and its outcome;
- its steps and slice ends ([MEM-30](budgets.md#mem-30-step-bounds));
- its failures: each cause, its site and its place in the cause chain
  ([FAIL-2](failure.md#fail-2-causes), [FAIL-10](failure.md#fail-10-cause-chain));
- its charges as limits see them: which operations admit, how much, which are refused
  and with what `Capacity` value, and which refunds each admission sees
  ([MEM-21](budgets.md#mem-21-admission) to [MEM-24](budgets.md#mem-24-logical-charges),
  [MEM-28](budgets.md#mem-28-charges-are-an-upper-bound));
- its finalizer runs and their order ([FAIL-8](failure.md#fail-8-exit-edge-cleanup),
  [FAIL-11](failure.md#fail-11-resources));
- each unit's events and their order ([CONC-10](tasks.md#conc-10-event-order));
- its host effects: each provider operation's issue, its arguments and its order
  ([CAP-5](capabilities.md#cap-5-provider-operations), [CAP-8](capabilities.md#cap-8-the-replay-point)).

**Across builds.** Step counts, exact charges and stack refusal sites may vary by build. Each build
counts them deterministically, but two engines or optimisation levels may take different
steps for the same code, so where a step bound runs out and where slices end can differ
between builds ([MEM-30](budgets.md#mem-30-step-bounds)). Charges are an upper-bound
contract: a build charges at most the logical charge of
[MEM-24](budgets.md#mem-24-logical-charges) and may charge less, so an admission that the
logical charges admit is admitted by every build, and the amounts, the `Capacity` values
and the refusals of an admission the logical charges refuse can differ between builds
([MEM-28](budgets.md#mem-28-charges-are-an-upper-bound)). Frame sizes determine where a
build may refuse an activation ([FAIL-17](failure.md#fail-17-stack-exhaustion)). Values, output
and other observables apart from steps, slice ends and exact charges agree across builds
when no step bound runs out, no admission is refused, no activation is refused for stack
space, and every slice end resumes the task that reached it. Tests compare steps, slice
ends, exact charges and stack refusal sites between runs of one build. A test may also
check a charge against its logical bound.

**As if.** An engine may do anything whose effects on the observables are those this
specification gives. Anything not listed is the engine's choice: layout, addresses (of
blocks or of functions), allocators, parallelism, timing, and the order of steps that change
no observable between them, such as freeing blocks whose refunds no admission sees apart.
Nothing observable depends on addresses, on the order of declarations in a source, on
timing, on the host, on the Map hash seed ([SEM-5](#sem-5-maps)) or on unrecorded
scheduling. The one value a compiler may change
is a function's revision ([PROG-9](programs.md#prog-9-code-descriptors)), which names the
checked IR its compiler made: it is still the same on every engine and optimisation level.

### SEM-9: Inline arrays

`Inline[T, n]`, where `n` is an integer literal or names a length constant, is `n` values of
type `T` held inline, with no block: its size is `n` × the size of `T` and it admits nothing.
`n` is a value from 0 to `2^64 − 1`; a suffix on it is not part of the type, so
`Inline[u8, 2u8]` is `Inline[u8, 2]`.

**Named lengths.** A **length constant** is a manifest constant
([LANG-20](language.md#lang-20-constants)) of an integer type whose initialiser holds only
integer literals, operators and other length constants. A length names one bare or through
its module, `Inline[u8, KEY_LEN]` or `Inline[u8, keys.LEN]`. It is evaluated with the
declarations, before any body is checked, and the type is the type its value names: with
`KEY_LEN` 32, `Inline[u8, KEY_LEN]` is `Inline[u8, 32]`, either passes for the other, and no
program can tell them apart. A length that names anything else is refused at the length: a
computed constant, whose value no type reads (LANG-20); a constant whose initialiser reads
`bytes[T]`, a field, an element or a construction, which would need layouts before types
exist; a constant whose type is not an integer type or whose value is negative; and a name
that is no constant. A constant refused itself is refused once, at the constant. No length
depends on `target`: a type is the same on every target. A length constant's value is part of
every type that names it, as a literal's is, so changing the value changes those types, and
whatever is keyed by them, as editing the literal would. The count of `[x; n]` and a vector's
lane count (SEM-11) stay integer literals.
`T` is plain or own, and the array has `T`'s kind and its bounds
([core](core.md#built-in-types)); a type parameter is a valid `T` only when its bounds prove
it plain, and `n = 0` changes neither. `[a, b, c]` builds one from its elements, evaluated
left to right: with an expected `Inline[T, n]` it has exactly `n` elements, each checked
against `T`, and without one every element synthesises the same `T`; `[]` needs an expected
type. `[x; n]` evaluates `x` exactly once, even when `n` is 0, and needs a plain
`x`. Either inline form may be a constant ([LANG-20](language.md#lang-20-constants)).
An interrupted inline construction cleans its completed elements in reverse.

Where the expected type is `List[T]`, either bracket form builds that list and checks
its elements against `T`. It reserves space before evaluating the elements, with the
capacity and single admission of `list.with_capacity(n)`. Refusal raises `Capacity`
with the requested and available bytes ([MEM-24](budgets.md#mem-24-logical-charges)).
It evaluates the elements left to right and moves each into the list. If an element
fails, the list owns and cleans the completed prefix. A repeat evaluates its plain
operand once. An empty list admits nothing. In particular, `[]` has the effects of
`list.new()` and is valid in a `noalloc` body. A length-zero repeat still evaluates
its operand. An allocating literal is refused in a `noalloc` body. List values cannot
be constants.

For an `Inline`, `a[i]` is a place, read
through a view and assigned or replaced like a field, never moved out of (OWN-14); it fails
with `Bounds` when `i` is not below `n`. `for` iterates it from index 0 (SEM-6). An own
array is cleaned from index 0. Region data holds no `Inline` array: a compact type has no
`Inline` field in v1 and uses `FixedSpan` ([MEM-9](memory.md#mem-9-compact-types)). The length is part of the type, and no code is
generic over it in v1.

```hirsel
const POW10: Inline[u64, 4] = [1, 10, 100, 1000]
fn scale(x: u64, k: u64) -> u64 { x * POW10[k] }
```
```hirsel
fn first(xs: Inline[u64, 3]) -> u64 { xs[3] }              // fails with Bounds when called
```
```hirsel
const KEY_LEN: u64 = 32
const BLOCK: u64 = KEY_LEN * 2
type Key { data: Inline[u8, KEY_LEN], pad: Inline[u8, BLOCK] }
fn raw(k: Key) -> Inline[u8, 32] { k.data }                // the same type as Inline[u8, KEY_LEN]
```
```hirsel
fn four() -> u64 { 4 }
const N: u64 = four()
type T { xs: Inline[u8, N] }                               // refused: SEM-9, N is computed
```

### SEM-10: Codecs

A **codec** is the encoding, the decoding and the schema of a type that has the `codec`
bound ([OWN-4](ownership.md#own-4-bounds)). The standard library's `codec` module gives one
as a plain value of type `Codec[T]`: `codec.of`, declared `fn of[T: codec]() -> Codec[T]`,
admits nothing, and a call at a type without the bound is refused at that call
([LANG-12](language.md#lang-12-generics)), so generic code that needs a codec writes `T:
codec`. Its `T` is fixed as every type argument is, by the expected type or an earlier
argument (`let c: codec.Codec[u8] = codec.of()`); `of[T]` names an instance in prose, never a
call. Each call resolves at its instance's `T`: to the built-in codec of a scalar, `()`,
`String`, `Never`, a tuple, an inline array or a vector, and to the codec generated from the declaration of a nominal
type.

**Tuples, inline arrays and `Never`.** A tuple's codec is componentwise: it encodes its components in
order, each with its own codec, decodes them in the same order, and its schema is the
sequence of theirs, so a tuple is `codec` exactly when each component is, and `(u8, String)`
and `(String, u8)` are different schemas. `Inline[T, n]` is `codec` when `T` is. It encodes
exactly `n` elements in index order with no count in the value bytes. Its schema is the
tuple schema with `n` components of type `T`. `Simd[T, n]` is `codec` and has the codec of
`Inline[T, n]`: its bytes, its schema and its fingerprint ([SEM-11](#sem-11-vectors)). `Never` is `codec` with zero valid encodings:
no bytes decode to a `Never`, and an item that would carry one is `Invalid` at the place it
begins. Its schema is its own, equal to no other type's, `()` included. So `Result[T,
Never]` is encoded as every `Result` is: an `Ok` is tag 0 and its `T`, unchanged, and tag 1,
which would carry the `Never` of an `Error`, decodes as `Invalid(i)`, `i` being where the
tag begins. Its schema is `Result` over T's and Never's, distinct from that of `Result[T,
E]` for every other `E`, so bytes written as one never resolve as the other: a changed error
type is a schema change, as a changed field type is. A nominal type's codec is generated from its declaration as ordinary checked code,
which visits its fields in declaration order and its variants in declared order. The schema uses each field's declared name, including
keywords used as field names (LANG-2). The byte
format, the framing of a value among others and the encoding of a schema are the library's;
this rule fixes what every codec does, and how scalars are encoded: integers at their
width, a float as its IEEE bits and a `char` as its scalar value in a `u32`, all
little-endian, as compact layout fixes them ([MEM-9](memory.md#mem-9-compact-types)). A
float round-trips exactly, since SEM-2 has one NaN. A variant's **tag** is its position
among its declaration's variants, removed ones included, counting from 0, encoded as a
`u32` whatever the number of variants, so a variant appended later leaves every earlier
tag, and the bytes that carry it, unchanged.

**Defaults.** A field of a record whose definition declares `codec` may give a **default**
after its type, such as `pinned: bool = false`. It can be `None` for an `Option[T]`, a literal, or `-` and an integer literal
([LANG-3](syntax.md#lang-3-literals)), typed by the field's type as the initializer of a
`let` with that type is, so `n: u8 = 300` is refused at the literal. A default on a field
of a definition that does not declare `codec` is refused, at the default. Construction
never reads a default ([LANG-9](language.md#lang-9-nominal-types)); only decoding does.

**Override.** The one way to replace a generated codec is `via`, written in the declaration
after its bounds: `pub opaque type Email: codec via String (to: text, from: parse) { text:
String }`. So only the declaring module can write it, as only it can declare the bound.
`R`, the type after `via`, must be `codec`, checked as a field's type is against the
declaration's bounds ([OWN-4](ownership.md#own-4-bounds)). A `via` codec encodes only `R`.
The actual fields need no codec of their own. OWN-4 still governs which types can
declare `codec` and requires the actual fields to be `inert` (an empty holds set,
[OWN-2](ownership.md#own-2-type-summaries)), so a decoded value holds no capability or
other authority.
`to` and `from` name functions of the declaring module: `to` takes the value as a view and
returns a view of an `R` it holds, `fn text(e: Email) -> View[String] in e`, and `from` is
`fn(take R) -> Result[T, E]` for some `E`. Encoding writes `to`'s `R` with R's codec, so a
value's bytes are its `R`'s bytes. The body of `to` consists of one expression,
`view x.field`, where `x` is its argument. A field path may include nested record
fields and tuple components. SEM-10 refuses other bodies when checking the projection.
This check reads the projection's own body and the type declaration that names it.
A checked encoder may apply this projection to a field or borrowed input and pass the
result to a fragment writer. The encoder reads the declaration that names the projection
and the function's signature. The projection's own check establishes its body restriction.
Decoding decodes an `R` under R's contract (below), then
calls `from` once; on an `Error` it drops the error and returns `Value(i)`, `i` being where
the `R` began. The schema is the type's definition path ([PROG-1](programs.md#prog-1-packages))
over R's schema: resolution requires the writer's path to be the reader's or one the reader
declares `was` (**Earlier names** below) and then resolves R's, so a changed `R` is a schema
change of `R`. No other codec form exists, and no owner writes bytes. A type that
validates after a derived decode is written `via` a private record that derives its codec,
as `Range` below.

A value encoder's bytes and typed refusals depend only on its codec and input.
An authored encoder borrows its inputs and ends its parameter list with a scoped
append-only `std.codec.Sink`. The checker admits field projections, literals,
variant matches, scalar comparisons with literals, and calls to fragment writers
or other checked encoders. A component codec can be a parameter or a fixed codec
constructed from described functions. A walk propagates a component's refusal
or returns `Error(CountOverflow(count))` for an unencodable value. No operation
in the walk observes output length, output capacity or an allocation outcome.

An ordered key encoder borrows its value and a `codec.KeySink`. It can emit
ordered fields, match borrowed fields, or pass a field through a checked scalar
function. The `@codec_value` attribute on a function requires borrowed scalar
parameters and a scalar result. Its body may use scalar literals, constant
scalars, local variables, scalar operators, conditionals, range loops and
checked scalar calls. The compiler checks that function's own body against
the restriction. Callers use the declared attribute. Key length and bounded
append use the same emitted words as the ordinary key encoding. The ordered key codec
for `Inline[u8, n]` writes its `n` bytes in index order. Its key schema is the tuple
of `n` unsigned bytes, including the empty tuple when `n` is zero.

**Revision.** A codec's encoder, decoder and describer are described functions
([PROG-9](programs.md#prog-9-code-descriptors)): a hand-made codec is
`codec.make(code.describe(e), code.describe(d), code.describe(w), least)`, a key codec
`codec.key_make(code.describe(e), code.describe(d), code.describe(w))`, and a generated one
describes the functions its declaration generates. So `codec.revision(c)` (and
`codec.key_revision(k)`) returns the three parts' code revisions in that order, an
`Inline[u8, 96]`, or
None when the program was assembled without revisions. A part's code address
([PROG-10](programs.md#prog-10-code-addresses)) covers every default literal, every `via`
`to` and `from` body and the codec of every field type the part reaches, so a change to any of
them changes the revision even where the schema, which holds no default and no body, stays
equal. The revision names the code a codec runs, so a change in how std is lowered, or in
what its parts charge ([MEM-30](budgets.md#mem-30-step-bounds)), changes it although no byte
does. Stored data is keyed on the storage fingerprint below instead.

**Storage fingerprint.** `codec.fingerprint(c)` (and `codec.key_fingerprint(k)`) returns 32
bytes, an `Inline[u8, 32]`, that name what `c` stores: the bytes it encodes each value to, the value it decodes
each accepted byte string to under every writer schema it resolves, which bytes it refuses,
and, for a key codec, the order of its key bytes. Two codecs with equal fingerprints agree on
all of that. A codec has one of two forms, and its fingerprint says which:

- **Structural.** The built-in codecs that `of` and `key_of` resolve to, the std codecs of
  `List`, `Bytes`, `Option`, `Map`, `Result`, tuples, `Desc` and the scalars, and every
  codec the checker generates from a declaration without `via`. Their fingerprint is a hash of
  a **canonical descriptor** (below), whose structural nodes hold no code revision. So a
  conforming change to how a rule is lowered, or to what it charges, leaves the fingerprint
  of a codec that reaches no opaque part and no `via` node equal.
- **Opaque.** Every codec whose bytes come from code that no std rule describes: a codec
  returned by the public `codec.make`, `codec.make_derived` or `codec.key_make`, whatever its
  parts are, and the part of a `via` codec that `to` and `from` decide. Its fingerprint is a
  separately tagged hash, or for `via` a separately tagged node, over the exact code
  revisions (PROG-9) of that code, so any edit that changes their checked IR, or anything
  they reach, changes it, as the revision does.

Only std's own structural makers and the codecs the checker generates assign a structural
descriptor. A program cannot hand one to a codec it builds from parts: the public makers
always give the opaque form, and generated codecs reach the structural form through a maker
of std's own, not through `make_derived`. So no handwritten encoder or decoder can claim the
descriptor of a structural codec, and a changed opaque body always changes the fingerprint.

The descriptor is a byte string built from these items: `u8` and `u32` little-endian
numbers, a **text** written as its UTF-8 byte count in a `u32` and then its bytes, and a
fingerprint as its 32 bytes. Each **node** names one codec. It starts with its **family**,
a text, and the family's **rule version**, a `u32`, then gives the family's inputs:

A **definition path** in a schema is the text the codec derive writes: the package's name as
written, then each module path component and the type's name, joined by `.`, with no major:
`std.codec.Desc`, `hirsel.ai/sqlite.sqlite.Row`. A scoped name keeps its `.` and `/`, and the
text still reads back one way: a bare name or a scoped name's `NAME` holds no `.`, so the name
ends at the first `.` after its last `/` (or at the first `.` when it has no `/`). Two majors
of one package write the same path; a schema that must tell them apart names a type the
newer major declares.

| family | inputs after the family and version |
|---|---|
| `unit`, `never`, `bool`, `char`, `u8` … `u64`, `i8` … `i64`, `f32`, `f64`, `string` | none |
| `list` (`Bytes` is `list` over `u8`), `option`, `desc` | the element's reference |
| `map` | the key's reference, then the value's |
| `result` | the `Ok` type's reference, then the `Error` type's |
| `tuple` | the component count `n`, then `n` references in order |
| `record` | the definition path (PROG-1) as a text, the entry count, then each entry in declared order, tombstones included: `0` for a field or `1` for a tombstone, its name as a text, its type's reference, then `0`, or `1`, a `u32` byte count and the default's bytes: the literal encoded by the field type's codec |
| `sum` | the definition path, the variant count, then each variant in declared order, so its tag is its position: `0` or `1` for removed, its name, the payload count and the payload references |
| `via` | the definition path, then the reference of `R`, then the code revisions of `to` and of `from`, 32 bytes each |
| `record.was`, `sum.was`, `via.was` | for a definition that declares a former path: as `record`, `sum` or `via`, with the former-path count `k` and then the `k` former paths as texts, in ascending byte order, written after the entry or variant count (after the definition path for `via.was`) |

An entry that declares earlier names is written with `2` in place of `0`, or `3` in place of
`1`, and after its name (for a variant, after its payload count) the count of its earlier
names and then the names as texts in ascending byte order. A definition that declares no
former path and no earlier name therefore has the node, and the fingerprint, it had before
it could declare one, and adding, removing or changing one changes the fingerprint. These
entry forms extend `record` and `sum` without a version increment (below): no node that
could be written before changes its bytes or its resolution.

`Desc` is the one `via` type std declares, and it takes the `desc` family, not a `via` node:
its `to` and `from` are part of std's rule. A key codec's node uses the same items under key
families, which name the key byte rules: `key.unit`, `key.bool`, `key.u8` … `key.i64`,
`key.bytes`, `key.string`, `key.desc` with its element's reference, and `key.tuple` with its
count and references, the forms `key_of` selects. A key form std adds later gets a key family
of its own. A family's
inputs are exactly what changes its stored behaviour beyond its rule: its children, its
declaration and every parameter a value depends on. Nothing else enters. The `least` hint,
the `empty` flag, the order in which parts are called, steps, charges and allocation do not.

A **reference** is `0` and the child's fingerprint, or `1` and a `u32` `k` for member `k` of
the node's own group; a node of any family may hold either form. A group is how a recursive
codec gets a canonical form. The **descriptor graph** of one fingerprint has a vertex for each
concrete node it reaches, one per closed instance (PROG-5), built-in constructor instances
such as `List[DTree]` included, and an edge from a node to each child it references. Its
strongly connected components are found as PROG-10 partitions functions. A built-in node's
children are its type arguments (for `Bytes`, `u8`), whose type texts are shorter than its
own, so every cycle passes through a nominal instance (a record, a sum or a `via` type). Each
component that holds
a nominal instance is a group: a type that refers to itself, directly or through other types
or built-in constructors, is in a group with every node on those cycles, and a nominal type on
no cycle is a group of one. Every other component is a single built-in node on no cycle, which
belongs to no group. A group lists its members, built-in nodes included, in ascending byte
order of their type text, the definition path and type arguments as PROG-9's identity text
writes them ([PROG-9](programs.md#prog-9-code-descriptors)), which never ties.
A member's node refers to a member of its own group by `1` and
`k`, and to anything else by `0` and its fingerprint, so groups are hashed dependency-first.
With `H` as in PROG-10, a node in no group has fingerprint `H("hirsel.codec-storage.v1", 0 ‖
node)`. A group's hash is `H("hirsel.codec-group.v1", n ‖ nodes)` with `n` its member count as
a `u32` and the members' nodes in order, and member `k`'s fingerprint is
`H("hirsel.codec-storage.v1", 1 ‖ group hash ‖ k)`, `k` a `u32`. A key codec's are the same
under `hirsel.key-storage.v1` and `hirsel.key-group.v1`. A node's component is fixed by the
nodes it reaches, so its fingerprint is the same whichever codec reached it, and neither the
order nor the numbering depends on how the instances were found: the same declarations give
the same fingerprints in every program, on every engine and at every optimisation level. A
codec that reaches no cycle has the fingerprint it would have if groups held only nominal
instances.

For example, in a package `app@1` whose module `main` declares

```hirsel
type DTree: codec { label: u64, kids: List[DTree] }

type DExpr: codec = Lit(i64) | Call(String, List[DArg])
type DArg: codec = Pos(DExpr) | Named(String, Option[DExpr])
```

`DTree` and `List[DTree]` reach each other, so they are one group. Ordered by type text,
member 0 is `app@1/main/DTree` and member 1 is `core@1/core/List[app@1/main/DTree]`. Member
0's node is the `record` family and version, the path, the entry count 2, then `0`, `label`,
`0 ‖ fingerprint(u64)`, `0` (no default), then `0`, `kids`, `1 ‖ 1`, `0`. Member 1's node is
the `list` family and version, then `1 ‖ 0`. With `G = H("hirsel.codec-group.v1", 2 ‖ node0 ‖
node1)`, `fingerprint(DTree)` is `H("hirsel.codec-storage.v1", 1 ‖ G ‖ 0)`, and a table whose
values are `List[DTree]` stores under member 1's, `H("hirsel.codec-storage.v1", 1 ‖ G ‖ 1)`.
`u64` is on no cycle and is referenced by its fingerprint. `DExpr` reaches `DArg` through
`List[DArg]`, and `DArg` reaches `DExpr` directly and through `Option[DExpr]`, so the group has
four members: 0 `app@1/main/DArg`, 1 `app@1/main/DExpr`, 2
`core@1/core/List[app@1/main/DArg]` and 3 `core@1/core/Option[app@1/main/DExpr]`. `DArg`'s
`Pos` payload is `1 ‖ 1` and its `Named` payloads are `0 ‖ fingerprint(String)` and `1 ‖ 3`;
`DExpr`'s `Call` payloads are `0 ‖ fingerprint(String)` and `1 ‖ 2`; `List[DArg]` holds `1 ‖ 0`
and `Option[DExpr]` holds `1 ‖ 1`. `i64` and `String` are on no cycle. A record `Forest {
trees: List[DTree] }` is a group of one whose `trees` entry is `0 ‖` member 1's fingerprint
above.

An opaque codec's fingerprint is `H("hirsel.codec-opaque.v1", e ‖ d ‖ w ‖ least ‖ empty)`:
its three parts' code revisions, `least` as a `u64` and `empty` as a `u8`. An opaque key
codec's is `H("hirsel.key-opaque.v1", e ‖ d ‖ w)`. A `via` node holds the revisions of `to` and
`from`, so the `via` part of a fingerprint is never structural: an edit to `from`, or to a
helper that `from` reaches, changes it, and the reference to `R` gives `R`'s own form. A
fingerprint is None exactly when the program was assembled without revisions and the codec
reaches an opaque part or a `via` node; a purely structural fingerprint is always available.

**Rule versions.** Std owns one rule version per family, each starting at 1 and recorded
beside the rule in `std.codec`. A family's rule is its byte format, its framing, its order of
key bytes, its schema resolution (defaults, tombstones, appended variants, tags) and the set
of byte strings it refuses. A change to any of these, for any value or any writer schema,
increments that family's version in the same change, and a version is never reused; no other
change does, so a lowering, a charge, a step count or an allocation pattern never does. A
version only ever adds an input to a hash. It never replaces a revision, so it can make a
fingerprint change but can never keep an opaque fingerprint equal across a changed body.
Programs declare no storage version of their own. Store's frozen format corpus
(`test_frozen_format_corpus`) opens and decodes every stored value and key after an upgrade,
so a rule change without its version increment shows up there.

**Old data.** Bytes are decoded against the **writer's schema**, the schema of the
declaration that encoded them, which the library keeps with them. Decoding resolves the
writer's schema against the reading declaration's, matching fields and variants by name,
so the order of fields may differ, and resolving each matched type in the same way at every
depth. Exactly four changes survive old data:

- a field added with a default: a field the writer's schema lacks, or records as removed,
  takes its default;
- a field or variant removed by a **tombstone**, `removed note: String` among the fields or
  `removed Old(u64)` among the variants, written in place of what it removes: a writer's
  field that matches a removed field is skipped, and a writer's variant that matches a
  removed variant resolves, while a value that actually holds it is `Schema`;
- a variant appended after the last: old bytes carry only earlier tags, which are
  unchanged;
- a field, variant or definition renamed with `was`, which keeps its earlier name
  (**Earlier names** below).

Every other difference refuses the writer's schema: a field without a default that the
writer lacks, a writer's field or variant that the reader neither has, removed nor names
`was`, a matched variant at another position, a definition path the reader neither has nor
names `was`, and a matched type that does not resolve. So retyping a field, renaming one
without `was`, removing one without a tombstone, and reordering variants or inserting one
before the last need an explicit migration program that decodes with the old declaration
and builds values of the new one. An `Option` field has no implicit default, and `None` is
not a literal, so it cannot be given one: an `Option[T]` field the writer lacks is `Schema`,
as is a writer's `T` read as `Option[T]`. A reader that wants absent fields as `None` walks
the writer's value with `std.codec_walk.walk` and builds the new value itself.

**Earlier names.** `was` after a field's type or after a variant gives it a name it had
before, `name: String was title` or `Round(u64) was Circle`, once for each earlier name, and
a tombstone takes them the same way. A writer's field whose name the reader has no entry
for matches the reader's entry that declares that name `was`; a writer's variant matches
the reader's variant at its position by that variant's name or by one of its earlier names.
A writer's schema that has a live field under an entry's current name and another under one
of its earlier names, or two fields under earlier names of one entry, does not resolve: one
entry would have two values. A retyped field of the same name is a matched type that does
not resolve, not an earlier name.

`was` after a definition's bounds, before `via`, gives a **former path**, a definition path a
stored schema may carry for it: `pub type User: codec was accounts.Person { … }`. The path
is written from the declaring package, its module path components and then the type's name
joined by `.`, and stands for the definition path (below) that the package's name and it
make. A definition may declare several. A writer's definition resolves against a reader's
when its path is the reader's own or one of the reader's former paths, so a type that was
renamed or moved to another module of its package reads what it wrote before, and a type
that keeps a stored shape under a new name, `type User1: codec was User { id: u64 }`, reads
the rows stored at that path. A move to another package, or a package's own rename, has no
former path.

Earlier names and former paths belong to the reading declaration. A schema's bytes hold
neither, so a declaration writes the same schema with them as without, and the storage
fingerprint, which names what a codec reads, holds both (above).

At the declaration the checker verifies that `was` appears only in a definition that
declares `codec`, and on a field or variant only without `via`; that an earlier name is the
name of no field, variant, tombstone or other earlier name of the declaration, so
`age: u32 was age` and `removed age_raw: String was age` beside a live `age` are refused;
that a former path is not the definition's own path and is declared once; and that the
definitions one codec type reaches, through its fields, payloads, tombstones, type
arguments and `via` types, have distinct paths, counting each definition's own path and
each of its former paths, so a type that keeps a stored shape is never written beside the
type now at that path. Which collections of a store hold a type is not a fact of a
declaration, so a store checks the same distinctness across its collections.

A removed field or variant is not a field or variant of the type: construction, patterns,
field access and layout never see it, and it keeps its name taken. At the declaration the
checker verifies that `removed` appears only in a definition that declares `codec` without
`via`, that a tombstone's name is the name of no field, variant or other tombstone of the
declaration, so a field of that name is refused there, that a removed field has no
default, and that a tombstone's types are `codec`. The checker sees one declaration, so a
tombstone stays for as long as old data may hold what it removed; deleting it frees the
name. At resolution the reader verifies what the writer's schema shows: each writer's field
and variant matches a field, variant or tombstone of the reader by name or by an earlier
name, the writer's types resolve against the matched ones, a tombstone's included, each matched variant has the
writer's tag, and each field the writer lacks or removed has a default. A schema records its
tombstones, so data whose writer removed a variant resolves against a reader that still has
it.

**Encoding.** A count that exceeds the format's u32 field returns
`Error(CountOverflow(count))` before writing the count. A `List` whose element encodes to
zero bytes (`()`, an empty record, `Inline[T, 0]`, and tuples and records of only such
fields) has no encoding: encode returns `Error(CountOverflow(count))` for any count and
decode is `Invalid` at the list (the `list` family's rule version 2); a `Map` of
zero-byte keys and values reserves nothing and its second entry is `Duplicate`. Refused admission raises
`Capacity` ([MEM-21](budgets.md#mem-21-admission)). Allocation refusal on append
leaves the prefix whose writes completed.

**Resolution.** `codec.resolve(c, writer)` returns `Result[Reader[T], List[Mismatch]]`: on
`Error`, every part of the writer's schema that does not resolve, at least one, in the
writer's order. `Mismatch { at, path, kind, stored, declared }` is `std.codec_mismatch`'s:
`at` is the byte offset of the part in the writer's schema, `path` names it from the
writer's root type, and `stored` and `declared` are the two sides' types or names there.
A writer's definition whose path is neither the reader's own nor one it names `was` is
`TypeChanged` at the definition. A writer's field that the reader neither has, removed nor
names `was` is `FieldNotDeclared`; `path` ends in its name. A writer's field that reaches a
reader's field by an earlier name, when another of the writer's fields already does or has
that field's current name, is `AmbiguousRename`: `path` ends in the writer's name, `stored`
is that name and `declared` is the reader's. A writer's variant whose name the reader's
variant at its index neither has nor names `was` is `VariantMoved`.

**Decoding.** A decode returns `Result[T, DecodeError]`, where
`DecodeError = Truncated(u64) | Invalid(u64) | Utf8(u64) | Duplicate(u64) | Trailing(u64) |
Schema(u64) | Value(u64)`. Each `u64` is a byte offset, into the writer's schema for `Schema` and into
the decoded bytes otherwise:

- `Truncated(i)`: the item that starts at `i` runs past the end of the bytes;
- `Invalid(i)`: the item at `i` encodes no value of its type: a variant tag or `bool` past
  its values, a tag whose variant carries a `Never`, a float NaN other than SEM-2's canonical one, or a `u32` that is not a
  Unicode scalar, so not a `char` (`char.from_u32`);
- `Utf8(i)`: a `String`'s bytes stop being UTF-8 at `i`, the first byte not part of a
  scalar;
- `Duplicate(i)`: the `Map` key that starts at `i` equals an earlier key of the same map;
- `Trailing(i)`: the value ends at `i`, before the bytes do;
- `Schema(i)`: the value holds the variant whose entry is at `i` in the writer's schema,
  which the reader removed, as above;
- `Value(i)`: the owner's `from` refused the `R` that starts at `i`, as above.

Decoding accepts exactly the bytes that encoding produces: against one schema, bytes that
no value encodes to are an error, and no two accepted byte strings decode to the same
value. So a decoder never canonicalizes, and `Invalid`, `Utf8`, `Duplicate` and `Trailing`
are each a way that bytes fall outside that image. For a `via` type the image is the `R`s
that `from` accepts, and the law holds when `from` accepts exactly the `R`s that `to`
returns and inverts it; the checker cannot verify that, so it is the owner's obligation.

Every decode, whatever its bytes:

- can fail ([FAIL-1](failure.md#fail-1-errors-failures-and-run-stops)) if an owner's
  `from` fails, byte admission raises `Capacity`, or the decoder exhausts a step bound
  ([MEM-30](budgets.md#mem-30-step-bounds)). Malformed input is a `DecodeError`;
- has no fixed limit on nesting. It keeps values still being built in a work stack
  admitted from the current byte limit ([MEM-21](budgets.md#mem-21-admission)). Depth
  uses this storage without growing the call stack ([FAIL-15](failure.md#fail-15-run-stops));
- leaves nothing behind on an error or a refusal: before it returns an `Error` or raises
  `Capacity`, it has released and refunded every block it admitted, its work stack included,
  and the bytes, which it only views, are unchanged;
- builds fresh ownership: the value shares no storage with the bytes and, as no codec type
  holds one, no capability, resource, view or region reference.

```hirsel
pub type Row: codec { id: u64, name: String, pinned: bool = false }
fn rows() -> std.codec.Codec[Row] { std.codec.of() }   // bytes written before `pinned` decode with false
```
```hirsel
type Pair[T]: codec { a: T, b: T }
fn files() -> std.codec.Codec[Pair[HostFile]] { std.codec.of() }   // refused: LANG-12, HostFile is not codec
```
```hirsel
type Note { pinned: bool = false }                    // refused: SEM-10, Note does not declare codec
```
```hirsel
pub opaque type Email: codec via String (to: text, from: parse) { text: String }
fn text(e: Email) -> View[String] in e { view e.text }
fn parse(take s: String) -> Result[Email, String] {
  match string.next_scalar(s, 0) { Some(_) => Ok(Email(text: s)), None => Error(s) }   // "" is Value(i)
}
```
```hirsel
type RangeWire: codec { lo: u64, hi: u64 }
pub opaque type Range: codec via RangeWire (to: wire, from: check) { w: RangeWire }
fn wire(r: Range) -> View[RangeWire] in r { view r.w }
fn check(take w: RangeWire) -> Result[Range, ()] { if w.lo <= w.hi { Ok(Range(w: w)) } else { Error(()) } }
```
```hirsel
pub type Row: codec { id: u64, removed note: String, name: String, pinned: bool = false }
pub type Shape: codec = Circle(u64) | removed Square(u64) | Line(u64, u64)   // Line has tag 2
```
```hirsel
pub type Tag: codec { id: u64, removed note: String, note: u64 }   // refused: SEM-10, note is removed
```
```hirsel
pub type User: codec was accounts.Person { id: u64, name: String was title }   // reads rows stored as accounts.Person with `title`
pub type Shape: codec = Round(u64) was Circle | Line(u64, u64)                // tag 0 was written as Circle
type User1: codec was User { id: u64, full_name: String }                      // the shape stored at the path User had
```
```hirsel
pub type Age: codec { age: u32, removed age_raw: String was age }   // refused: SEM-10, age is a field
```

### SEM-11: Vectors

`Simd[T, n]`, where `T` is an integer type, `f32` or `f64`, `n` is an integer literal and n × size(`T`) is
16 or 32, is a **vector** of `n` **lanes** of type `T`, numbered from 0. It is plain and
copyable, and its size is n × size(`T`). It has the bounds every plain type that holds
nothing has ([OWN-4](ownership.md#own-4-bounds)), `shareable`, `send`, `cross` and `inert`
among them, and it is `codec`. It is neither `key` nor `ordered`, whatever `T` is: no
operator compares two vectors, and a comparison of lanes gives a mask, not a `bool`. Any
other `T` or `n` is refused at the type.

**Positions.** A vector type is admitted wherever a plain type is: as the type of a local, a
parameter, a result or an expression; as a field of a record or of a variant, a tuple
component and an `Inline` element; as a type argument of a built-in type, a declared type or
a function; in a callable type; as a capture; and as the type of a constant, which is a
computed one, since only a call makes a vector
([LANG-20](language.md#lang-20-constants)). A type that holds a vector gets its kind,
bounds, size and charges by the ordinary rules
([OWN-2](ownership.md#own-2-type-summaries), OWN-4,
[MEM-24](budgets.md#mem-24-logical-charges)), from a plain member of that size with those
bounds: `type Mat4 { c: Inline[Simd[f32, 4], 4] }` is plain, `shareable` and `send`, its size
is 64, it may declare `codec`, and it cannot declare `key` or `ordered`. A `List`, a
`Deque`, a `Box`, a counted type, an `Option`, a `Result` and a `Map`'s value take a vector,
or a type that holds one, as they take any plain type. Region data holds no vector, as it
holds no `Inline` array ([SEM-9](#sem-9-inline-arrays)): a vector as a field of a `@compact`
type or as the element of a `FixedSpan` is refused, here, and so is a type that holds one.
Region data holds lanes in a `FixedSpan[T]`, which a program reads by index.

**Stored vectors.** A vector held in memory, in any of these positions and in the storage of
a list or a column, is the bytes of an `Inline[T, n]` with the same lanes: lane i at byte
i × size(`T`), each lane little-endian, on every target and at every instruction-set level.
This is the layout `simd.cast` and `simd.from` name. A holder's logical size and its charges
count exactly n × size(`T`) for it (MEM-24). Its alignment, and any padding an engine places
around it, are private ([MEM-13](memory.md#mem-13-own-layout)): they enter no charge and no
encoding, and no read or write of a stored vector requires an alignment, as no packet access
does. The native engines align a stored vector as they align `T`. So they lay out a type
that holds a vector as they would with an `Inline[T, n]` in its place, they add no padding
for a vector, and a `List[Simd[T, n]]` holds its elements at a stride of n × size(`T`).
Reading or assigning a stored vector is a place read or an assignment like any other plain
one: it takes no Step, and it fails only as its place does, with `Bounds` at an index.

In a `Columns[R]` whose row `R` is a record, a vector field is one column: `c.f` is a view
of a `List[Simd[T, n]]` and `c.f[i]` is one vector. A `Columns[Simd[T, n]]` has one column.
The lane calls below still require the element type to be the packet's lane type, so none
reads across vector elements: storage of vectors is read by index, and storage of scalars by
packet.

A vector's codec is `Inline[T, n]`'s ([SEM-10](#sem-10-codecs)): the `n` lanes in order with
no count, each as `T` is encoded, with the schema, the canonical descriptor and the storage
fingerprint of `Inline[T, n]`. So stored bytes hold no padding and depend on no alignment, a
field retyped between `Simd[T, n]` and `Inline[T, n]` reads what the other wrote, and a
float lane decodes under SEM-2: a NaN other than the canonical one is `Invalid`.

Each operation below is typed by its own rule at the call, as `int.widen` is
([SEM-1](#sem-1-integers)): none is a generic function, and `n`, where the rule says so, is
taken from the expected type. The integer operations below follow SEM-1 at the lane width.
Construction and memory access use the same rules for integer and float lanes.
The float operation table gives the comparison result types.

- **Bitwise.** `& | ^` and unary `~` work lane by lane. `<<` and `>>` shift every lane by
  one count of type `T`, which fails with `Overflow` once, at the operator, when it is
  negative or at least `T`'s width ([LANG-21](language.md#lang-21-operators)).
- **Arithmetic** is named and never fails: `simd.wrapping_add`, `simd.wrapping_sub`,
  `simd.wrapping_mul`, `simd.saturating_add` and `simd.saturating_sub` take two vectors of
  one type and apply their `int` namesakes to each lane. `+`, `-`, `*`, `/`, `%`, unary `-`
  and the comparison operators are refused on vectors.
- **Widening and narrowing.** Each product below is exact: an `i16` times an `i16` always
  fits in an `i32`.
  - `simd.mulhi_i16(a, b)` takes two `Simd[i16, n]` and returns a `Simd[i16, n]` whose
    lane i is the top 16 bits of the 32-bit product of lane i of `a` and lane i of `b`,
    that is the product shifted right by 16 with its sign kept (rounding toward negative
    infinity). Its low 16 bits are lane i of `simd.wrapping_mul(a, b)`.
  - `simd.madd_i16(a, b)` takes two `Simd[i16, n]` and returns a `Simd[i32, n/2]` whose
    lane i is `a[2i] × b[2i] + a[2i+1] × b[2i+1]` modulo 2^32 as an `i32`. The sum
    leaves the `i32` range only when all four lanes are −32768, and gives −2^31 there.
  - `simd.pack_saturating(a, b)` takes two `Simd[S, n]` and returns a `Simd[T, 2n]`, `T`
    taken from the expected type: `T` is `i8` or `u8` with `S` = `i16`, or `i16` or `u16`
    with `S` = `i32`, and any other `T` is refused. Lane i comes from lane i of `a` when
    i < n and from lane i − n of `b` otherwise, across the whole vector, and is clamped to
    `T`'s range: a negative lane packs to 0 when `T` is unsigned.

  On x86-64 these are `pmulhw`, `pmaddwd`, `packsswb`, `packuswb`, `packssdw` and
  `packusdw`; at v3 the 32-byte forms are the `v` forms, whose results lie in two 16-byte
  halves, so a pack's lanes are put in order by a `vpermq` after it. On ARM64 `mulhi_i16`
  is `smull` and `smull2` followed by `uzp2` of their 16-bit halves (not `sqdmulh`, which
  doubles and saturates), `madd_i16` is `smull` and `smull2` followed by `addp`, which
  adds modulo 2^32, and the packs are `sqxtn` and `sqxtn2` for a signed `T` and `sqxtun`
  and `sqxtun2` for an unsigned one.
- **Masks.** `simd.eq(a, b)` and `simd.lt(a, b)` take two vectors of one type and return a
  **mask** of that type, whose lanes are all ones where the lanes compare true and 0 where
  they do not; `lt` compares as `T`, signed or unsigned.
- **Making.** `simd.splat(x)` puts the `T` `x` in every lane of the expected vector type, and
  `simd.from(a)` turns an `Inline[T, n]` into a `Simd[T, n]`, lane i from element i.
- **Swizzle.** `simd.swizzle(t, i)` takes a table `t: Simd[T, m]`, where `T` is `u8` or `i8`,
  and indices `i: Simd[u8, n]`, where `m` and `n` are each 16 or 32, and returns a
  `Simd[T, n]` whose lane k is lane `i[k]` of `t` when `i[k] < m`, and 0 otherwise.
- **Cast.** `simd.cast(v)` reinterprets a vector as the expected vector type, which has the
  same size: the lanes are laid out from byte 0 upward, each lane's bytes little-endian, on
  every target.
- **Reductions.** `simd.any(v)` is `true` when some lane is not 0. `simd.bitmask(v)` is a
  `u64` whose bit k is the top bit of lane k; the bits from `n` upward are 0.
- **Loads and stores.** `list.lanes(xs, at)` reads the expected packet, with lane i
  from element `at + i`. `list.set_lanes(mut xs, at, v)` overwrites those elements.
  The lane type must exactly match the element type, including in a generic body.
  For live length L, both operations check `at ≤ L` and `n ≤ L − at` before any
  access to the packet. Failure raises `Bounds` at the call. Neither access requires
  packet alignment. Both preserve length and capacity and admit no bytes.
  A slice uses its own base and length. A named record column uses its row count,
  field visibility and borrow. Only the length-preserving overwrite may borrow the
  column mutably. `inline.lanes` and `inline.set_lanes` apply the same rules to an
  `Inline[T, N]` of length N. For `Columns[f32]` and `Columns[f64]`, `columns.lanes`
  and `columns.set_lanes` apply them to the sole column.
  `list.put_lanes(mut xs, v, k)` appends the first k lanes in order. It checks
  `k ≤ n` before reserve or raises `Bounds`. Growth follows
  [MEM-24](budgets.md#mem-24-logical-charges) for `len + k`; refusal preserves the
  old elements and length. When k is zero it accesses no lane storage.

For every integer and floating packet, `simd.shuffle(a, b, indices)` takes one
literal per output lane. The first n indices refer to lanes of a and the next n
refer to b. Lane selection preserves every bit of an integer lane.
`simd.aes_round` takes the state and round key in FIPS 197 column-major order.
It applies SubBytes, ShiftRows, MixColumns (only for `MixColumns`), and
AddRoundKey. `simd.clmul` multiplies one explicitly selected 64-bit lane from
each operand as polynomials over GF(2). Result lane zero holds coefficients
0 through 63 and lane one holds coefficients 64 through 127.

The float shapes are `Simd[f32, 4]`, `Simd[f32, 8]`, `Simd[f64, 2]` and
`Simd[f64, 4]`. In the table, V is one shape, F is its lane type, n its lane
count, and U its unsigned integer shape with the same lane count and width.
Repeated letters require identical types. Each operation belongs to `simd`.
SEM-2 applies to all float observations, including bit conversion, extraction,
memory and returned values.

| Operation | Operands → result | Rule |
|---|---|---|
| `add`, `sub`, `mul`, `div` | V, V → V | Apply scalar arithmetic per lane, rounding each operation to F. |
| `neg`, `abs`, `sqrt` | V → V | Negate, take absolute value, or take the correctly rounded square root. The square root of negative zero is negative zero. |
| `mul_add` | V, V, V → V | Round the exact product plus addend once per lane, with IEEE 754 fusedMultiplyAdd exceptional cases. |
| `min`, `max` | V, V → V | IEEE 754-2019 minimumNumber and maximumNumber on Hirsel values. One NaN gives the number, two give canonical NaN. On a zero tie min takes the OR of the signs and max their AND. |
| `eq`, `ne`, `lt`, `le`, `gt`, `ge` | V, V → U | Quiet comparison. On unordered inputs only `ne` is true. Signed zeros compare equal. True sets every lane bit, false clears every bit. |
| `is_nan`, `is_finite` | V → U | Classify each lane with the same mask encoding. Both zeros and subnormals are finite. |
| `select` | U, V, V → V | A set high bit in the mask selects the entire corresponding lane of the second operand. A clear high bit selects the third. |
| `shuffle` | V, V, `Inline[u8, n]` literal → V | Each index selects a lane in the first packet followed by the second. Exactly n literal indices in `0 .. 2n` are required. Indices may repeat. |
| `extract` | V, `u8` literal → F | Return the indexed lane. The literal must be in `0 .. n`. |
| `sum`, `reduce_min`, `reduce_max` | V → F | Reduce adjacent pairs using add, min or max as defined below. |
| `dot` | V, V → F | Round each product to F, then reduce the products with the sum tree. |
| `to_bits`, `from_bits` | V → U, U → V | Read or construct each SEM-2 word. Every NaN word denotes the canonical NaN. |
| `widen`, `narrow` | f32×4 → f64×4, f64×4 → f32×4 | Convert all four lanes in order. Widen numbers exactly. Narrow with one SEM-2 rounding. NaNs take the destination's canonical word. |
| `widen_low`, `widen_high` | f32×n → f64×(n/2) | Widen the contiguous low or high half in order. |
| `narrow_pair` | f64×m, f64×m → f32×(2m) | Narrow the lanes of the first packet followed by those of the second. |
| `from_int` | `Simd[I, n]` or `Inline[I, n]` → V | Convert each integer directly to the expected float lane type with one nearest-even rounding. |
| `to_int` | V → `Result[Inline[I, n], FloatError]` | The expected result supplies the integer type I. Return the whole array on success or the error from the lowest-index invalid lane. |

I is any signed or unsigned 8-, 16-, 32- or 64-bit integer. Each lane of
`to_int` truncates toward zero. NaN gives `NaN`; infinity or a truncated integer
outside I gives `OutOfRange`. For example, conversion to `u64` accepts −0.75 as
zero and refuses 2^64. A shape mismatch or invalid immediate is refused at check time.
Integer casts accept only integer endpoints. Float bit observation uses `to_bits`.

A reduction starts with the lanes in order and no seed. Each stage combines
lanes (0, 1), (2, 3), and so on, in that operand order. The next stage takes
these rounded results in order, down to a single result. In particular, four
lanes sum as `(a + b) + (c + d)` at every instruction-set level.

Every named packet operation, including each memory operation, costs one source
Step ([MEM-30](budgets.md#mem-30-step-bounds)). Operators cost none. Only prefix
append may admit bytes. A loop optimization must preserve each source failure
site, the effects before it and the order of Steps. A skipped iteration accesses
no packet; every accessed element must belong to the view.

A function is **versioned** when, after it is type-checked, any of its parameters, its
result, a binding or an expression in it has a vector type. A type that only holds a vector
versions nothing: a function that moves or copies a `Mat4` and reads no vector from it moves
bytes. That is decided one function at a time, and for a generic function one instance at a
time ([PROG-5](programs.md#prog-5-code-identity)): an instance whose type arguments give a
parameter, a result, a binding or an expression a vector type is versioned, and the other
instances of that function are not. A closure literal is a function of its own
([LANG-14](language.md#lang-14-captures)): its own vector values version it, a captured
vector it reads included, and it does not version the function that encloses it. A capture
is stored as a field is. A function with a vector in its signature is called only from
versioned functions, since its caller holds the vector it passes or receives. An engine
may build a versioned function more than once, one **version** for each instruction-set
level it supports. A direct call between versioned functions runs the callee's version at the
caller's level. Every other call, through a function value, an export or a task entry
included, enters through the function's **stub**, whose signature is the same at every
level: it takes and returns each vector in memory, as the stored bytes above, and
runs the version for the widest level the CPU allows. On x86-64 the native baseline is
x86-64-v2, and the available versions are v2 and v3 of the x86-64 psABI. Native release
code uses v2 for unversioned functions. Before any program code runs, the launcher checks
the full v2 feature set and reports that the CPU is unsupported if a feature is unavailable.
An engine selects level k only when the CPU has every feature the psABI names for level k,
with the operating system's state for them enabled. It builds level k's version with
exactly those features. The launcher and the code generator use the same level table.

A version has no meaning of its own. By [SEM-8](#sem-8-determinism) every version gives the
same values, failures and sites, and one build's versions take the same steps and charges, so a
run on a CPU with other levels behaves the same. Nothing a program can observe names a version, and every version has
the function's revision ([PROG-9](programs.md#prog-9-code-descriptors)).

```hirsel
const LO: Inline[u8, 16] = [0x15, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x13, 0x1A, 0x1B, 0x1B, 0x1B, 0x1A]
const HI: Inline[u8, 16] = [0x10, 0x10, 0x01, 0x02, 0x04, 0x08, 0x04, 0x08, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10]
// true when some byte of v is outside the Base64 alphabet
fn invalid(v: Simd[u8, 32]) -> bool {
    simd.any(simd.swizzle(simd.from(LO), v & simd.splat(15)) & simd.swizzle(simd.from(HI), v >> 4))
}
// versioned, though it writes no vector type: list.lanes(b, at) is a Simd[u8, 32]
fn invalid_at(b: Bytes, at: u64) -> bool { invalid(list.lanes(b, at)) }
```
```hirsel
fn sum(a: Simd[u8, 16], b: Simd[u8, 16]) -> Simd[u8, 16] { a + b }     // refused: LANG-21, use simd.wrapping_add
```
```hirsel
type Mat4: codec { c: Inline[Simd[f32, 4], 4] }                          // plain, 64 bytes, encoded as 16 f32
// m × v: each column times one lane of v, summed as (c0·x + c1·y) + (c2·z + c3·w)
fn apply(m: Mat4, v: Simd[f32, 4]) -> Simd[f32, 4] {
    let x: Simd[f32, 4] = simd.splat(simd.extract(v, 0))
    let y: Simd[f32, 4] = simd.splat(simd.extract(v, 1))
    let z: Simd[f32, 4] = simd.splat(simd.extract(v, 2))
    let w: Simd[f32, 4] = simd.splat(simd.extract(v, 3))
    simd.add(simd.add(simd.mul(m.c[0], x), simd.mul(m.c[1], y)), simd.add(simd.mul(m.c[2], z), simd.mul(m.c[3], w)))
}
// not versioned: it copies 64 bytes and reads no vector
fn first(ms: Inline[Mat4, 2]) -> Mat4 { ms[0] }
```
```hirsel
@compact(u32) type Packet { lanes: Simd[u8, 16] }                        // refused: SEM-11, a vector in region data
```
```hirsel
fn wide(v: Simd[u64, 8]) -> Simd[u64, 8] { v }                          // refused: SEM-11, 64 bytes
```
```hirsel
fn pick(t: Simd[u16, 16], i: Simd[u8, 16]) -> Simd[u16, 16] { simd.swizzle(t, i) }   // refused: SEM-11, a swizzle table of u16
```
