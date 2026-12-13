# Small-class table format

`hirsel run compiler/hirsel-size-class` writes the table to standard output. The
runtime embeds the checked-in copy at
`crates/hirsel-rt-kernel/src/size_class/small_classes.bin` and refuses to build
unless it passes validation and matches the pinned SHA-256.

All integers are little-endian.

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 4 | magic `HSZC` |
| 4 | 1 | schema, `1` |
| 5 | 1 | word bytes, `8` |
| 6 | 1 | alignment, `8` |
| 7 | 2 | last word index `W`, `136` |
| 9 | 2 | exceptional slot bytes, `1088` |
| 11 | `3 × (W + 1)` | rows `0..=W`: `u16` stride, `u8` bin |
| 11 + `3 × (W + 1)` | `W + 1` | bin view: the bin of each row |

Row `w` is the slab class for a block whose total size (ownership prefix, payer
word and payload) rounds up to `w` words. Row 0 is the all-zero sentinel. Strides
are multiples of the alignment, never smaller than the row's total, and
non-decreasing; a row's bin changes exactly when its stride does, and row `W` is
the exceptional 1,088-byte slot. Native layout of the decoded rows is not part of
the encoding.

To change the table, change the generator, regenerate the file, and update the
pinned digest in both the runtime validator and this package's laws.
