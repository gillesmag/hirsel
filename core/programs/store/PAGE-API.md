# Store page modules

These modules implement Store's page layout (STORE-SPEC AP3, AP8, AP13, AP20). They are part of
the `store` package, not `std`.

## `page_layout`

The page and blob payload layouts, validation rules, private edits, sealing
and sorted bulk build are specified in the
[Store page layout specification](STORE-SPEC.md#112-pages).

`diff_leaves` compares resident leaves of a row tree starting at two slot
positions. It skips rows with equal keys and value bytes without allocating.
It returns the first differing slots and their key order, or no order when
one leaf is exhausted.

`apply_sorted_batch` merges strictly increasing, distinct edits into a
resident row tree. An edit can carry the expected prior value length plus
one, with zero for an absent row. A prior mismatch refuses the batch
before the root is replaced.

`pop_edge_with_empty` removes the least or greatest encoded row of a resident row tree in one descent. It appends the row's key to the caller's buffer and returns the shared value, or `None` if the tree is empty. An error leaves the buffer at its entry length. It uses the caller's stamp-zero leaf if the tree becomes empty.

Functions that produce a key or an encoding append it to a caller-owned `mut out: Bytes` and never
read or clear what it already holds: `encode_ptr`, `encode_ref`, `encode_blob`, `separator`,
`key_at`, `extreme_key` and `cursor_next_key`, and `page_walk`'s `key`, `subtree_high` and
`diff_position`. A refusal (`Error`, `false` or `None`) leaves `out` at its entry length.
`put_ptr` overwrites a pointer in place at a given offset, for descriptors that already hold one.
The fixed-width pointer and reference encodings are sinks, not `Inline` values, because their
callers either append them to a record or patch them into one, and core has no Inline-to-List copy
at an offset.

`visit_recent_leaves` walks a resident row tree in key order. For each nonempty
leaf whose stamp meets the watermark, it supplies the leaf and its first row's
rank. It skips older subtrees. The caller supplies a tree whose ancestors of
qualifying leaves also meet the watermark.

`leaf_at_rank` borrows the leaf containing the given zero-based row rank. It
returns `None` when the rank is out of range or the route reaches a Cold page.

## `page_descriptor`

The fixed fields of a collection-map value. `fields` reads a value inside a
page image and `collection_descriptor` reads a value obtained from the tree.
Both reject unknown collection kinds and residency tags. `set_collection_residency`
updates the residency byte of an existing descriptor.

## `page_inline`

The page editor uses `leaf_fit` to check an inline row against a canonical leaf and calculate its slot, encoded size and row charge. A same-width replacement records the value offset. Other changes record the space that the caller must reserve before applying the edit.

`write` applies a fit to the original leaf bytes with the same key and value. `canonical_space` shifts the entries and slot directory in a reserved buffer and returns the new entry offset. The caller supplies the checked slot, old entry size, new entry size and final image size.

`leaf_key_parts` borrows the common prefix and suffix at a valid leaf slot.

`row_path` combines a leaf route with a slot in that leaf. Each route
digit holds one plus its ancestor slot, with the root at the low end and a
terminal digit of 1 marking the leaf. An unavailable route is zero.

`matches_key` compares the complete key with the prefix and suffix at a leaf
slot. `read_row` returns borrowed bytes for inline and resident values, or the
stored BLOB reference when the caller must resolve the body.

## `page_walk`

A sorted walk over a resident `page_layout` tree that can take a complete
remaining subtree at once. `begin` starts at the smallest key and `seek` at an
inclusive lower bound, keeping whole subtrees after the seek path. While the
walk stands on a whole subtree, `subtree`, `subtree_high` and `subtree_charge`
describe it, `expand` descends into it and `next` passes over it; on a row,
`key`, `value`, `blob_stamp` and `owned_value` read it and `next` advances.
`collection` reads the child a collection-map row names. Every page the walk
reaches must be resident: a Cold child fails.

`diff_position` locates the next differing row of two walks before an
optional exclusive upper bound, appends its key to `out` and returns the order. It skips whole subtrees with matching stamps
and skips equal rows within leaves. Collection-map rows still require the
caller's descriptor comparison.
