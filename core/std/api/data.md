# data

`data.witness("orders_v1")` binds a literal module alias to the concrete record in its expected type, such as `data.Witness[Site]`. The compiler follows the record's declarations and supplies its descriptor and construction layout.

`data.decode(witness, input, limits)` reads one qualified record through the end of the borrowed bytes. It returns an owned `Result[T, data.Report]`. Lists and maps retain document order. Missing optional fields take `None` and omitted scalar fields take their declared defaults.

`data.Limits` bounds input bytes, nesting depth, syntax nodes, collection length, decoded payload bytes, key comparison bytes and diagnostics. An invalid document returns ordered issues. Each issue gives a code, a message, a schema field path and a primary origin with a half-open byte range. A duplicate identifies the first label or key as its related origin. An absent field points to the insertion position before the record's closing delimiter. A declared scalar default and an omitted option have distinct origin roles.

Unknown labels within a record appear in key order. Other field checks follow declaration order. Lists and maps follow document order. A report retains at most `limits.diagnostics` issues. One further issue sets `truncated`. At zero a valid document succeeds and an invalid one returns `Limit("diagnostics")` with an empty issue list. A hard read limit returns its name and any issues already retained. The node allowance bounds indexed occurrences, including defaults. The decoded-byte allowance covers retained issue storage and schema paths as well as decoded payloads. Use `data.format(report)` for text output.

Task byte and step bounds apply to decoding. A failed admission raises `Capacity`. A step refusal reaches the current step bound. Both release the decoder's scratch space and any partially constructed result.

A type declares one validator with `@validate(function)`. The function is in the declaring module and has the signature `fn(value: T, mut check: data.Check[T])`, with no result and no `waits`. `data.Check[T]` is the scoped issue sink of one invocation. Only the reader makes one.

`data.path(value, "field.inner")` names a place below the value under validation: dot-separated field names, a case name followed by a payload field name or slot, or a tuple slot. An option is entered without a step and the empty selector names the value itself. `data.path_at(value, "hosts.[].low", i)` fills the one `[]` step with the ordinal of a list element or map entry, in document order. The compiler checks each literal selector against `T`, so a renamed field fails the schema. A `data.Place[T]` borrows the value, so it lives no longer than the invocation, and only a place of `T` files an issue in a `data.Check[T]`.

`data.issue(mut check, code, message, primary, related)` rejects the document with one issue. It fails past the document's diagnostic limit, which ends validation.

A validator and every function it reaches run on the value alone. The compiler refuses one that reaches a function on the closed list, a foreign function, a host operation, a granted authority, a wait, `isolate`, a `bound` scope or a function value whose target it cannot name. A witness of a type with a validator is not built yet.
