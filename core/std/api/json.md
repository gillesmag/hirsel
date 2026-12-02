# Json

[API overview](../API.md). [Operations and contracts](../json.hirsel).

`std.json` is the matched json workload's library: the compact document
(`Json`, `Member`), its exact sizing pass (`size`), `parse` in one reservation, and the object
key index (`ObjectIndex`: `index`, `get`, `shown`). Walking and positional access use core's
`match`, `seq.len` and `indexed.get`. A key or a Str is read through `text.as_string`.
`text.as_string` also borrows a number's spelling.

`size` checks the input once and computes the exact budget for `parse`. The
parser reserves that many bytes once and writes every value at its final offset.
For an input of n bytes, the document takes at most floor((13n - 1) / 2) bytes.
Each nested array pair can add 13 bytes. Whitespace and escapes lower the ratio.
A document larger than 2^32 - 1 bytes returns `Error(Build(Overflow))`.

`has_duplicates` checks the index for repeated decoded keys. `as_text` borrows
the decoded text from a string node without allocating. `as_i64` and
`as_u64` read canonical decimal integer nodes in range. `as_f64` reads a
numeric node as a finite binary64. `pointer` resolves an RFC 6901 JSON Pointer
to a view of the selected node. The empty pointer selects the root. Invalid
pointers, missing paths and ambiguous duplicate keys return None.

## JSON for codec types

Use `json.typed()` with a result type of `Result[json.Format[T], json.TypedError]`
to prepare a format once. T must have a codec. Preparation refuses options
whose element already admits `null`, lists with zero-byte elements,
maps with zero-byte entries, and schema cycles that can recur without consuming
a codec byte. A schema refusal includes the relevant codec opcode.
`Format[T]` is shareable and sendable. Cloning it shares the prepared plan
without copying the schema and shapes.

`decode_typed(format, take input, byte_limit)` reads one UTF-8 JSON value.
The byte bound covers decoding scratch and allocations made by T's decoder.
Record members may arrive in any order. Absent fields use their declared
defaults, or None for optional fields. The decoder refuses duplicate and
unknown members. The codec's decoder still enforces `via` validation and
duplicate map keys. An input refusal gives a byte offset and an RFC 6901
JSON Pointer. The empty path denotes the root. `Capacity` reports refusal to
enter the byte bound. A refused allocation inside the bound raises Capacity.
`LengthOverflow` reports a count that the codec cannot represent.

Both profiles encode a tuple as a JSON array in element order. The array
must have exactly the tuple's arity, including for a one-element tuple.
An arity mismatch returns `Input` with `ExpectedValue`. An invalid element
uses that element type's input error, with its index in the JSON Pointer.

`from_string(format, input, byte_limit)` applies the same bound to a borrowed
String. `from_string_in_scope(format, input)` uses the caller's current
allocation budget and raises Capacity if that budget refuses an allocation.

`encode_typed` writes T's codec bytes into reusable caller-owned scratch.
It measures the JSON, calls the supplied length callback, then streams the JSON
bytes to the sink. For a value already encoded by the codec, use `typed_length`
and `write_typed`. Both passes use a fixed 64-entry traversal stack and allocate
no heap storage. A sink refusal can leave a prefix. The length pass refuses
nesting over 64 before any output is sent.

`push_typed(mut out, format, value, mut scratch)` measures the value and
reserves room for all of it before appending the JSON text to `out`. The
appended length is `typed_length` of the value's codec bytes. An error leaves
`out` at its entry length. `scratch` holds the codec bytes; its contents are
unspecified on entry and exit. A caller that wants a fresh String writes
`let mut text = string.new()` and passes it.

`encode_wire(mut out, format, value)` appends the value's codec bytes to
`out` and returns a shared reference to the prepared plan for the measured
wire writer. An error leaves `out` at its entry length.
`wire_value_length(plan, root, bytes, mut offset)` measures the JSON for a
single codec value and advances the offset past it. Use it for a value embedded
in a larger encoding.
Use [`http.response_typed`](http.md) to send a typed JSON response.

`write_walked(s, binary, mut out)` appends the `typed()` JSON of one value of
`s`'s root type, read by [`codec_walk.walk`](codec_walk.md) from the description alone.
It renders a value written under any schema a store keeps, from
`codec.restore_schema` over the stored schema bytes, with no type in scope.
For a type's own bytes it equals what the typed writer prints for that type;
a field the schema removed or lacks is absent. It refuses nesting over 64 with
`DepthLimit`, bytes that are not a value with `Binary`, and bytes after the
value with `Binary(Trailing)`. On an error `out` holds a prefix.

The `typed()` format follows the
[HTTP JSON lexical rules](../../../docs/spec/http.md#b-4-lexical-forms-json-path-and-query).
In particular, 64-bit integers are strings, Bytes use padded base64, and maps
are arrays of pairs in insertion order. Records are written in declaration
order. The writer uses `\u00XX` for control characters and shortest round-trip
decimal digits at the original float width. It preserves negative zero.
Named nonfinite values are JSON strings.

Use `json.interop()` to prepare the external-API profile for T. It uses the
same 64-container limit, including containers in ignored record members.
Records skip unknown members and reject duplicate names, including escaped
spellings and duplicate names inside skipped values. Result member names and
sum variant names remain strict. Records omit fields whose value is None.

`i64` and `u64` use bare exact decimals. `Map[String, V]` uses a JSON object,
preserves insertion order on write and wire order on read, and rejects
duplicate names. Floats must be finite. Measurement returns
`TypedWriteError.NonFinite` before emitting any output.

## JSON Schema

`json.schema(mut out, format, annotations)` appends a JSON Schema draft
2020-12 document to Bytes. Use an empty list to omit descriptions.
Each annotation pairs an RFC 6901 JSON Pointer to a schema object with its
description. For example, `""` selects the root and `"/properties/query"`
selects the schema for the record's `query` field. Escape `~` as `~0` and
`/` as `~1` in path segments. If a pointer does not select a schema object or
appears twice, the call returns `UnknownAnnotation` or `DuplicateAnnotation`
and leaves `out` intact.

Record schemas from `typed()` set `additionalProperties` to false. Its decoder
rejects extra members. Record schemas from `interop()` omit
`additionalProperties`, and its decoder skips extra members. Fields with a
declared default and optional fields may be absent. Unit variants are tag
strings. Payload variants are single-member objects keyed by the tag, and
multi-field payloads are fixed-length arrays in declaration order. A Result
uses an `ok` or `error` member. Tuple schemas use `prefixItems` and fix
`minItems` and `maxItems` to the tuple arity. Recursive and shared shapes use
local references. A pointer to a reference can give that occurrence its own
description.

The schema describes parsed JSON values. The decoder also checks the input's
number spellings, finite float conversion, duplicate members and map keys,
nesting and allocation limits, and codec `via` constraints.

## Documents, callback readers and writers

`json.push_quoted(mut out, value)` appends one escaped JSON string, including
quotes, to a String. `json.append_quoted` writes the same bytes to a Bytes buffer.

Use `decode` to read one complete value into an owned type. Compose
`record_of` for object members and `list_of(mut out, s, mut c, item)` for
arrays: it appends each decoded element to `out`. `peek` reports the
next `ValueKind` without advancing the cursor. `read_bool` reads a boolean.
`read_string(mut out, s, mut c)` appends a decoded string to `out`. An error
from `list_of` or `read_string` leaves `out` at its entry length. `read_i64` and `read_u64` require canonical
decimal integers in range. These readers report `WrongKind` at a different
value kind, and the integer readers report `IntegerRange` on overflow.
`read_f64` reads finite floating-point numbers. `read_option` consumes null as
None and calls the supplied reader for other values. `read_raw` consumes one
value and returns its exact spelling as a view of the input, excluding
surrounding whitespace.

A record reader receives decoded keys in their input order and
chooses which fields to keep. It calls `skip_value` for unknown fields to
check their syntax without building a DOM.

`size` and `parse` allow up to 128 nested arrays and objects, counting the
root container as one. `skip_value` applies the same limit to the value it
skips. A 129th container returns `Error(Depth)`. The sizing pass checks the
limit before `parse` admits or writes the document. The threshold follows
[serde_json's default recursion limit](https://github.com/serde-rs/json/blob/f51fa15a7015c7d02817a46d2db44c899a0016e8/src/de.rs#L63).

Use `write` to serialize one value directly into a caller-owned `String`.
The callback receives the formatting state and the output as a `mut String`
parameter. Pass both to each writer operation and nested callback. Call
`write_member` before each object value and `element` before each array
value. Pretty mode indents two spaces for each level.

For scalar object members, call `field_string`, `field_i64`, `field_u64`,
`field_f64` or `field_bool` with the writer, mutable output, mutable
`Items`, key and value. Each operation writes the separator, escaped
key, colon and the value's JSON spelling. Compact output can reserve and
append an unescaped key with its punctuation in one operation.

`write_u64(w: json.Writer, mut out: String, value: u64) -> ()` appends an
unsigned decimal. Like `write_i64`, it raises Capacity if output growth is
refused. `write_raw` returns `Result[(), Error]`. It checks that its input
contains one complete JSON value under the same checks as `size`, then
appends it verbatim. A validation error leaves the output intact.

Each completed append stays in the output if a later append refuses
Capacity. A quoted string appends its opening quote, each unescaped run
or escape, and its closing quote as separate requests. An object member
writes its key this way before appending the colon.

## JSON Patch

`std.json.patch(r, input, operations)` applies an RFC 6902 array in order.
Its `add`, `remove`, `replace`, `move`, `copy` and `test` operations take
RFC 6901 pointers. The empty pointer addresses the root. Array additions
insert before the given index or append at the array length or `-`.
A move resolves its destination after removing the source.

The function borrows both inputs. It edits a private tree and publishes the
result into `r` after all operations have succeeded. `Ok(None)` represents
a removed root, and a later root add can restore a document in the same
patch. An error publishes nothing. Operation errors carry a zero-based index.
An operation can have extra fields. Duplicate required fields and paths to
ambiguous object members fail.

The `test` operation compares numbers by exact decimal value, strings by
decoded code points, arrays in order, and objects by their uniquely named
members in any order. Results keep number spellings, object member order and
the JSON document's nesting limit. Working allocations include the editable
tree, copies requested by the patch, and a serialization of the final result.
