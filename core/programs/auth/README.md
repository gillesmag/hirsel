# Auth

## Browser sessions and renewal

`auth.create(tx, t, registration, principal, ttl_ms, lifetime_ms)` stores a session that
expires `ttl_ms` after creation. `lifetime_ms` is its maximum lifetime, fixed at creation and
at least `ttl_ms`: no renewal moves the expiry past creation plus `lifetime_ms`.

`auth.renew(tx, t, proof, ttl_ms)` slides a verified session's expiry to
`min(now + ttl_ms, created + lifetime_ms)`. It never moves the expiry earlier, and it keeps the
session id and cookie value. A session revoked or expired at `now` is refused with `Rejected`,
so a renewal never resurrects one. The returned Session carries the new `expires_at_ms` and
`renewed_at_ms = now`. How often to renew is the caller's policy. For example, a handler
renews only when `auth.renewed_at_ms(proof)` is at least a day old:

```hirsel
fn session_expiry(mut tx: store.Tx, t: auth.Tables, cookie: String) -> Result[u64, auth.Error] {
    auth.with_session(mut tx, t, cookie, scoped fn(mut inner: store.Tx, proof: auth.Proof) ->
        Result[u64, auth.Error] {
        if store.info(mut inner).at - auth.renewed_at_ms(proof) < 86400000 {
            return Ok(auth.expires_at_ms(proof))
        }
        Ok(auth.renew(mut inner, t, proof, 604800000)?.expires_at_ms)
    })
}
```

`verify`, the Runner adapter behind `auth.transact`, the session monitor and new scoped tokens
read the renewed expiry. A wire bound before the renewal keeps the expiry it bound with and
closes then; the client binds again to pick up the later expiry. Revoking the session still
closes that wire through the session monitor.

## Scoped bearer credentials

Use `auth.mint_scoped` to issue a short-lived token for one issuer, audience and
action. Send the compact token as UTF-8 bytes in Hello. The generated client
supplies those bytes through its `credential` option. See the
[SDK client example](../../../docs/spec/sdk.md#scoped-bearer-credentials).

Add `("auth", Toolchain(package: "auth", major: 1, authority: []))` to the Place's
dependencies. In its bind mint, configure the verifier with the key, algorithm
and accepted scope. The key and clock reach `bind_app` through the per-bind grant.

```hirsel
type ReadGrant: send {
    token: auth.ScopedCredential,
    clock: Clock
}

fn read_grant(take key: std.jwt.Key, clock: Clock) -> ReadGrant {
    let scope = auth.Scope(issuer: "accounts", audience: "library", action: "read")
    ReadGrant(token: auth.scoped_credential(take key, EdDsa, take scope), clock: clock)
}

fn bind_app(g: ReadGrant, credential: Bytes) -> Result[runner.BoundCaller,
    runner.BindRefusal] {
    let session = (code.callable(g.token.bind))(g.token.verifier, credential, host.wall_ms(g.clock))?
    runner.check_subject_length(list.len(session.subject))?
    Ok(runner.BoundCaller(caller: store.Caller(issuer: 7u8, subject: clone(session.subject)),
        expires_at_ms: Some(session.expires_at_ms)))
}
```

This Place assigns Caller issuer `7` to subjects from its trusted accounts
issuer for this scope. The app supplies `code.describe(bind_app)` to `runner.wire`
for Hello, or to `runner.bind_credential` when an app-owned front opens a private
session. Both pass the credential and the per-bind grant to the same function.
The verifier checks the signature, scope and exclusive expiry. A failed check
returns `Rejected`, which the Runner sends as J5 (WebSocket Close 1008) before
Welcome. The token's end (`auth.scoped_expiry`) bounds only when the token is accepted.
The returned Session keeps its own expiry, so a bound wire lives until the source session ends.
