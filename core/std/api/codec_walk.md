# Codec value walker

`codec_walk.walk(s, expr, at, b, mut pos, visit)` reads one value
of the type at `at` in `expr` (`codec.schema_root(s)` or a `codec.schema_definition`) from `pos` in b
and calls `visit` with each `Step` in value order: `Scalar(op, at)` for an atom or String,
`Blob(lo, hi)` for a `List[u8]`, `Absent` for None, and `Items(n)`, `Pairs(n)`, `Present`,
`Outcome(ok)`, `Group(n)`, `Record(def, n)` and `Variant(def, at, width)`, which a `Close`
ends. Each live record field is a `Field(def, at)` before its value; a removed field takes
no bytes and is not visited. A name's `at` is in `codec.schema_definition(s, def)`, read with
`codec.take_string`. The walk checks what `decode` checks, so it reads a value under any schema a
store keeps (`codec.restore_schema` over the catalog's bytes) without the type that wrote it. It
returns `Walked[E]`: `Malformed(codec.DecodeError)`, including `Invalid` at the tag of a removed
variant and at a value nested more than 256 deep, or `Stopped(e)` when `visit` returned
`Error(e)`. `skip_value` walks with no visitor. [Typed JSON](json.md)'s `write_walked`,
`sim.trace` and `doc` fields are its callers.

The walker itself allocates no heap storage. For each Map entry it compares the key
bytes in place against earlier entries. A Map with all distinct keys can require
quadratically many comparisons. A visitor passed to `walk` may allocate on its own.

[Value codec contract](codec.md)
