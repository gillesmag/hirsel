# Media types

`media_type.parse(bytes)` reads a media type and its ordered parameters.
Type, subtype and parameter names are ASCII tokens and canonicalize to
lowercase. Parameter values preserve their bytes and case. Values may be
tokens or quoted strings with backslash escapes. Parsing accepts optional
spaces or tabs around parameter separators. It refuses repeated names,
malformed quoting, and control bytes other than tab.

`media_type.parameter(media, name)` borrows a parameter value with an
ASCII case-insensitive lookup. `media_type.write(mut out, media)` appends
a validated media type, quoting empty or non-token values and escaping
quotes and backslashes. Invalid input or Capacity leaves the output
unchanged.

`parse_parameters(mut out, text)` and `write_parameter` share the parameter
grammar with Content-Disposition. The parser appends each name and value
pair to `out`, preserves name spelling and leaves repeated-name policy to its
caller; an error leaves `out` at its entry length. The writer can force
quoting.
