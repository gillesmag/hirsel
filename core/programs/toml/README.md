# toml

A TOML 1.0.0 parser and emitter for Hirsel. It needs no capability, refuses bad input
with typed errors, and bounds every call by input size, nesting depth and steps.

```hirsel
fn round_trip() -> Result[Bytes, toml.Error] {
    let doc = toml.parse(b"[server]\nport = 8080\n", toml.limits())?
    let mut out: Bytes = list.new()
    toml.serialize(mut out, doc, toml.limits())?
    Ok(out)
}
```

- `parse(input, limits)` reads UTF-8 TOML (a leading BOM is accepted) into a `Document`.
- `value`, `child` and `equal` read and compare documents.
- `new`, `insert` and `append` build a document from scratch.
- `serialize(mut out, doc, limits)` appends the document to `out`. On failure, `out` is
  left as it was.

Both directions pass every TOML 1.0.0 vector in toml-test: 208 valid documents, 509
invalid ones, and toml-test's encoder check over all 208 expectations (see
[VECTORS.md](VECTORS.md)).

## Output

`serialize` writes the form a person would write. It has no style options: a value that
has more than one legal spelling always gets the one picked by these rules.

**Structure.** Each table writes its key/value lines first, then its sub-tables and arrays
of tables, in document order. The root's lines come before any header.
- A table value becomes a `[a.b]` section.
- An array whose items are all tables becomes one `[[a]]` block per item.
- A table that holds nothing but sub-tables and arrays of tables has no header of its own,
  because the headers below it imply it. An empty table still gets `[a]`.
- Inline tables `{ k = v }` appear only where TOML requires them: inside an array that
  also holds something other than tables.
- Each header is preceded by one blank line, except at the start of the output.

**Keys** are written bare when they are non-empty and every byte is `A-Za-z0-9_-`.
Otherwise they are quoted as basic strings with minimal escapes. Dotted keys are never
written; the header path does that job.

**Strings.** The first matching rule wins:

| Value | Written as |
|---|---|
| one line, no `"`, `\` or control character | `"basic"` |
| one line, no `'` or control character | `'literal'`, e.g. `'C:\Users\x'`, `'\d+'` |
| any other single-line value | `"basic"` with escapes |
| has a line feed, no `\`, control character or run of three `"` | `"""` multiline basic |
| has a line feed, no control character or run of three `'` | `'''` multiline literal |
| any other multiline value | `"""` multiline basic with escapes |

Tab is never escaped. Line feed is written raw in multiline strings. Escapes use
`\\ \" \b \f \n \r` and `\u00XX` for the remaining control characters. A `"` is escaped
in a multiline string only where it would be the third of a run. A multiline string
always starts with a line break after its opening delimiter, which the parser drops.

**Numbers.** Integers are written in decimal. Floats use the shortest digits that read
back to the same binary64. Integral values keep `.0`, magnitudes below `1e-5` or from
`1e16` up use an exponent (`1e+300`), and the special values are `inf`, `-inf` and `nan`.
`-0.0` keeps its sign.

**Dates and times** use RFC 3339 in the kind they were given:
- `1979-05-27T07:32:00Z`, with `Z` for `+00:00` and `-00:00` kept as written;
- `1979-05-27T07:32:00.5` for a local date-time;
- `1979-05-27` for a local date;
- `07:32:00` for a local time.

The separator is always `T`. Fractional seconds drop trailing zeros.

**Arrays** stay on one line when that line ends by column 80 (counted in bytes from the
start of the line) and contains no line break. Otherwise each item goes on its own line,
indented four spaces more than the line holding the array, followed by a comma, and the
closing `]` lines up with that line. Nested arrays follow the same rule from their own
column. Inside inline tables, arrays always stay on one line.

## Limits

`Limits` bounds the bytes in or out (`byte_limit`), nesting depth (`depth`, at most 64)
and MEM-30 steps. The defaults from `limits()` are 1 MiB, 64 and 32,000,000.
