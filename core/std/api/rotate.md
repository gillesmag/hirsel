# Rotate

[API overview](../API.md). [Operations and contracts](../rotate.hirsel).

`admit` is the one admission step of the rotation lifecycle
([TLS-10](../../../docs/spec/tls.md#tls-10-rotation)). A running program that replaces a
secret or certificate while it serves passes the replacement through `admit` and installs
only what `admit` returns. Nothing else may install it.

`admit(take next, proof, expires_ns, now_ns)` first compares the times. When `now_ns`
is at or past `expires_ns` it drops `next` and returns `Error(Expired)` without running
the proof. Otherwise it runs `proof(next)` once. On `Ok` it returns `Ok(next)`; on an
error `e` it drops `next` and returns `Error(Unproven(e))`. A refused replacement never
reaches the owner, which keeps its current material.

`admit` reads no clock. The caller supplies `now_ns` in the same time base as
`expires_ns`, and passes `u64` max as `expires_ns` for material that does not expire.

`Proof[M]` is a scoped callback, so a proof can borrow what it needs for one call: the
owner's network, connection pool, keys or randomness. The proof must use the material,
for example by signing a probe or sending a signed request. Parsing is not a proof.
`ProofError` is `Refused(reason)` or `TimedOut`.

`admit` returns the material rather than publishing it, because a `Latest` cannot hold a
`Secret`. Each owner installs what it returns:

| owner | proof | installs with |
|---|---|---|
| the object client (`hirsel.ai/s3`) | a signed bucket `HEAD` | its lane's `AuthState`, and the refresh channel to each lane |
| the WebTransport endpoint | the key signs a probe that the leaf's public key verifies | `quic.set_identity` |
| the JWKS refresher (`jwtbind`) | the set holds a usable key | `latest.publish` of the verifier's seed |
