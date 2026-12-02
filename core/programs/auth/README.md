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

fn read_grant(take key: std.jwt.PublicKey, clock: Clock) -> ReadGrant {
    let scope = auth.Scope(issuer: "accounts", audience: "library", action: "read")
    ReadGrant(token: auth.scoped_credential(take key, EdDsa, take scope), clock: clock)
}

fn bind_app(g: ReadGrant, credential: Bytes) -> Result[runner.BindAnswer[runner.BoundCaller], runner.BindRefusal] {
    let session = (code.callable(g.token.bind))(g.token.verifier, credential, host.wall_ms(g.clock))?
    runner.check_subject_length(list.len(session.subject))?
    Ok(Named(runner.BoundCaller(caller: store.Caller(issuer: 7u8, subject: clone(session.subject)),
        expires_at_ms: Some(session.expires_at_ms))))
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

## OAuth 2.0 authorization code

For third-party APIs (GitHub, Google and the like) that grant an access token without an ID
token: RFC 6749 §4.1 with RFC 7636 PKCE S256. OIDC sign-in is this flow plus ID-token
verification: `exchange_oidc` sends the same token request and reads the same response.

1. `auth.fresh_challenge(r)` gives the verifier for the browser's HttpOnly pre-auth cookie and
   a seed. `auth.begin_oauth2(mut tx, t, client, seed, ttl_ms) -> Result[String, Error]` stores
   a challenge row keyed by `state` (with the client and its scopes, and only the verifier's
   S256 digest) and returns the authorization URL with `response_type=code`, `client_id`,
   `redirect_uri`, `scope` (space-joined), `state`, `code_challenge` and
   `code_challenge_method=S256`. The endpoints must be `https`, and `client.resource_names`
   must list at least one TLS-3 name pattern (`api.github.com`, `*.googleapis.com`).
2. On the redirect, `auth.claim_oauth2(mut tx, t, state, browser) -> Result[Claim, Error]`
   deletes the row. A second claim of the same state, a foreign browser or an expired state is
   `Rejected`. The state is spent before the code is disclosed.
3. Create one `auth.exchanger(n, tasks, clock, take trust)` for the caller. Outside the
   transaction, `auth.exchange_oauth2(exchanger, take claim, code, client_secret, deadline_ns)
   -> Result[Grant, OAuth2Error]` POSTs `grant_type`,
   `client_id`, `redirect_uri`, `code`, `code_verifier` and, for a confidential client,
   `client_secret` (RFC 6749 §2.3.1 body form). The code, verifier and secret travel only as
   sealed segments to the token endpoint's TLS name, and the pool follows no redirect.
4. `auth.refresh_oauth2(exchanger, client, refresh_token: Secret, client_secret, deadline_ns)
   -> Result[Grant, OAuth2Error]` (RFC 6749 §6) sends
   `grant_type=refresh_token`, with the refresh token as a sealed segment.

`client_secret` is an `Option[Secret]` whose uses allow `tls_send` to the token endpoint's
name, from the same per-Place grant as the rest of the client configuration. It is never
written to a table or a log. Pass `None` for a public client. OIDC confidential clients
use `client_secret_post` (OpenID Connect Core §9) with the same sealed field.

Parse trusted JWKS with `auth.parse_provider_jwks` before installing it with
`auth.cache_provider`. Load it from a snapshot with `auth.load_provider_jwks` before
opening the transaction for `auth.finish_oidc`. The latter checks that the installed
JWKS still matches the parsed set and consumes the ceremony only after verification.

A `Grant` holds `access_token: Secret`, `token_type`, `expires_at_ms: Option[u64]` (receipt
time plus `expires_in`), `refresh_token: Option[Secret]` and `scope` (the requested scope when
the provider omits it). The response parser seals each token as soon as it reads it: the
access token with `tls_send(<resource_names>)`, so it goes only to the client's resource
servers (for example as `Protected("Bearer ", token)` in `std.http_client`), and the refresh
token with `tls_send(<token endpoint name>)`. No `String` copy of either is kept, and a
`Grant` is `send` but not `codec`, so no table, log or error text holds a token. After a
refresh, `refresh_token` is the rotated token, or a share of the one sent when the provider
keeps it.

`OAuth2Error` is `Provider(ErrorCode)` for a 400 or 401 with an RFC 6749 §5.2 body, where
`ErrorCode` is `InvalidRequest`, `InvalidClient`, `InvalidGrant`, `UnauthorizedClient`,
`UnsupportedGrantType`, `InvalidScope` or `Unrecognized`, or `Local(Error)`: `Rejected` for a
refused state, a malformed or incomplete response or another status, `Unavailable` for a
transport failure or a 5xx.
