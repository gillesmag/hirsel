# JWS, JWK and JWT

[API overview](../API.md). [Operations and contracts](../jwt.hirsel). [HMAC](hmac.md#secret-keys).
[Base64](base64.md). [JSON](json.md). [TLS and secrets](../../../docs/spec/tls.md#tls-5-secrets).

`std.jwt` verifies and signs JWS compact tokens
([RFC 7515](https://www.rfc-editor.org/rfc/rfc7515)) and JWTs
([RFC 7519](https://www.rfc-editor.org/rfc/rfc7519)), and reads verification keys from
JWKs and JWK Sets ([RFC 7517](https://www.rfc-editor.org/rfc/rfc7517)). It is built over
`std.base64` (URL alphabet, unpadded, strict), `std.json`, the `Secret` HMAC sink and the
core `ed25519`, `p256` and `rsa` verifiers.

```
pub type Alg: key = Hs256 | EdDsa | Es256 | Rs256 | Hs384 | Hs512
pub type Allow: shareable + send { first: Alg, rest: List[Alg] }
pub opaque type PublicKey: shareable + send
pub opaque type PublicKeys: shareable + send
pub opaque type HmacKey: send
pub opaque type HmacKeys: send
pub type Error = Malformed(Fault) | UnsupportedAlg | UnsupportedCrit | WrongKey
    | BadSignature | Expired | NotYetValid | Mismatch(Claim) | NoKey | AmbiguousKey
    | BadKey | UnsupportedKey | PrivateKey | Denied | Sign(KeyError)
pub fn verify_jws_public(token: String, accept: Allow, k: PublicKey) -> Result[Jws, Error]
pub fn verify_jwt_public(token: String, r: Rules, keys: PublicKeys) -> Result[Jwt, Error]
pub fn verify_jws_hmac(token: String, accept: Allow, k: HmacKey) -> Result[Jws, Error]
pub fn verify_jwt_hmac(token: String, r: Rules, keys: HmacKeys) -> Result[Jwt, Error]
pub fn sign_jws(s: Signer, mut out: String, header: String, payload: Bytes) -> Result[(), Error]
pub fn sign_jwt(s: Signer, mut out: String, claims: String) -> Result[(), Error]
pub fn jwk_public(text: String) -> Result[PublicKey, Error]
pub fn jwks_public(text: String) -> Result[PublicKeys, Error]
pub fn jwk_hmac(text: String) -> Result[HmacKey, Error]
pub fn jwks_hmac(text: String) -> Result[HmacKeys, Error]
pub fn hmac_keys(take keys: List[HmacKey]) -> HmacKeys
pub fn public_len(keys: PublicKeys) -> u64
```

## Algorithms

| `Alg` | Name | Verify | Sign |
|---|---|---|---|
| `Hs256` | `HS256` | `secret.jws_hmac_verify`, 32-byte tag | `secret.jws_hmac_sign`, key at least 32 bytes |
| `Hs384` | `HS384` | `secret.jws_hmac_verify`, 48-byte tag | `secret.jws_hmac_sign`, key at least 48 bytes |
| `Hs512` | `HS512` | `secret.jws_hmac_verify`, 64-byte tag | `secret.jws_hmac_sign`, key at least 64 bytes |
| `EdDsa` | `EdDSA` (Ed25519 only, [RFC 8037](https://www.rfc-editor.org/rfc/rfc8037)) | `ed25519.verify`, 64-byte signature | `secret.sign` (`sign(ed25519)`, PKCS#8) |
| `Es256` | `ES256` | `p256.verify`, 64-byte P1363 `r‖s` | `secret.sign` (`sign(p256)`, PKCS#8) |
| `Rs256` | `RS256` | `rsa.verify_pkcs1_sha256`, signature as long as `n` | `secret.sign` (`sign(rs256)`, PKCS#8) |

`RS384`, `RS512`, `PS*`, `ES384` and `ES512` follow [core Open item 3](../../../docs/spec/core.md).

## Invariants

Each invariant is a property of the types, not a caller's discipline.

1. **Explicit allowlist, no `none`.** Every verification takes an `Allow`, which holds at
   least one `Alg` by construction. `Alg` has no `none` variant, so a header naming `none`
   (or any other name) gives `UnsupportedAlg` before a key is touched. An algorithm missing
   from the allowlist gives `UnsupportedAlg` too.
2. **Keys carry their family.** A `PublicKey` is opaque and built only by `ed25519_key`,
   `p256_key`, `rsa_key`, `jwk_public` or `jwks_public`; an `HmacKey` only by `hmac_key`,
   `jwk_hmac` or `jwks_hmac`. The public and HMAC verifiers take only their own key type,
   so an RSA public key can never be used as an HMAC key, the RFC 8725 §2.1 confusion.
   Each key also records its family (RSA, EC or OKP) and, from a JWK `alg`, an optional
   pinned algorithm. A header whose algorithm is of another family, or differs from the
   pin, gives `WrongKey`.
3. **Constant-time MAC.** The runtime checks HMAC tags against `Secret` keys.
   It requires the key minimum in the table for both signing and verification.
   An undersized key gives `BadKey`. Signing requires the `mac` use. A JWK `oct`
   key is sealed with the `verify` use only.
4. **Time and audience.** `Rules` holds `now_secs` and `leeway_secs`; the module reads no
   clock. With `t = now_secs`:
   - `exp ≤ t − leeway` gives `Expired` (so a token is valid up to `exp + leeway − 1`).
   - `nbf > t + leeway` or `iat > t + leeway` gives `NotYetValid`.
   - A missing `exp` when `require_exp` is set gives `Mismatch(Exp)`.
   - `iss` must equal `Rules.iss` when that is set (`Mismatch(Iss)`).
   - `aud` is a string or an array of strings. When `Rules.aud` is set it must be listed;
     when it is not and the token has `aud`, the token is refused, since RFC 7519 §4.1.3
     says a recipient that does not identify itself with a value in `aud` must reject it.
   Leeway is added to the trusted clock with saturation, so no claim value can overflow it.
   NumericDate values must be non-negative integers; fractions and negatives are `Malformed(Json)`.
5. **One key per `kid`.** `verify_jwt_public` and `verify_jwt_hmac` select exactly one key. Two keys with
   the token's `kid` give `AmbiguousKey`; no match gives `NoKey`. A token without `kid`
   selects the set's only key, and is `AmbiguousKey` when the set holds more than one.
   An empty set gives `NoKey`.
6. **Strict parsing.** A token is at most `MAX_TOKEN` (64 KiB) and has exactly three
   segments. Each segment is canonical unpadded base64url: padding, other alphabets and
   nonzero trailing bits are `Malformed(Encoding)`. The header must be a UTF-8 JSON object
   with unique member names and an `alg`. Any `crit` gives `UnsupportedCrit`, because this
   module understands no header extension (RFC 7515 §4.1.11). A `b64` value of `false`
   also gives `UnsupportedCrit` (RFC 7797). The `std.json` 128-level limit counts
   containers from the document root. A JWK Set is at most `MAX_JWKS` (1 MiB).

Errors distinguish malformed input, an unsupported algorithm, the wrong key, a bad
signature, expiry, not-yet-valid and claim mismatch. Signature checks run only after the
header has been fully admitted, and claims are read only after the signature verifies.

## Keys

- `jwk_public` and `jwk_hmac` read one key; `jwks_public` and `jwks_hmac` read
  `{"keys": [...]}`. A JWK whose `use` is not `sig`, whose `key_ops` lacks `verify`, or
  whose `kty`, `crv` or `alg` this module does not use is skipped by a set reader
  (RFC 7517 §5) and is `UnsupportedKey` from a single-key reader. Duplicate `key_ops`
  entries or operations inconsistent with `use` give `BadKey`.
- `jwk_public` and `jwks_public` retain RSA, EC P-256 and Ed25519 verification keys. An
  `oct` key is `UnsupportedKey`, and an `oct` member gives `UnsupportedKey` for the whole
  set, even when its algorithm or use would otherwise exclude it. `public_len` counts
  usable keys, including zero for an empty or fully skipped set.
- `jwk_hmac` reads one `oct` key and `jwks_hmac` retains a set's `oct` keys, skipping the
  public ones; each is sealed with the `verify` use only.
- `hmac_keys` makes `HmacKeys` of keys the caller built, in order, such as several
  `with_kid(hmac_key(s), kid)` keys. It checks nothing itself: `verify_jwt_hmac` refuses a
  repeated or missing `kid` when a token selects among them (invariant 5).
- `verify_jwt_public` and `verify_jwt_hmac` apply the same allowlist, key family,
  signature and claim checks. The returned `Jwt` includes the protected header's `typ`
  for callers that apply their own token-type policy.
- A JWK with private members (`d`, `p`, `q`, `dp`, `dq`, `qi`, `oth`) is `PrivateKey`, and
  a set holding one is refused as a whole: a published key set that leaks a private key is
  a configuration error, not a key to skip.
- An `oct` key must be at least 32 bytes (RFC 7518 §3.2). A pinned `alg` outside the key's
  family is `BadKey`. RSA moduli are odd, have 2048 to 8192 significant bits and
  use minimal unsigned encodings. RSA exponents are odd and at least 3. Ed25519
  keys with small order give `BadKey`. P-256 coordinates are below the field
  prime and name a point on the curve (SEC 1 §3.2.2.1); any other pair gives
  `BadKey`.
- Signing keys are `Secret`s: `signer(alg, random, key)` takes a sealed HMAC key or PKCS#8 private
  key. A use missing from the secret's policy gives `Denied`.

## Signing

`sign_jws` takes the protected header text as given, so the signing input is the caller's
exact bytes (RFC 7515 A.1's CRLFs survive). The header must parse under the rules above
and name the signer's algorithm, otherwise `WrongKey`. `sign_jwt` writes
`{"alg":…,"typ":"JWT"}` plus the signer's `kid`. Both append the compact token to `out`;
the signing input is the appended header and payload segments, never what `out` held
before. An error leaves `out` at its entry length. `alg_name(alg)` returns the
algorithm's static spelling and allocates nothing.

- **Authority.** `verify_jws_public`, `verify_jwt_public` and the public key readers
  reach no `Secret`, so a package that only checks public-key tokens needs no grant.
  `hmac_key`, `jwk_hmac`, `jwks_hmac`, the HMAC verifiers and signing reach `Secret` and
  use the secret's policy ([secrets](../../../docs/spec/tls.md#tls-5-secrets)).
- **Charging.** Work is linear in the token or set size; both are bounded above.
- **Replay.** Parsing and public-key verification are pure. The `Secret` operations are
  provider operations and record their tag, verdict or signature, never the key.

## Oracle

`core/std/tests/jwt.hirsel` checks RFC 7515 A.1–A.3, RFC 8037 A.4, RFC 7517 A.1–A.3,
and Python-generated HS384 and HS512 tokens at their minimum key sizes. It also covers
`alg: none`, MAC/RSA key confusion, the expiry and audience rules, and malformed headers.
