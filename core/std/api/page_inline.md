# page_inline

The page editor uses `leaf_fit` to check an inline row against a canonical leaf and calculate its slot, encoded size and row charge. A same-width replacement records the value offset. Other changes record the space that the caller must reserve before applying the edit.

`write` applies a fit to the original leaf bytes with the same key and value. `canonical_space` shifts the entries and slot directory in a reserved buffer and returns the new entry offset. The caller supplies the checked slot, old entry size, new entry size and final image size.

`lookup_with_path` returns the borrowed row value and its location for
`page.plan_inline_row` on the same collection. The location holds up to four
16-bit slots in one word. A miss or a deeper descent uses ordinary key
search during planning. The planner checks the encoded key at a located
leaf before staging its edit.

`leaf_key_parts` borrows the common prefix and suffix at a valid leaf slot.

`row_path` combines a leaf route with a slot in that leaf. Each route
digit holds one plus its ancestor slot, with the root at the low end and a
terminal digit of 1 marking the leaf. An unavailable route is zero.
