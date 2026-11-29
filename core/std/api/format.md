# Minimum-width text fields

`format.field(mut out, text, width, fill, align, units)` appends text without
truncating it. Choose `ByteWidth` for UTF-8 byte counts with an ASCII fill
or `ScalarWidth` for Unicode scalar counts with any scalar fill. Use
`Left`, `Right`, or `Center`. With an odd amount of centered padding, the
right side gets the extra fill. Scalar width counts combining marks as
scalars. CLI display width is a separate calculation.

`NonAsciiFill` and `WidthOverflow` leave the output unchanged. The operation
reserves the entire suffix under the current memory limit before appending.
Language format strings remain reserved.
