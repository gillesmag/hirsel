# HTTP writer

Writes an HTTP head and body under one absolute deadline. Fixed-length
responses can reuse the connection's output buffer for measured content.

`date_cache()` creates a per-connection cache. `append_date` writes the Date
field for a wall-clock timestamp in milliseconds and reuses its bytes for
subsequent heads in the same second.
