# WebSocket listener HTTP output

`wsock.server_with_site` uses this module for static file responses.
`serve` opens the selected regular file and uses its size for Content-Length.
It sends GET bodies through one buffer whose capacity the caller supplies and
answers HEAD from the file metadata. A missing file yields 404. A failure
before the response starts yields 500. After the head is committed, a failed
transfer closes the connection. When stderr is supplied, a failure emits one
diagnostic.

`static_head(mut out, ready, content_type, size)` appends the head of a
fixed-length response, reserving all of it before the first write. `send_response`
sends the header and body under one absolute deadline and handles partial writes.
