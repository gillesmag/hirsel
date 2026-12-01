# Auth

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
