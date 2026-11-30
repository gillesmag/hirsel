# Formatting

`format.field(mut out, text, width, fill, align, units)` appends text without
truncating it. Choose `ByteWidth` for UTF-8 byte counts with an ASCII fill
or `ScalarWidth` for Unicode scalar counts with any scalar fill. Use
`Left`, `Right`, or `Center`. With an odd amount of centered padding, the
right side gets the extra fill. Scalar width counts combining marks as
scalars. CLI display width is a separate calculation.

`NonAsciiFill` and `WidthOverflow` leave the output unchanged. The operation
reserves the entire suffix under the current memory limit before appending.

`format.write(mut w, "received \(count) rows")?` streams a text literal to an
`io.Out` without allocating a result string. Each expression is evaluated
once before output. The operation may wait. `WriteError.written` counts
bytes from the failing flush or direct write. A buffered suffix remains
available through `io.pending`. Call `io.flush` to write pending bytes.

See [SEM-3](../../../docs/spec/semantics.md#sem-3-text) for supported fields
and format specifications.
