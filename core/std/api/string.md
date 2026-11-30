# String

[API overview](../API.md). [Operations and contracts](../string.hirsel).

This module extends core's UTF-8 String operations. A String owns a Bytes
block; literals use static storage and copy on their first growth. Positions are
byte offsets, and equality, ordering and hashing use bytes without normalization.
Cutting helpers return anchored views without allocation and freeze their source.
Allocation and growth use the underlying list rules. Copying is explicit through
`string.from` or clone.

`string.view_utf8(b)` checks a byte span in O(len) time. It returns a borrowed
string over the same bytes on success and `None` for invalid UTF-8.

`string.find` returns the first matching byte offset at or after the given start.
It allocates nothing and takes O(remaining bytes + pattern bytes) in the worst case.
`string.contains` uses the same search from byte zero. An empty pattern always matches.

`string.split_once` splits at the first match and `string.rsplit_once` at the last
matching start, including overlaps. An empty separator splits at the start or
end respectively. Both views borrow the input string. `string.trim` borrows the
span left after removing Unicode White_Space scalars from both ends.

`string.each_line` visits the same spans as `string.next_line`. LF and CRLF end a
line, a lone CR stays in its line, and a final line ending adds no empty line.
`string.next_split` treats a trailing separator as a final empty piece.

`string.push_upper`, `string.push_lower`, `string.to_upper` and `string.to_lower` apply full Unicode 18.0.0 case mappings to each scalar.

`string.case_fold` applies Unicode 18.0.0 default full case folding to each scalar.
`string.eq_ignore_case` compares the resulting UTF-8 bytes. For example, `"Straße"`
and `"STRASSE"` compare equal, while `"I"` and `"ı"` compare unequal.
[Unicode text specification](../../../docs/spec/unicode.md).

`string.normalize(s, form)` returns a string in the chosen Unicode
normalization form. `string.NormalizationForm` has variants `NFC`, `NFD`,
`NFKC` and `NFKD`. The canonical forms can expand to three times the input's
UTF-8 byte length, and the compatibility forms to eleven times. The operation
can raise Capacity for the result or scratch storage used to order combining marks.

`string.join(parts, sep)` measures the total UTF-8 byte length with checked
arithmetic and creates an owned string with that capacity. `string.join_into`
reserves space for the measured suffix and appends it to the existing string.
Both insert separators between adjacent parts, including empty parts. An empty
separator concatenates the parts, and an empty list contributes no bytes.

`string.join_with` calls a scoped producer once with a scoped consumer. Each
consumer call borrows the item for that call and inserts the separator after
the first item. The destination grows as items arrive. A failure can leave an
appended prefix.

`string.replace(s, pat, replacement)` replaces every leftmost non-overlapping
match of `pat`. An empty pattern inserts `replacement` at every UTF-8 scalar
boundary, including the start and end. It returns an owned string and can
raise Capacity.
