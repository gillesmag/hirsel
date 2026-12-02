# Telemetry

[API overview](../API.md). [Operations and contracts](../telemetry.hirsel).

`telemetry` is the app surface over the telemetry sink
([CAP-11](../../../docs/spec/capabilities.md#cap-11-the-telemetry-sink)). The module extends
core's `telemetry`, so its names are written bare: `telemetry.event`. Core has the four
sink operations `emit`, `open`, `close` and `add`; this module adds trace context,
registered names, counters keyed by a closed type and point events. Every call that writes
returns `()` whatever the sink did: a program cannot tell a kept record from a dropped one,
or a present sink from an absent one.

## Types

```
pub type Level: key = Debug | Info | Warn | Error
pub type SpanKind: key = Internal | Server | Client | Producer | Consumer
pub type Status: key = Unset | Succeeded | Failed
pub opaque type Context: codec + key + send        // trace id 16, span id 8, flags 1: 25 plain bytes
pub type ContextError: key = ZeroTrace | ZeroSpan
pub opaque type Scope               // the Telemetry capability and an Option[Context]
pub opaque type Disclosed           // run-time text, made only by `disclose`
pub type Field = Bool(bool) | Int(i64) | Uint(u64) | Float(f64) | Label(Name) | Text(Disclosed)
pub type Block { name: Name, first: telemetry.Cell, cells: u32 }
pub opaque type Names               // registered texts and counter blocks
```

`Name`, `SpanId`, `Cell` and `Counter[D: key] { name: Name, first: Cell }` are core's. `Cell` is written `telemetry.Cell`, beside the
prelude's `Cell[T]`.

## Operations

```
pub fn context(trace_hi: u64, trace_lo: u64, span: u64, bits: u8) -> Result[Context, ContextError] noalloc
pub fn from_w3c(b: Inline[u8, 25]) -> Result[Context, ContextError] noalloc
pub fn w3c(x: Context) -> Inline[u8, 25] noalloc
pub fn trace_id(x: Context) -> (u64, u64) noalloc
pub fn span_id(x: Context) -> SpanId noalloc
pub fn flags(x: Context) -> u8 noalloc
pub fn failed(n: Name) -> Name noalloc
pub fn scope(t: Telemetry, at: Option[Context]) -> Scope noalloc
pub fn sink(s: Scope) -> Telemetry noalloc
pub fn current(s: Scope) -> Option[Context] noalloc
pub fn disclose(s: View[String]) -> Disclosed
pub fn names() -> Names
pub fn name(mut r: Names, s: String) -> Name
pub fn counter[D: key](mut r: Names, s: String) -> Counter[D]
pub fn texts(r: Names) -> View[List[String]] in r
pub fn blocks(r: Names) -> View[List[Block]] in r
pub fn cells(r: Names) -> u32
pub fn count[D: key](s: Scope, c: Counter[D], dim: D, n: u64) noalloc
pub fn event(s: Scope, level: Level, id: Name, fields: View[List[Field]]) noalloc
pub fn annotate(s: Scope, key: Name, value: Field) noalloc
```

```hirsel
type Outcome: key = Served | Refused

fn register(mut r: telemetry.Names) -> (telemetry.Name, telemetry.Counter[Outcome]) {
    (telemetry.name(mut r, "cart.checkout"), telemetry.counter(mut r, "cart.requests"))
}

fn checkout(s: telemetry.Scope, done: telemetry.Name, requests: telemetry.Counter[Outcome],
    items: u64, coupon: String) {
    telemetry.count(s, requests, Served, 1)
    let mut fields: List[telemetry.Field] = list.new()
    list.push(mut fields, Uint(items))
    list.push(mut fields, Text(telemetry.disclose(view coupon)))
    telemetry.event(s, Info, done, view fields)
}
```

## Decisions

- **Context.** A `Context` is the 25 bytes W3C Trace Context orders: the 16-byte trace id,
  the 8-byte span id and the flags byte, each id in network order. `context` builds one
  from words, the trace id as (hi, lo); `from_w3c` and `w3c` convert the whole 25 bytes.
  An all-zero trace id (`ZeroTrace`) or span id (`ZeroSpan`) is refused, so no `Context`
  holds one and 25 zero bytes can stand for "no context". Bit 0 of the flags is W3C's
  sampled flag; the other bits are carried unread. `span_id` is the span's 8 bytes read in
  network order as one word, the `SpanId` the sink's `open` and `close` take.
- **Scope.** A `Scope` is the `Telemetry` capability with the context its records carry,
  or `None` outside any trace. Context rides this value; there is no ambient state.
  Whoever holds a `Telemetry` can make a scope, and nothing else can.
- **Names.** A `Names` registry numbers texts from 0 in registration order. `name`
  returns the id a text already has. Registration is for start-up: `name` searches the
  registry, so it costs O(names) and allocates. A record carries only the `u32` id.
  `failed(n)` is `n` with bit 31 set, which marks a record that reports a failed status:
  the sink keeps part of its ring for those. Ids stay below 2^31.
- **Counters.** `counter[D]` reserves one cell for each variant of `D`, after the cells
  already given out, and `count` adds to the cell whose ordinal is that of `dim`'s
  outermost variant in declaration order. A variant's payload does not pick the cell, so
  the block has a fixed size and no cardinality to bound; use a type whose variants hold
  nothing. A `D` with no variants has one cell. `blocks` lists each counter's name, first
  cell and cell count for whoever exports them. An update is never dropped.
- **Annotations.** `annotate` adds one keyed field to the wide record of the span the
  scope's context names: one record under `key` in the event layout, level byte 4, one
  field. The Runner's transact and query handles give a scope naming the attempt's span,
  so a rerun attempt's fields stay with that attempt and never reach the call's record.
  Nothing is buffered in the run and nothing is charged to the attempt's `n`: the record goes
  to the sink when `annotate` is called, so a reader joins it to the attempt by span id. (A
  buffer held by the transaction would put telemetry state and a `mut` borrow on every `Tx`.)
- **Events.** `event` appends one point record. There is no span call: an interval the
  runtime does not already bound is two events. There is no `enabled`: a program cannot
  ask whether anything listens.
- **Fields.** Fields are positional; the name fixes their meaning. `Field` has no case
  that holds bytes, and its only text case holds a `Disclosed`.
- **Secrets.** A `String`, `Bytes`, `Secret` or `HeaderValue` is not a `Field` and cannot
  become one by conversion: `Field` is closed and has no generic payload. Run-time text
  enters only through `disclose`, so every disclosure is one call a reader or a policy can
  find by name. `disclose` cannot know what its argument holds: a program that discloses
  an unsealed token has leaked it.

## Event record

`event` passes the sink one plain record of 64 bytes when the packed event fits and 240
otherwise; unused bytes are zero. An `Error` event is emitted under `failed(name)`.

| Offset | Bytes | Meaning |
|---|---|---|
| 0 | 1 | Level: 0 `Debug`, 1 `Info`, 2 `Warn`, 3 `Error`; 4 marks an `annotate` record. |
| 1 | 1 | Fields kept. |
| 2 | 1 | Fields dropped, saturating at 255. |
| 3 | 25 | The scope's context in W3C order, or zeros for `None`. |
| 28 | | The kept fields in order. |

Each field is a tag byte and a payload: 0 `Bool`, one byte 0 or 1; 1 `Int`, 2 `Uint` and
3 `Float`, eight bytes little-endian (`Float` as its IEEE 754 bits); 4 `Label`, the id in
four bytes little-endian; 5 `Text`, a length byte and that many UTF-8 bytes; 6 a `Text`
cut to fit, in the same shape. A field that does not fit whole is dropped together with
every field after it, so kept fields keep their positions. A `Text` that does not fit is
first cut at the last character boundary that fits, written with tag 6, and ends the
record. At most 255 fields are kept.

- **Authority.** `event`, `annotate` and `count` write through the scope's `Telemetry`. Everything
  else needs none.
- **Failures.** `context` and `from_w3c` return `ContextError`. `name` and `counter`
  raise `Capacity` on a refused allocation and fail past 2^31 names or 2^32 cells.
  `event`, `annotate` and `count` do not fail.
- **Charging.** `event`, `annotate` and `count` are `noalloc`, charge no limit and take no scheduler
  turn. `disclose` admits a copy of its text; the registry admits its texts and blocks.
- **Replay.** Nothing here passes a replay point: the sink returns nothing to the run.

## Left out

Spans opened by app code and the scope an entry's handle gives (the Runner's: RUNNER-SPEC
§Telemetry), `traceparent` text, `tracestate`, sampling decisions, export.
