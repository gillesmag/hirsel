# Simulated S3 wire helpers

[Simulated S3](s3.md) uses these helpers to parse HTTP requests, verify their
SigV4 authentication and order their fields.

The text helpers follow the [output buffer](../../API.md#output-buffers)
rule and append to a caller's `mut out`: `piece(mut out, data, lo, hi)`
appends a UTF-8 byte range, `decode(mut out, text)` appends percent-decoded
text and returns `false` with `out` unchanged when an escape or the decoded
UTF-8 is malformed, `hex(mut out, digest)` appends 64 lower-case digits,
`etag(mut out, data)` appends the quoted 32-digit tag of a body, and
`sorted_keys(mut out, m)` appends a map's keys in ascending order after what
`out` already holds.
