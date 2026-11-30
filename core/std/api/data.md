# data

`data.witness("orders_v1")` binds a literal module alias to the concrete record in its expected type, such as `data.Witness[Site]`. The compiler follows the record's declarations and supplies its descriptor and construction layout.

`data.decode(witness, input, limits)` reads one qualified record through the end of the borrowed bytes. It returns an owned `Result[T, data.Report]`. Lists and maps retain document order. Missing optional fields take `None` and omitted scalar fields take their declared defaults.

`data.Limits` bounds input bytes, nesting depth, syntax nodes, collection length, decoded payload bytes, key comparison bytes and diagnostics. An invalid document returns ordered issues. Each issue gives a code, a message, a schema field path and a primary origin with a half-open byte range. A duplicate identifies the first label or key as its related origin. An absent field points to the insertion position before the record's closing delimiter. A declared scalar default and an omitted option have distinct origin roles.

Unknown labels within a record appear in key order. Other field checks follow declaration order. Lists and maps follow document order. A report retains at most `limits.diagnostics` issues. One further issue sets `truncated`. At zero a valid document succeeds and an invalid one returns `Limit("diagnostics")` with an empty issue list. A hard read limit returns its name and any issues already retained. The node allowance bounds indexed occurrences, including defaults. The decoded-byte allowance covers retained issue storage and schema paths as well as decoded payloads. Use `data.format(report)` for text output.

Task byte and step bounds apply to decoding. A failed admission raises `Capacity`. A step refusal reaches the current step bound. Both release the decoder's scratch space and any partially constructed result.
