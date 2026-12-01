# Codec storage descriptors

The codec module uses this module to assemble and hash the descriptor graph specified by SEM-10. Use `codec.fingerprint` and `codec.key_fingerprint` to obtain a codec's storage fingerprint.

`hash(domain, data)` and the fingerprints (`finish`, `finish_optional`, `opaque_fingerprint`,
`opaque_key_fingerprint`) return a SHA-256 digest by value as `Inline[u8, 32]`, and
`revisions(e, d, w)` returns the three 32-byte code revisions as `Option[Inline[u8, 96]]`.
Fixed-size results need no output buffer.
