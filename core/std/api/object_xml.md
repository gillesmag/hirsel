# S3 XML response fields

The object client uses these helpers to locate and decode the XML fields
in S3 response bodies. `decode_xml(mut out, data)` appends `data` with its entities decoded,
reserving `byte_len(data)` first; a malformed entity is `Fatal(Malformed)` and leaves `out` at
its entry length.
