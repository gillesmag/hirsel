# page_inline

The page editor uses `leaf_fit` to check an inline row against a canonical leaf and calculate its slot, encoded size and row charge. A same-width replacement records the value offset. Other changes record the space that the caller must reserve before applying the edit.

`write` applies a fit to the original leaf bytes with the same key and value. `canonical_space` shifts the entries and slot directory in a reserved buffer and returns the new entry offset. The caller supplies the checked slot, old entry size, new entry size and final image size.

`leaf_key_parts` borrows the common prefix and suffix at a valid leaf slot.

`row_path` combines a leaf route with a slot in that leaf. Each route
digit holds one plus its ancestor slot, with the root at the low end and a
terminal digit of 1 marking the leaf. An unavailable route is zero.

`matches_key` compares the complete key with the prefix and suffix at a leaf
slot. `read_row` returns borrowed bytes for inline and resident values, or the
stored BLOB reference when the caller must resolve the body.
