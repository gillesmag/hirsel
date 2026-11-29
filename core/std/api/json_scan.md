# json_scan

Byte scanning for JSON strings. `string_blocks` advances over complete 32-byte
blocks until it reaches a quote, backslash, or control byte. `string_word_prefix`
returns the number of bytes before the first such byte in the eight-byte word at
the supplied offset. Both operations take a byte offset into the input.
