# YAML Test Suite vectors

The bundled inputs and expected events come from
[yaml/yaml-test-suite, data-2022-01-17](https://github.com/yaml/yaml-test-suite/tree/data-2022-01-17).
The file keeps the input bytes, the error flag, and a projection of test.event.
The projection decodes scalar escapes, applies YAML 1.2 Core Schema resolution
and expands aliases. It preserves document order, collection structure, and
arbitrary mapping keys. Each accepted tree also goes through the writer and
is parsed again for structural equality.

The release contains 402 cases. The law covers 289 valid trees and all 95
upstream error cases. It also checks typed refusal for recursive aliases,
unknown tags, duplicate keys, bytes, steps, and depth. The source license is
reproduced in LICENSE-vectors.

## What the writer guarantees

The laws check these properties of `yaml.emit`. Its style rules are in
[README.md](README.md).

- **Round trip.** The text it writes parses back to a tree `yaml.equal` to its
  input. The law covers the 289 valid suite trees, 81 hostile fragments in nine
  positions each as a document, a sequence item, a mapping key and a mapping
  value, and 400 seeded random streams. The fragments are every Core Schema
  word in every case, the YAML 1.1 words, each indicator, `: `, ` #`, document
  markers, tab, CR, NEL, U+2028, U+2029, the byte-order mark, and leading and
  trailing line feeds.
- **One spelling.** A table of 27 trees fixes the exact bytes, derived by hand
  from YAML 1.2.2: plain against quoted strings, the three chomping
  indicators, the indentation indicator, nested and empty collections,
  explicit keys, the 1,024-byte implicit key bound, floats, and a stream.
- **Refusal.** A tree with no YAML text is refused with a typed error, and the
  buffer keeps its entry length.

## Exclusions

These 18 valid event streams have a duplicate Core Schema mapping key or
use an explicit tag outside the supported Core tags.

- 2JQS. duplicate Core Schema mapping key.
- 2XXW. non-Core tag tag:yaml.org,2002:set.
- 565N. non-Core tag tag:yaml.org,2002:binary.
- 5TYM. non-Core tag !my-light.
- 6CK3. non-Core tag !local.
- 6WLZ. non-Core tag !foo.
- 7FWL. non-Core tag !bar.
- 9WXW. non-Core tag !foo.
- C4HZ. non-Core tag tag:clarkevans.com,2002:shape.
- CC74. non-Core tag tag:example.com,2000:app/foo.
- CUP7. non-Core tag !local.
- J7PZ. non-Core tag tag:yaml.org,2002:omap.
- M5C3. non-Core tag !foo.
- P76L. non-Core tag tag:example.com,2000:app/int.
- UGM3. non-Core tag tag:clarkevans.com,2002:invoice.
- X38W. duplicate Core Schema mapping key.
- Z67P. non-Core tag !foo.
- Z9M4. non-Core tag tag:example.com,2000:app/foo.
