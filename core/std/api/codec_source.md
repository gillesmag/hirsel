# Codec schemas as source

`source(schemas)` prints Hirsel declarations for every definition
outside std in a list of descriptions, one `Module { package, module, text }` per package
and module path. One schema's source declares exactly its definitions, tombstones and
order included, so their codecs have its fingerprint; a `via` definition is declared `via`
its written type with identity `to_x` and `from_x` functions. Over several schemas of one
path, a field some schema lacks or removed is `Option[T]` and a field live in none is a
tombstone. Such a type has its own fingerprint, so `codec.resolve` refuses the older schemas
against it: a reader that wants a missing field as `None` walks the older value and builds
the new one. It returns `SourceError`: `Generic(path)` for a type with arguments outside
std, `Clash(path)` for a kind or entry type that differs between schemas, `Empty(path)` for
a sum with no variant. `type_text` prints one type expression. `tokens(list, package,
module)` prints the `schema` package's token functions for `desk@1`, one per `Token { name,
join, key, value }`: `pub fn orders() -> desk.Table[u64, Order]` returning
`desk.table("orders")`, or `desk.Index[J, K, V]` from `desk.index` when `join` is Some.
`identifiers(names)` gives the function names: a name of `a`-`z`, `0`-`9` and `_` that
does not start with a digit and is not a keyword is kept; any other has ASCII capitals
lowered and every other byte replaced by `_`, `n_` before a leading digit or an empty name,
and `_` after a keyword; a name already taken gets the first free suffix `_2`, `_3`, and
kept names are taken first.

A reader that walks an older value uses [the value walker](codec_walk.md).

[Value codec contract](codec.md)
