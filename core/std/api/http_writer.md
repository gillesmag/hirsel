# HTTP writer

Writes an HTTP head and body under one absolute deadline. Measured and
unmeasured responses reuse the connection's output buffer; `guarded_measured`
with `chunked` frames each non-empty flush as one chunk and ends a complete body
with the last chunk. In the server's trailered response mode, the handler
returns a fully validated terminal block to the writer. Only a successful
producer can write the zero chunk, fields, and final CRLF, under the same
absolute deadline and applicable stop and authorization guards. See
[HTTP/1.1 terminal fields](../../../docs/spec/http1-trailers.md).

`date_cache()` creates a per-connection cache. `append_date` writes the Date
field for a wall-clock timestamp in milliseconds and reuses its bytes for
subsequent heads in the same second.
