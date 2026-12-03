# Store desk frames (`store.desk_frame`)

The read frames every Store desk source answers and every desk client sends
([STORE-SPEC §15.9](STORE-SPEC.md#159-store-desk)). A `Request` is
`Catalog`, `Get(source, keys)` (at most `GET_KEYS_MAX`, 1,024, keys), `Page(source, lo, hi,
limits, resume)`, `Count(source, lo, hi)`, `ChangesPage(source, lo, hi, limits)` or `Stats`;
none writes. A `Reply` has the request's shape (`Cataloged`, `Got`, `Paged`, `Counted`,
`Changed`, `Sized`) or is `Refused(Refusal)`: `Unknown(name)`, `Limits`, `Malformed` or
`Store(name)`. Keys are ordered key bytes bounded by `KeyBound`; values are stored bytes, a
little-endian u16 schema number and the codec bytes it describes, which the client decodes with
the catalog's schemas and [the value walker](../../std/api/codec_walk.md).

`put_request(mut out, request)` and `put_reply(mut out, reply)` append one stream frame, a
big-endian u32 body length and the body. `frame_length(b, at)` reads that length;
`decode_request(body)` and `decode_reply(body)` decode a body. `page_rows(source, lo, hi, page,
limit, exchange, visit)` follows `Page` replies through `next`, gives each row to `visit` in key
order, asks no page for more rows than `limit` leaves, and returns the first unread key, or `None`
when the range is read to its end.

[Value codec contract](../../std/api/codec.md)
