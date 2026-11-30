# HTTP multipart form data

The multipart decoder checks the aggregate body, part headers, and each
part against the limits supplied by the HTTP handler.

`http_multipart.writer(boundary)` validates the boundary under RFC 2046.
Choose a boundary that cannot appear as a delimiter in a part body.
`content_type(writer, mut out)` appends the header value to use when
starting the HTTP upload.

`write_part` emits a boundary, Content-Disposition with a name and
optional filename, and an optional Content-Type. It rejects invalid
metadata before calling the sink. `write_body` passes each byte chunk
through as supplied. `write_end` emits the final delimiter. Each
operation takes a sink such as
`scoped fn(chunk: Bytes) -> Result[(), http_client.Error] waits { http_client.write(mut c, chunk) }`.
Finish the HTTP upload with `http_client.finish_request` after
`write_end`. A sink error can leave a committed prefix and closes the
multipart writer to further writes.
