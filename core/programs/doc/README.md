# Canonical documents

`doc@1` stores a heterogeneous value in one byte string. A `doc.Doc` is an opaque, shareable owner with a derived `via Bytes` codec. A consumer can derive a codec for a record that contains it. Canonical byte equality gives value identity, including the distinction between integer and floating-point values and between the two floating-point zeroes.

## Wire version 1

Integers in the document are little-endian. The first byte has high nibble 1, bits 3 and 2 clear, and low bits 0, 1 or 2 for dictionary width 1, 2 or 4. The dictionary starts with its key count, one cumulative end per key, and the concatenated UTF-8 key bytes. Counts and ends have the smallest width that holds both the count and the final end. Keys are strictly ascending in unsigned byte order. Every entry occurs in the root tree. The empty string is a valid key.

| Tag in hex | Payload |
| --- | --- |
| 00, 01, 02 | Null, false, true |
| 03 | Eight binary64 bytes. The only NaN bit pattern is 7ff8000000000000. |
| 80–FF | Integer equal to tag minus A0 |
| 04–07 | Signed integer in the narrowest of 1, 2, 4 or 8 bytes, outside the inline range |
| 08 | Unsigned eight-byte integer greater than the largest signed 64-bit integer |
| 09 | Eight signed seconds and four unsigned nanoseconds accepted by `std.time.from_unix` |
| 40–7F | UTF-8 string of tag minus 40 bytes |
| 0A–0C, 0D–0F | String longer than 63 bytes, or binary value of any length. A 1-, 2- or 4-byte length precedes the data. |
| 10–12, 14–16 | Array or object. A count, the object's key IDs, cumulative child ends, and the children follow. |

A container's count and ends share the smallest width that holds them. Each end is relative to the start of that container's child bytes. Each child fills its slot exactly. Object IDs increase strictly and use the smallest width that represents the largest dictionary index. The root ends at the end of the input. The maximum depth is 128 containers. The default build limit is the Store value limit less six bytes for the schema number and the codec's Bytes length prefix. A hybrid row also pays for its other fields.

## Reading and building

`check` validates untrusted bytes and reports an `Invalid` variant with the offending byte offset. `admit` takes ownership after checking. `root(d)` borrows a document. `check_view(raw)` validates and borrows external input. `stored(raw)` checks framing and expects data written by the Doc codec. Use `row(raw)` on the result of `store.fetch_bytes` for a whole-document table. For a hybrid record, prepare `field(codec, "extra")` once and pass only a `store.CurrentRow.Current` payload to `open`. On `Older`, use `store.fetch` and borrow the decoded field.

`get` binary-searches object keys. `at` indexes an array and `member` returns an object's name and value by ordinal. `kind` and the `as_*` getters inspect a node. String and binary getters borrow their spans. `pointer` accepts RFC 6901 escapes and validates the whole path. In `each` patterns, a whole `*` token visits array elements and `~2` denotes a literal asterisk. `equivalent` compares numeric values across integer and float representations. `contains` requires all fields of an object pattern to match within the same object.

Use `builder(limits())`, then scalar, `array`, `object`, `key` and `end` calls. `binary` appends a Bytes scalar and `value` appends an existing subtree. `finish` returns a canonical owner or the first construction error. Duplicate member names report their escaped pointer. `to_doc` copies a subtree with its own dictionary.

`draft` borrows the base. A draft supports `add`, `remove`, `replace`, `move_to`, `copy_to` and `test`. `patch` takes RFC 6902 operations as a document. `merge` applies an RFC 7396 Merge Patch. `finish_edit` publishes the edited document. `patched` and `merged` combine construction, edit and finish.

## JSON and typed projections

`from_json`, `to_json` and `json_length` accept `Interop` or `Tagged`. The parser compares decoded member names within each object and reports the opening quote of the repeated name as a byte offset in `DuplicateMember(offset)`. An integer literal in range becomes an integer. Fractions and exponents round to binary64. An oversized integer rounds to binary64 in Interop and returns NumberRange in Tagged. Interop prints bytes as padded base64 and time in UTC RFC 3339. For a nonfinite float, both `json_length` and `to_json` return `NonFinite(offset)` with the tag’s byte offset in the complete document. The error requires no allocation. `pointer_at(d, offset)` renders its RFC 6901 path on demand. It accepts the start of any value in the document, including the root. Tagged uses single-member objects keyed by `$bytes`, `$time` or `$float` and doubles a leading dollar sign on ordinary member names. Doc depth counts arrays and objects in the document. Tagged scalar wrappers can bring the JSON text to depth 129. `from_json` accepts that wrapper in Tagged mode, where `std.json.parse` may return `Depth`. Finite integral floats retain a decimal point or exponent.

`shape(codec)` prepares the Interop schema for a caller's binary codec. `encode` builds a document, `decode` projects known members and `decode_exact` refuses unknown members. A typed Bytes field becomes binary. Missing record fields use their declared defaults or an optional field's None.

A typed f32 widens exactly to binary64. The f32 nearest 0.1 prints as `0.10000000149011612` in a Doc and as `0.1` in typed JSON. Narrowing the document value restores the original f32 bits. JSON Patch compares numbers after document conversion. A `test` against `2.0000000000000000000000001` therefore succeeds on `2`. The text-based `std.json.patch` retains the extra decimal digits and refuses that test.

## Store indexes

`strings`, `numbers`, `times` and `scalars` extract matching values from a path pattern. A missing or differently typed value emits no typed key. `Num` is a pair of a class byte and a 64-bit payload that orders integers and floats together. `Instant` is a pair of signed seconds and unsigned nanoseconds. Both compose with ordinary Store tuple keys.

Declare a full-document index with `store.postings(mut d, mut t, name, by)`, where `by` returns `terms(root(d), term_limits())`. Store packs up to 64 integer primary keys per term and block. An overwrite or delete updates membership in the same transaction as the document. The default caps are 512 postings, 256 encoded bytes per term and 32 KiB total per row. Array positions become wildcards in indexed paths. Classes 52 and 62 hex mark clipped strings and binary values. A row over its cap produces the single posting `("", [0xff])`. `fits` tests the caps. `candidates` visits primary keys in Store order and includes overflow and applicable clip postings. `select` fetches each candidate and rechecks containment before calling its visitor.
