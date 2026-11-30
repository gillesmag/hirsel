# HTTP content codings

[HTTP client Fetch](http_client.md#fetch) defines the supported operations.
This module implements the gzip, deflate and zstd body decoding that `fetch` applies,
under the fetch's body bound and deadline.
It drives the [flate and zstd step decoders](flate.md#streaming) and branches on each step's
stop reason: `NeedInput` reads more of the body from the connection, `NeedOutput` with nothing
appended is `NoSpace`, and `Done` starts the next gzip member or zstd frame, if any.
