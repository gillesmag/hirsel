# Map

[API overview](../API.md). [Operations and contracts](../map.hirsel).

This module extends core's Map operations with membership and plain-value
helpers. The insertion-ordered representation has one capacity-sized storage
block and an index with twice the entry capacity. Growth doubles from four entries.
The per-run hash seed is not exposed. Iteration returns views and freezes the map.
`map.update` lends a present value after one lookup; `map.insert` inserts an absent
key, or replaces a present key's value without allocating or moving its key. See also [Set](set.md).

## Index sets

`map.index_set(source)` creates an empty set that borrows a list of keys.
`map.include_source(mut s, i)` includes the source element at `i`.
`map.include_owned(mut s, take k)` includes an owned key. Both return the key's
ordinal. The first occurrence of each distinct key receives the next ordinal
in insertion order. Ordinals are dense in `0 .. map.index_len(s)` and stable
for the set's lifetime.

`map.index_of(s, k)` returns the ordinal of a present key. `map.key_at(s, i)`
returns a view of the key at ordinal `i` in constant time. Each returns `None`
when its argument has no corresponding entry.
