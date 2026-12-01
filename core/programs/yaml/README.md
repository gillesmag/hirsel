# YAML

A YAML 1.2 reader and block-style writer for the Core Schema. The package uses
no host calls or FFI.

```hirsel
fn round_trip() -> Result[Bytes, yaml.Error] {
    let documents = yaml.parse("name: Mark McGwire\nhr: 65\n")?
    let mut out: Bytes = list.new()
    yaml.emit(mut out, documents, yaml.defaults())?
    Ok(out)
}
```

`yaml.parse` reads a whole stream into one owned `Value` tree per document.
Scalars resolve by the Core Schema: null, booleans, integers of any size as
decimal text, and binary64 floats. Aliases resolve to copies, mappings keep
source order, and a repeated key is refused. Tags outside the Core Schema are
refused. `yaml.parse_with` takes the limits: input bytes, allocated bytes,
steps and nesting depth, which is at most 64. Every refusal is a typed `Error`
with a byte offset where one applies.

`yaml.emit` appends the documents to a buffer the caller owns and builds no
intermediate text. Its output parses back to equal trees. `yaml.equal` compares
trees, including mapping order and the sign of a float zero.

## What the writer writes

One tree has one spelling. The writer takes no style options.

**Layout**

- A collection is in block style. Each nesting level indents by two spaces,
  and a sequence under a mapping key is indented like any other child.
- A collection that is a sequence item starts on the item's own line:
  `- - a` and `- key: value`. A collection that is a mapping value starts on
  the next line.
- An empty collection is `[]` or `{}`.
- With more than one document, a `---` line separates them. One document has
  no marker, and no documents write nothing.
- Every line ends with a line feed and none has trailing white space.

**Strings**

The first rule that applies decides the style.

1. A string with a line feed is a literal block scalar `|`, when every other
   character can appear in one unescaped and no line ends in a space or tab.
   The chomping indicator is `-` for no final line feed, none for one, and `+`
   for more. The indentation indicator `2` is written when the first line that
   is not empty starts with a space; at the document root, where readers
   disagree about what that indicator counts from, the string is double-quoted
   instead. A tab is written as itself only here.
2. A string that needs an escape is double-quoted on one line. The escapes are
   `\"`, `\\`, the named ones (`\0 \a \b \t \n \v \f \r \e`, `\N`, `\L`, `\P`)
   and otherwise `\xXX` or `\uXXXX`. They cover the C0 and C1 controls, DEL,
   the line and paragraph separators, the byte-order mark, U+FFFE and U+FFFF.
3. A string is plain when the Core Schema reads the plain form as that same
   string. That excludes the empty string; a leading or trailing space; a
   first character that is an indicator
   (``, [ ] { } # & * ! | > ' " % @ ` ? :``, or `-` before a space or alone); a
   start of `---` or `...`; `: ` or ` #` anywhere, or a final `:`; and every
   spelling of null, a boolean, an integer or a float.
   The YAML 1.1 words `yes no on off` in their three cases, `<<` and `=` are
   excluded too, so a YAML 1.1 reader also sees a string.
4. Any other string is single-quoted, with `'` doubled.

Folded scalars `>` are never written. Folding does not round-trip lines that
start with a space, and a long line reads better unbroken than refolded.

**Other scalars**

- `null`, `true` and `false`.
- An integer is its decimal digits, with `-` when negative.
- A float is its shortest digits that parse back to the same value, always
  with a fraction: `1.0`, `0.5`, `-0.0`. Magnitudes below 1e-6 and from 1e16
  use an exponent with a sign, as in `1.5e-7` and `1.0e+16`. The others are
  `.inf`, `-.inf` and `.nan`.

**Keys**

- A scalar key is written on one line by the rules above, with a string that
  has a line feed double-quoted.
- A key that is a collection, or whose one-line form is longer than 1,024
  bytes, uses the explicit form: `? key` and then `: value` on the next line.

**Refusals**

`emit` returns `InvalidValue` for a tree no YAML text parses to: an integer
that is not canonical decimal, a NaN other than the one `parse` produces, or a
mapping with a repeated key. It returns `DepthLimit` past `limits.depth` and
`InputLimit` when the appended text is longer than `limits.input_bytes`, so
what it writes parses under the same limits. The step and allocation limits
apply to parsing only. An `Error` leaves the buffer as it was.

## Conformance

`hirsel test core/programs/yaml --libraries core` runs the
[YAML Test Suite](VECTORS.md) and the writer laws: every accepted suite tree
and 400 seeded trees of hostile strings are written and read back, and a table
of trees checks the exact bytes against the specification.
