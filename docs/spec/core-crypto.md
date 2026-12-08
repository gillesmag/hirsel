# Core cryptography

This chapter specifies the core hash and signature verification operations, the Argon2id
password hash, HSE1 sealed objects and which key state Hirsel erases.

## SHA-512

The [core blocks rule](core.md#contracts-the-signatures-do-not-state) defines the
SHA-512 kernel. `std.sha512` and `std.sha384` implement the hashes over it.

### SHA-512 laws

The CAVP files are `SHA384ShortMsg.rsp`, `SHA384LongMsg.rsp`, `SHA512ShortMsg.rsp` and
`SHA512LongMsg.rsp` in [shabytetestvectors.zip](https://csrc.nist.gov/CSRC/media/Projects/Cryptographic-Algorithm-Validation-Program/documents/shs/shabytetestvectors.zip),
copied byte for byte.

| law | bug | oracle and setup |
|---|---|---|
| **H1** CAVP | a wrong round constant, rotation or initial word, or SHA-384 returning the wrong 48 bytes | Every record of the four files: `sha512.hash` or `sha384.hash` of `Msg` (the first `Len / 8` bytes) equals `MD`. Also check the published NIST `abc` and 896-bit two-block examples for both hashes. |
| **H2** padding and streaming | a wrong pad at the 112-byte boundary, a 64-bit length field in the 128-bit slot, or a pending block lost between `add` calls | For every length 0 to 300 of the bytes `i mod 251`, and every split of the input into two `add` calls, `sha512.hash` and `sha384.hash` equal Python `hashlib`'s `sha512` and `sha384` digests, which the test reads from a checked-in table that `hashlib` generated, not from this build. A million `a` bytes streamed 1000 bytes per `add` give the million-`a` digests published with FIPS 180-2's SHA-384 and SHA-512 examples. |
| **H3** `finish` keeps the state | `finish` mutating the state it was given | After `finish` on the first 100 bytes, adding the remaining 200 and finishing equals the one-shot digest of all 300, for both hashes. |
| **H4** steps grow by the work-step formula only | a charge per block, no charge for bulk bytes, or `add` compressing block by block in user code | On the reference evaluator, let `k` be the least bound under which `bound steps k { let mut s = take st; sha512.add(mut s, b, 0, list.len(b)); s }` succeeds for a 256-byte `b`, with `st` from `start()` and `b` bound outside the scope. For a 1 MiB `b` (8192 blocks, 32768 work steps where the 256-byte `b` takes 8) the same scope fails under `k + 32759` with `OutOfTime` and succeeds under `k + 32760`. The invariant is MEM-30's: `add` makes one `blocks` call over all its whole blocks, whose work steps are `ceil(bytes / 32)` by the SHA-512 row of the work table, and has no loop over blocks. |

The laws are cases in [sha512.hirsel](../../core/std/tests/sha512.hirsel), run by the shared walker with
`--backend all`.

## Signature verification

The modules `ed25519`, `p256`, `p384`, `rsa` and `mldsa65` check signatures. The curve
modules and `mldsa65` provide functions of type `(key: Bytes, msg: Bytes, sig: Bytes) -> bool`:
`ed25519.verify`, `p256.verify`, `p256.verify_der`, `p384.verify`, `p384.verify_der` and
`mldsa65.verify`. The `rsa` module
takes the key as its two integers, `(n: Bytes, e: Bytes, msg: Bytes, sig: Bytes) -> bool`:
`rsa.verify_pkcs1_sha256` and `rsa.verify_pss_sha256`. Each returns `true` exactly when
`sig` is a valid signature of all of `msg` under the key by the rule below, and `false`
otherwise. Every input that is not well formed gives `false`, including a key or signature
of the wrong length, and no input makes the call fail. The answer does not say which check
failed. That is how ring reports it, and a caller checking untrusted bytes
needs no failure path for them. Together these verify every signature an OpenID Connect
provider issues under the algorithms JWS registers for it: `RS256`, `PS256`, `ES256`,
`ES384` and `EdDSA` with Ed25519 ([RFC 7518 §3.1](https://www.rfc-editor.org/rfc/rfc7518#section-3.1),
[RFC 8037](https://www.rfc-editor.org/rfc/rfc8037)).
Signing is `secret.sign` ([TLS-5](tls.md#tls-5-secrets)), and ephemeral key agreement is
`secret.key_share`, consumed by a `schedule` constructor ([TLS-8](tls.md#tls-8-packet-ciphers-and-key-agreement)):
both keep the private key in a `Secret` or a `KeyShare`, never in program bytes, and the
agreed value never leaves the schedule.

- **Ed25519.** `ed25519.verify` is pure Ed25519 ([RFC 8032 §5.1.7](https://www.rfc-editor.org/rfc/rfc8032#section-5.1.7)),
  without context or prehash. `key` is the 32-byte encoding of the point `A`, and `sig` is
  64 bytes `R || S`. It returns `false` unless all of these hold:
  - `S`, read as a little-endian integer, is below the group order `L`. It is not reduced.
  - Neither `key` nor `R` is a weak point. A weak point has `y ≥ p`, where `y` is the low
    255 bits. A weak point is also any encoding whose `y` is that of one of the eight
    small-order points: `0`, `1`, `p − 1` and two order-8 values. `ed25519.weak_point(point)`
    returns `true` for these encodings and for every input that is not 32 bytes.
  - `key` decodes to a point. `x` is the root that the top bit selects, and `false` results
    when there is none.
  - The encoding of `[S]B − [k]A` equals the 32 bytes of `R`, where
    `k = SHA-512(R || key || msg) mod L` hashes `R` and `key` exactly as given.

  This is the cofactorless equation with weak points refused. It is the rule libsodium's
  `crypto_sign_verify_detached` applies. A small-order key would otherwise verify a
  signature anyone can write: the identity as `A` and `R` with `S = 0` satisfies the
  equation for every message. A mixed-order key, a prime-order point plus a small-order one,
  is accepted whenever the equation holds. Ed25519 here authenticates and is no consensus
  rule, so ZIP-215's cofactored acceptance set does not apply. ring's `ED25519` accepts weak
  points, and Hirsel refuses them before calling it.
- **P-256.** `p256.verify` and `p256.verify_der` are ECDSA over NIST P-256 with SHA-256
  ([FIPS 186-5 §6.4.2](https://csrc.nist.gov/pubs/fips/186-5/final)). The kernel hashes
  `msg`, and `e` is its SHA-256 digest mod `n`.
  - `key` is an uncompressed SEC 1 point: 65 bytes `0x04 || X || Y` with `X` and `Y` below
    `p`, on the curve. A compressed (`0x02`, `0x03`) or hybrid (`0x06`, `0x07`) point, a
    bare 64-byte `X || Y` and the one-byte point at infinity give `false`. ring parses only
    the uncompressed form, and JWK and COSE keys carry `X` and `Y` whole.
  - `p256.verify` takes `sig` as 64 bytes `r || s`, each 32 bytes big-endian. That is the
    IEEE P1363 form that JWS `ES256` uses ([RFC 7518 §3.4](https://www.rfc-editor.org/rfc/rfc7518#section-3.4)).
  - `p256.verify_der` takes the DER `ECDSA-Sig-Value`, `SEQUENCE { r INTEGER, s INTEGER }`
    ([RFC 3279 §2.2.3](https://www.rfc-editor.org/rfc/rfc3279#section-2.2.3)). That is the
    form X.509, WebAuthn and most package signatures use. Only strict DER is accepted:
    minimal definite lengths, minimal non-negative integers and no trailing bytes. Any BER
    variation gives `false`.
  - Both forms need `1 ≤ r, s < n`. The result is `true` exactly when
    `u1·G + u2·Q` is not the point at infinity and its `x` is `r` mod `n`, where
    `w = s⁻¹ mod n`, `u1 = e·w` and `u2 = r·w`. A high `s` (`s > n/2`) is accepted, as
    FIPS 186-5 accepts it, so `(r, s)` and `(r, n − s)` both verify. A caller that needs one
    signature per message must enforce that itself.

  Both forms are kernels because the conversion between them is where malleability bugs
  live: Wycheproof's BER cases test exactly that conversion. ring parses strict DER itself
  (`ECDSA_P256_SHA256_ASN1`), and its `r || s` path is `ECDSA_P256_SHA256_FIXED`.
- **P-384.** `p384.verify` and `p384.verify_der` are the P-256 rule over NIST P-384 with
  SHA-384, word for word, with these sizes: `e` is the SHA-384 digest mod `n`, `key` is 97
  bytes `0x04 || X || Y`, and `p384.verify`'s `sig` is 96 bytes `r || s`, each 48 bytes
  big-endian, the JWS `ES384` form. The same forms give `false` (compressed, hybrid, bare
  96-byte and infinity keys), only strict DER is accepted, and a high `s` is accepted. The
  kernel is ring 0.17.14's `ECDSA_P384_SHA384_FIXED` and `ECDSA_P384_SHA384_ASN1` through
  `UnparsedPublicKey::verify`, as P-256's is. ring parses only the uncompressed point
  (`parse_uncompressed_point` refuses any first byte but `0x04` and any other length), and
  hashes `msg` with its own SHA-384, so no digest truncation rule applies: SHA-384's output
  is the curve's size.
- **RSA.** `n` and `e` are unsigned big-endian integers: a JWK's `n` and `e` after base64url
  decoding ([RFC 7518 §6.3.1](https://www.rfc-editor.org/rfc/rfc7518#section-6.3.1)), or
  the two fields of an X.509 `RSAPublicKey`. Leading zero bytes in either are ignored, as
  their values are what is specified. Each function returns `false` unless all of these hold:
  - `n` is odd, and its form without leading zero bytes is 256 to 1024 bytes long, so it
    has 2041 to 8192 significant bits. That is ring's `2048_8192` parameter set exactly:
    ring compares the modulus's length rounded up to whole bytes with 2048 bits, and its
    exact bit length with 8192. A smaller modulus is not a key a verifier should trust, and
    8192 bounds the work.
  - `e` is odd and `3 ≤ e < 2^33`, ring's range.
  - `sig` has exactly `k` bytes, `k` being the byte length of `n`, and read as an integer it
    is at least 1 and below `n` ([RFC 8017 §8.2.2](https://www.rfc-editor.org/rfc/rfc8017#section-8.2.2)
    steps 1 and 2a; a zero signature never verifies, and ring refuses it before the
    exponentiation). A shorter signature is not padded with zeros, and `n` is not
    subtracted from a larger one.

  `rsa.verify_pkcs1_sha256` is RSASSA-PKCS1-v1_5 with SHA-256 (JWS `RS256`). The encoded
  message `sig^e mod n` must equal, byte for byte, the EMSA-PKCS1-v1_5 encoding of `msg`'s
  SHA-256 digest ([RFC 8017 §9.2](https://www.rfc-editor.org/rfc/rfc8017#section-9.2)),
  whose `DigestInfo` carries the SHA-256 OID with a NULL parameter. The check encodes and
  compares; it never parses the padding, so no BER variant, no garbage after the digest and
  no `DigestInfo` without its NULL is accepted, though RFC 8017's note permits the last.
  `rsa.verify_pss_sha256` is RSASSA-PSS with SHA-256, MGF1 with SHA-256 and a salt of
  exactly 32 bytes (JWS `PS256`, which fixes the salt to the hash length, [RFC 7518 §3.5](https://www.rfc-editor.org/rfc/rfc7518#section-3.5)),
  verified by EMSA-PSS-VERIFY ([RFC 8017 §9.1.2](https://www.rfc-editor.org/rfc/rfc8017#section-9.1.2)):
  trailer `0xbc`, the bits above `emBits` zero, the padding `PS` zero then `0x01`, and `H`
  equal to the recomputed hash. The salt length is not detected from the signature, so a
  signature made with another salt length gives `false`.

  The kernel is ring 0.17.14's `RsaPublicKeyComponents { n, e }.verify` with
  `RSA_PKCS1_2048_8192_SHA256` or `RSA_PSS_2048_8192_SHA256`. ring refuses a leading zero
  byte in `n` or `e`, so the wrapper strips them first; an `e` of only zero bytes is then
  empty, which ring refuses. ring checks the rest of the rules above itself: the modulus
  size, odd `n`, `e`'s range and parity, `sig`'s length and range, and, for PKCS#1 v1.5,
  encode-and-compare (`pkcs1_encode`, then a byte comparison). ring's PSS takes the salt
  length from the hash: its `PSSMetrics` sets `sLen = hLen`, 32 bytes for SHA-256, which is
  the fixed 32-byte salt this rule and `PS256` require, so the rule needs no salt argument
  and no check of the wrapper's own. MGF1 uses the same hash. Verification uses only public
  values.
- **ML-DSA-65.** `mldsa65.verify` is pure ML-DSA-65 with an empty context
  ([FIPS 204](https://csrc.nist.gov/pubs/fips/204/final)). [ML-DSA-65](#ml-dsa-65), below,
  gives its rule, its charge and its laws.
- **Charges.** Each call is `noalloc` and takes one step plus its work steps
  ([MEM-30](budgets.md#mem-30-step-bounds)): the fixed weight of its algorithm and one step
  for each quantum, or part, of `msg`, both from MEM-30's work table. A weight
  covers the largest key the rules above accept, 8192 bits for RSA, so the steps bound the
  work whatever the key.
- **Determinism.** The answer is a function of the input byte strings alone. Verification
  is not a host or provider operation, and nothing about it is recorded: replay computes it
  again ([recording](../recording.md#what-a-recording-holds)). An engine may use ring's
  CPU-specific code. Every path gives the same answer, so by
  [SEM-8](semantics.md#sem-8-determinism) a run behaves the same on every CPU. The inputs
  are public, so the time a call takes may depend on them.

### Laws

Each law names the bug it catches and the oracle its expected value comes from. The
vectors are copied from their sources byte for byte. The Wycheproof files are `testvectors_v1/`
at [C2SP/wycheproof](https://github.com/C2SP/wycheproof), cited by `tcId`. Keys come from the test's
group: `publicKey.pk` for Ed25519, `publicKey.uncompressed` for ECDSA. NIST records are
counted from 1 within the `[P-256,SHA-256]` section of `SigVer.rsp` in
[186-4ecdsatestvectors.zip](https://csrc.nist.gov/CSRC/media/Projects/Cryptographic-Algorithm-Validation-Program/documents/dss/186-4ecdsatestvectors.zip),
with key `0x04 || Qx || Qy` and signature `R || S`.

| law | bug | oracle and setup |
|---|---|---|
| **SV1** Ed25519 accepts | the wrong hash input order, a prehash or context variant, or a wrong base point | RFC 8032 §7.1 TEST 1 (empty message), TEST 2 (`72`) and TEST 3 (`af82`), with their public keys and signatures: each gives `true`. |
| **SV2** message bound | `msg` not hashed, or hashed only in part | TEST 3's key and signature over `af83`, TEST 3's message with the low bit of its last byte flipped, give `false`. The pinned file has no message-change case. By hand: changing `msg` changes `k`, so `[S]B − [k]A` no longer encodes `R`. |
| **SV3** S below L | `S` reduced mod `L` instead of checked | `ed25519_test.json` tcId 63 (`S + L`) gives `false`. tcId 3, the same signature with the original `S`, gives `true`. |
| **SV4** small-order key | a small-order key accepted, which verifies a signature anyone can write | `ed25519_test.json` tcId 152 gives `false`. The key is the identity, `R` is the encoding of `B` and `S = 1`, so `[1]B − [k]·identity = B` satisfies the equation; Wycheproof marks it `acceptable`, and the weak-point rule refuses it. The audit S11-F1 exploit, built by hand, gives `false` over the messages `Zcash` and `any message`: the identity as key and as `R` with `S = 0`. |
| **SV5** Ed25519 lengths | a wrong length that fails the call, reads past the carrier, or is accepted | Each of these gives `false` and the call does not fail: TEST 1's key cut to 31 bytes, TEST 1's key with `00` appended, TEST 1's signature cut to 63 bytes, and `ed25519_test.json` tcIds 30 (empty signature) and 33 (signature too long). |
| **SV6** P-256 SigVer | a wrong curve, a truncated digest, or a message passed where the digest belongs | `p256.verify` gives `true` for NIST record 4 (`Result = P`) and `false` for record 1 (`F (3 - S changed)`). |
| **SV7** high S | low-S normalisation that rejects a valid signature | `p256.verify` gives `true` for `ecdsa_secp256r1_sha256_p1363_test.json` tcId 64, which is valid with `s > n/2`. `p256.verify_der` gives `true` for `ecdsa_secp256r1_sha256_test.json` tcId 7, the high-S twin of tcId 5. |
| **SV8** strict DER | a BER-lenient parser, or a sign bit read as magnitude | In `ecdsa_secp256r1_sha256_test.json`, `p256.verify_der` gives `true` for tcId 5. It gives `false` for tcId 8 (the sequence length in long form) and for tcId 6 (`s` without its leading zero, so negative). |
| **SV9** P-256 forms and lengths | a compressed or bare key decoded on one engine only, or a wrong length that fails the call | Each of these gives `false` and the call does not fail. With NIST record 4's message and signature: the key compressed (`0x02` or `0x03` by `Qy`'s parity, then `Qx`) and the bare 64-byte `Qx \|\| Qy`. With record 4's key and message: the signature cut to 63 bytes. And `ecdsa_secp256r1_sha256_p1363_test.json` tcId 121, a 2-byte signature. |
| **SV10** reference charge | a kernel lowered as library code that loops, a charge per byte or per block, or a weight missing | In a core test body, whose calls of core functions take no call step, on the reference evaluator `bound bytes 0 { bound steps 256 { ed25519.verify(k, m, s) } }` gives `Ok(Ok(true))` for TEST 1, whose message is empty, and `bound steps 255` gives `Error(OutOfTime(steps: 255))`. Under `bound steps 513` and `512`, `p256.verify` gives the same for NIST record 4, whose message is 128 bytes, and `p256.verify_der` for tcId 5. The arguments are locals bound outside the scopes. The expected value follows by hand from MEM-30's table: Ed25519's weight 256 and P-256's 512, one step for a nonempty message under the quantum (64 and 256 bytes) and none for an empty one, and nothing admitted. |
| **SV11** P-384 accepts and rejects | a wrong curve or hash, a P-256 routine reused, or a Wycheproof case read the other way | Over all of `ecdsa_secp384r1_sha384_p1363_test.json` with `p384.verify` and all of `ecdsa_secp384r1_sha384_test.json` with `p384.verify_der`: each `valid` case gives `true` and each `invalid` case gives `false`. Neither file has an `acceptable` case. With NIST records counted within `[P-384,SHA-384]` of the same `SigVer.rsp`, each record gives `true` exactly when its `Result` is `P`. |
| **SV12** P-384 forms, DER and high S | a compressed key decoded, a BER-lenient parser, or low-S normalisation | In `ecdsa_secp384r1_sha384_test.json`, `p384.verify_der` gives `true` for tcIds 5 and 7 (its high-S twin), and `false` for tcIds 6 (`s` without its leading zero), 8 and 9 (BER sequence lengths). In the P1363 file, tcIds 1 and 147 (high `s`) give `true`, and tcIds 164 (`r > n`) and 165 (`s > n`) give `false`. With tcId 1's message and signature, the key compressed by `Qy`'s parity, and the bare 96-byte `Qx \|\| Qy`, give `false`; tcId 1's signature cut to 95 bytes gives `false`. None of them fails the call. |
| **SV13** RS256 accepts | a wrong DigestInfo, a hash over the wrong bytes, or a big-endian/little-endian slip in `n` or `e` | `rsa_signature_2048_sha256_test.json` tcIds 1 to 7, with `n` and `e` from the group's `publicKey.modulus` and `publicKey.publicExponent`, give `true`. The JWS of [RFC 7515 Appendix A.2](https://www.rfc-editor.org/rfc/rfc7515#appendix-A.2), with `msg` its ASCII JWS Signing Input and `n` and `e` from its JWK, gives `true`, and with the last byte of the signing input changed gives `false`. tcId 1 with one leading zero byte added to `n` gives `true`. |
| **SV14** PKCS#1 v1.5 is encode-and-compare | a padding parser that accepts BER, trailing garbage or a missing NULL (Bleichenbacher 2006 forgeries against `e = 3`) | Over all of `rsa_signature_2048_sha256_test.json`, each `invalid` case gives `false`, among them tcIds 236 and 237 (the message not hashed), 244 and 245 (`sig ≥ n`) and 246 (two bytes too long). tcId 8, which Wycheproof marks `acceptable` (`MissingNull`), gives `false`: the expected value follows from §9.2's encoding, which the rule compares byte for byte. |
| **SV15** PS256 with a fixed salt | salt-length auto-detection, a wrong MGF hash, or a wrong `emBits` mask | Over all of `rsa_pss_2048_sha256_mgf1_32_test.json` with `rsa.verify_pss_sha256`, each `valid` case gives `true` (tcIds 73 and 74 among them: salts of all zero and all one bits) and each `invalid` case gives `false`. Each `valid` case of `rsa_pss_2048_sha256_mgf1_0_test.json` gives `false`, since its salt is empty and the rule fixes 32 bytes. |
| **SV16** RSA key bounds | a small or even key accepted, or a bad key that fails the call | Each gives `false` and none fails the call: the nine SHA-256 cases of `rsa_pkcs1_1024_sig_gen_test.json` (marked `acceptable` with `SmallModulus`), SV13's tcId 1 with `e` replaced by `01 00 00` (even) and by `01` (below 3), with `e` given as nine bytes `01 00 00 00 00 00 00 00 01` (≥ 2^33), with its signature cut to 255 bytes, and with the modulus replaced by either an even 256-byte integer or the 8201-bit odd integer encoded as `01`, 1023 zero bytes, then `01`. |
| **SV17** reference charge | a per-byte charge, a missing weight, or RSA's modular exponentiation lowered as a loop | In a core test body, on the reference evaluator, `bound bytes 0 { bound steps 2048 { rsa.verify_pkcs1_sha256(n, e, m, s) } }` gives `Ok(Ok(true))` for SV13's tcId 1 and `bound steps 2047` gives `Error(OutOfTime(steps: 2047))`; the same two scopes over `rsa.verify_pss_sha256` give the same for `rsa_pss_2048_sha256_mgf1_32_test.json` tcId 1. Both messages are empty. `p384.verify` for its P1363 tcId 1, whose message is 6 bytes, gives `Ok(Ok(true))` under 8193 and refuses under 8192. The arguments are locals bound outside the scopes. By hand from MEM-30's table: the weight (RSA 2048, P-384 8192), one step for a nonempty message under the quantum, and nothing admitted. |
| **SV18** Ed25519 edge vectors | a verifier change that switches between the weak-point-refusing, plain cofactorless or cofactored (ZIP-215) acceptance sets, or checks `S <= L` instead of `S < L` | All 12 vectors of "Taming the many EdDSAs" (`novifinancial/ed25519-speccheck`, `cases.json` 0–11), selected ZIP-215 vectors (`hdevalence/ed25519consensus`, `zip215_test.go` cases 0, 8, 12, 14, 112, 168, 182), ZIP-215 case 0 with `S = L` (`[L]B = [0]B`), and Wycheproof `ed25519_test.json` tcIds 18 and 151. One hand-built case has a mixed-order key `[a]B + T`, with `T` of order 8, and the order-4 point `00…00` as `R`; Python integers checked that it satisfies the equation. Expected verdicts follow the rule above: `true` only for speccheck case 3 (mixed `A` and `R`). Each other case gives `false`. Speccheck cases 0–2, 10 and 11, ZIP-215 cases 0, 14, 112, 168 and 182, and the hand-built case have a weak `A` or `R`. Cases 4–5 satisfy only the cofactored equation. `S = L`, `S > L` and `S >> L` (cases 6–7, tcId 18) fail the scalar check. Non-canonical `R` (cases 8–9, ZIP-215 cases 8 and 12, tcId 151) is weak. |

The laws are cases in the core contract harness, in `core/core/tests/ed25519.hirsel`,
`core/core/tests/p256.hirsel`, `core/core/tests/p384.hirsel` and `core/core/tests/rsa.hirsel`.
SV11, SV14 and SV15 walk whole Wycheproof files, which are checked in under
`core/core/tests/vectors/` byte for byte from their sources. They take no capability, so the shared walker's `--backend all`
runs each on the evaluator, Cranelift dev and LLVM release ([README](../../core/std/tests/README.md)).

## ML-DSA-65

```hirsel core
// module mldsa65
pub fn verify(key: Bytes, msg: Bytes, sig: Bytes) -> bool
```

`mldsa65.verify` is pure ML-DSA-65 with an empty context: `ML-DSA.Verify(pk, M, σ, ctx)`,
[FIPS 204](https://csrc.nist.gov/pubs/fips/204/final) Algorithm 3, with the ML-DSA-65
parameter set, `key` as `pk`, `msg` as `M`, `sig` as `σ` and `ctx` empty. It returns `true`
exactly when `sig` is a valid signature of all of `msg` under `key` by the rule below, and
`false` otherwise. As for the other verifiers, no input makes the call fail and the answer
does not say which check failed. HashML-DSA (Algorithms 4 and 5), a nonempty context and a
caller-supplied `μ` are not offered. The type is `ed25519.verify`'s, and a caller separates
domains inside `msg`, as callers of `ed25519.verify` do: a second separation mechanism next to
that one would be a second place for two callers to disagree.

The parameters are FIPS 204 Table 1's for ML-DSA-65: `q = 8380417`, `d = 13`, `τ = 49`,
`λ = 192`, `γ1 = 2^19`, `γ2 = (q − 1) / 32 = 261,888`, `(k, l) = (6, 5)`, `η = 4`,
`β = τ · η = 196` and `ω = 55`. A public key is 1952 bytes, `ρ` (32) then `t1` (1920). A
signature is 3309 bytes, `c̃` (48), then `z` (3200), then the hint `h` (61). `H` is SHAKE256.

The result is `false` unless all of these hold:

- `key` is exactly 1952 bytes and `sig` exactly 3309 bytes. Any other length gives `false`
  and does not fail the call, as SV5 requires of Ed25519. Every 1952-byte key decodes:
  `pkDecode` reads `t1` as 10-bit coefficients, every value of which is one, so a key of the
  right length is never refused for its form.
- `HintBitUnpack` of the last 61 bytes of `sig` does not return `⊥`.
  For each of the `k` polynomials in turn, its cumulative count, the byte at `ω + i`, is at
  least the count before it and at most `ω`; the hint indices of each polynomial strictly
  increase; and every index byte after the last polynomial's count is zero. Each hint vector
  then has exactly one encoding, so a valid signature cannot be re-encoded into a second valid
  one: that malleability is what strong unforgeability excludes.
- `‖z‖∞ < γ1 − β`: every coefficient of `z`, centred mod `q`, has an absolute value below
  `524,092`. `z` is packed as `γ1 − z` in 20 bits per coefficient, so every coefficient in
  `[−γ1 + 1, γ1]` decodes and a decoded `z` can lie outside the bound. The comparison is
  strict: a coefficient of exactly `γ1 − β` or `−(γ1 − β)` gives `false`.
- `c̃` equals `c̃′` of `ML-DSA.Verify_internal(pk, M′, σ)` (Algorithm 8), with
  `M′ = 00 00 ‖ msg`: the domain byte 0 of pure ML-DSA, the context length 0 and no context
  bytes. There `tr = H(pk, 64)`, `μ = H(tr ‖ M′, 64)`, `c = SampleInBall(c̃)`,
  `Â = ExpandA(ρ)`, `w′ = NTT⁻¹(Â ∘ NTT(z) − NTT(c) ∘ NTT(t1 · 2^d))`,
  `w1′ = UseHint(h, w′)` and `c̃′ = H(μ ‖ w1Encode(w1′), 48)`. `c̃` and `c̃′` are compared
  whole, byte for byte.

**Backend.** The kernel is one Rust module in `hirsel-core-net`, the crate that holds the
other signature kernels. `secret`'s ML-DSA-65 signing, generation and public-key derivation
call the same module ([TLS-5](tls.md#tls-5-secrets)), and so does the driver's command-line
signer, so a signer and a verifier built by one toolchain share one encoder. The module
wraps the portable instantiation of `libcrux-ml-dsa` 0.0.12, and only that one: the crate's
build scripts, which would compile vector code beside it, do not run. It was chosen over
RustCrypto `ml-dsa` 0.1.2, which passes the same vectors, because it verifies in about 37%
fewer instructions, signs in about half, and needs less stack (128 KiB to verify, 192 KiB
to sign). ring 0.17.14 has no ML-DSA. The freestanding Wasm32 compute runtime has no
ML-DSA-65 kernel, so that target refuses `mldsa65.verify` at compile time.

**Charge.** `mldsa65.verify` is `noalloc` and takes one step plus its work steps
([MEM-30](budgets.md#mem-30-step-bounds)): the weight of its row and one step for each
quantum, or part, of `msg`. The weight covers the work no argument length changes: decoding,
`ExpandA` from `ρ`, `tr` over the 1952-byte key, the transforms, `SampleInBall` and
`w1Encode`. The quantum covers absorbing `msg` into `μ`. Both are chosen by MEM-30's rule,
against the same per-step time target as the Ed25519 row and on the same engines, and rounded
to a power of two: weight 1024 and quantum 32.

**Determinism.** The answer is a function of the three byte strings alone. Verification is
not a host or provider operation, nothing about it is recorded, and replay computes it again.
Every code path the backend takes gives the same answer, so by
[SEM-8](semantics.md#sem-8-determinism) a run behaves the same on every CPU. The inputs are
public, so the time a call takes may depend on them.

### ML-DSA-65 laws

The Wycheproof files are `mldsa_65_verify_test.json` and `mldsa_65_sign_seed_test.json` in
`testvectors_v1/` at [C2SP/wycheproof](https://github.com/C2SP/wycheproof), cited by `tcId`.
The key is the group's `publicKey`, and a case without `ctx` has the empty context. The ACVP
files are `prompt.json` and `expectedResults.json` of `ML-DSA-keyGen-FIPS204`,
`ML-DSA-sigGen-FIPS204` and `ML-DSA-sigVer-FIPS204` in `gen-val/json-files/` at
[usnistgov/ACVP-Server](https://github.com/usnistgov/ACVP-Server), cited by `tgId` and
`tcId`. Their ML-DSA-65 groups are keyGen tgId 2, sigGen tgIds 3, 10, 15 and 22, and sigVer
tgIds 3 and 10; the other ML-DSA-65 groups are HashML-DSA and external-`μ` groups, which
nothing here offers. The Wycheproof files are checked in under `core/core/tests/vectors/mldsa65/`
byte for byte. The ACVP files, about 11 MB whole, are checked in under its `acvp/` as
extractions: each is its source with every group but those above removed, by
`acvp/extract.py`, and nothing else changed.

| law | bug | oracle and setup |
|---|---|---|
| **ML1** Wycheproof verify | a departure from FIPS 204 anywhere the file probes it: the sampling edges of `SampleInBall` and `ExpandA` (tcIds 59, 60 and 74 to 77; 135 to 137, which sample 0, `q − 1` and the rejected `q`), the `Decompose` and `UseHint` boundaries (61 to 68, 140 to 147, 161 and 162), a string comparison of `c̃` that stops at a zero byte (134), and `tr` hashed over a key of the wrong length (158 and 159) | Over all of `mldsa_65_verify_test.json`, `mldsa65.verify(publicKey, msg, sig)` gives `true` exactly when the case is `valid` and has no `ctx` or an empty one, and `false` otherwise. The file has no `acceptable` case, and no case fails the call. |
| **ML2** strict norm bound | `≤` where FIPS 204 has `<`, a norm taken before centring mod `q`, or no bound check at all, which accepts responses outside the bound that the scheme's unforgeability rests on | Within ML1's walk: tcIds 138 and 139, whose `z` has one coefficient of exactly `γ1 − β` and `−(γ1 − β)`, give `false`; tcIds 84 to 133, each with one coefficient past the bound in one direction, give `false`; tcId 61, whose largest coefficient lies just below the bound, gives `true`. The expected values come from Algorithm 8's `‖z‖∞ < γ1 − β`. |
| **ML3** strict hint encoding | a `HintBitUnpack` that accepts unsorted, repeated or surplus indices, ignores nonzero padding or reads past the 61 hint bytes: the first three make a second encoding of a valid signature, and the last reads out of bounds | Within ML1's walk: tcIds 16 (indices in reverse order), 17 and 20 (more than `ω` hints), 18 (nonzero padding), 19 (a repeated index), 150 (a count below the one before it), and 151, 152 and 160 (counts that point past the hint section or overlap it) give `false`; tcIds 148 (exactly `ω` hints) and 149 (a polynomial with none) give `true`. The expected values come from `HintBitUnpack`. |
| **ML4** empty context | a context taken from anywhere, or `M′` built without its two-byte prefix | Within ML1's walk: tcIds 1 and 2, signed with an empty context, give `true`; tcIds 3 and 4, valid under contexts of 7 and 255 bytes, give `false`, because `mldsa65.verify` builds `M′` with the empty context. |
| **ML5** lengths | a wrong length that fails the call, reads past the carrier, or is accepted | Within ML1's walk: tcIds 6, 7 and 157 (signatures of 3308 and 3310 bytes) and 69, 70, 158 and 159 (keys of 1951 and 1953 bytes) give `false`. Besides the walk: tcId 1's key and message with an empty signature, and its message and signature with an empty key, give `false`, and neither fails the call. |
| **ML6** ACVP | key generation that hashes `ξ` without the bytes `k` and `l`, a wrong `ExpandMask` counter or rejection loop, hedged signing that ignores `rnd`, or `M′` framed wrong around a context | In the backend module's Rust tests: for keyGen tgId 2, `ML-DSA.KeyGen_internal(seed)` gives the case's `pk` and `sk`; for sigGen tgIds 3 and 15 (pure, deterministic and hedged with the case's `rnd`), `ML-DSA.Sign` over the case's message and context gives its `signature`; for tgIds 10 and 22, `ML-DSA.Sign_internal` with the case's message as `M′` gives it; for sigVer tgIds 3 and 10, the verdict is the case's `testPassed`. These cases run below `core` because their private keys are expanded `sk` values, which `secret` refuses, and most of their contexts are nonempty. In the core harness, sigVer tgId 3's one case with an empty context, tcId 39 (`modified message`), gives `false` through `mldsa65.verify`. |
| **ML7** reference charge | a kernel lowered as library code that loops, a charge per byte of the key, or a missing weight | With `W` and `Q` the weight and quantum of `mldsa65.verify`'s MEM-30 row and `n = W + ceil(11 / Q)`, in a core test body, whose calls of core functions take no call step, on the reference evaluator `bound bytes 0 { bound steps n { mldsa65.verify(k, m, s) } }` gives `Ok(Ok(true))` for tcId 1, whose message is 11 bytes, and `bound steps n − 1` gives `Error(OutOfTime(steps: n − 1))`. The arguments are locals bound outside the scopes. By hand from MEM-30's table: the weight, one step per quantum or part of the message, and nothing admitted. |
| **ML8** seed round trip | a generation that derives another key than `ML-DSA.KeyGen_internal` from the same `ξ`, a seed-form document `sign` reads otherwise, a signature over another `M′` than the verifier's, or `rnd` not taken from the `Random` | Each ACVP keyGen tgId 2 `seed`, tcIds 26 to 50, sealed under `seed(mldsa65)`, through `secret.sign_key_from_seed(MlDsa65, seed, "sign(mldsa65)", mut public)` appends exactly that case's `pk` to `public`, and `secret.public_key` of the key gives it again. `secret.sign` with tcId 26's key, `MlDsa65`, a `provide.random_tape` of 32 bytes and a message appends 3309 bytes, which `mldsa65.verify` with that `pk` accepts. For each `valid` case of `mldsa_65_sign_seed_test.json` with a `msg`, no `rnd` and no `ctx` or an empty one, the same steps from `privateSeed` give `publicKey`, and a tape of 32 zero bytes gives `sig` byte for byte; tcId 109, with its `rnd` on the tape, gives its `sig`. The seeds of tcIds 91 to 93, of 0, 31 and 33 bytes, give `Invalid`. Sealing a seed under `seed(mldsa65) mac` is `Invalid`: a `seed(<alg>)` use stands alone. |

ML1 to ML7 are cases in `core/core/tests/mldsa65.hirsel`, except ML6's ACVP walk, which is in
the Rust tests of the backend module in `hirsel-core-net`. ML1 walks the whole Wycheproof file
once, and ML2 to ML5 name cases of that walk: a red there names the law its case belongs to,
and they add no case of their own beyond ML5's two empty carriers. ML8 is there too, with
the ACVP keyGen tgId 2 walk, and the refusal of a policy that mixes `seed(mldsa65)` with
`mac`. The core cases take no capability, so the shared walker's
`--backend all` runs each on the evaluator, Cranelift dev and LLVM release
([README](../../core/std/tests/README.md)).

## Argon2id

```hirsel core
pub type Argon2Cost { memory_kib: u32, passes: u32, lanes: u32 }
pub type Argon2Error = Params | Capacity(Capacity)
pub fn id(password: Bytes, salt: Bytes, key: Bytes, data: Bytes, cost: Argon2Cost, len: u64, mut out: Bytes) -> Result[(), Argon2Error]
```

`argon2.id` computes Argon2id version `0x13`, the function `H` of
[RFC 9106](https://www.rfc-editor.org/rfc/rfc9106) §3, with `password` as `P`, `salt` as
`S`, `key` as the secret value `K`, `data` as the associated data `X`, `memory_kib` as `m`,
`passes` as `t`, `lanes` as `p` and `len` as the tag length `T`. It appends the `len` tag
bytes to the spare capacity of `out`. `key` and `data` are empty in ordinary password
hashing; they are there because RFC 9106's own test vector uses them. Lanes run serially
within one hash, which gives the same tag as parallel lanes. Only
version `0x13` exists here: RFC 9106 specifies no other.

The results, decided in this order:

- `Params` before any work, admitting nothing and taking no step beyond the call's own,
  when any of these fails: `1 ≤ lanes ≤ 2^24 − 1`, `memory_kib ≥ 8 × lanes`, `passes ≥ 1`,
  `4 ≤ len ≤ 2^32 − 1`, `8 ≤ len(salt) ≤ 2^32 − 1`, `len(password) ≤ 2^32 − 1`,
  `len(key) ≤ 2^32 − 1` and `len(data) ≤ 32`. All but the last two bounds are RFC 9106 §3.1's;
  the eight-byte salt floor and the 32-byte associated-data ceiling are the RustCrypto
  crate's, refused here explicitly rather than inherited as a hidden failure.
- `Capacity(c)` before any work, with `len` as `requested`, when the tag does not fit the
  spare of `out`. Nothing is appended.
- The work charge, below. When the current bound has too few steps it raises `OutOfTime` at
  the call, having admitted and computed nothing.
- `Capacity(c)` when the limit refuses the working memory, below, with nothing computed.
- A pooled native Unit needs stackful parking and a bounded host helper before it can
  publish the hash. If it cannot park, it stops with `StackfulUnits`. If no helper can
  service the call, it stops with `HostThreads`. Both stops refund the working memory and
  leave the output length unchanged. If both limits refuse, `StackfulUnits` wins.
- `Ok(())` with the tag appended.

**Charge.** The call takes one step, as every core call does, and then one further step
for each 1 KiB block compression the parameters choose: `passes × m′`, where
`m′ = 4 × lanes × ⌊memory_kib / (4 × lanes)⌋` is the block count RFC 9106 §3.2 rounds
`memory_kib` down to. The steps are taken at the call, before the memory is admitted and
before any work, as `secret.scram_sha256` takes its iteration steps
([MEM-30](budgets.md#mem-30-step-bounds)). This is MEM-30's per-unit exception and not the
one step of `sha256.blocks`, because here the work is not bounded by any length a limit
bounds: `passes` alone can make a call with small arguments run for an hour, and a
stored hash that names its own cost is outside input. The
initial and final BLAKE2b hashing is bounded by the argument lengths and is covered by the
call's own step. The call then admits `1024 × m′` bytes of working memory from the
current limit ([MEM-24](budgets.md#mem-24-logical-charges)), zeroes it after the tag is
computed and refunds it before it returns. The tag lands in capacity the caller holds, so
nothing else is admitted from the payer. The pooled Unit parks while the helper computes.
On generation stop it can remove queued work. It retains the operands and the charge
until a started helper is finished and only appends a tag on a live completion.

**Determinism and timing.** The tag is a function of the arguments alone. The kernel is a
pure computation: it passes no replay point and replay computes it again. The engine may
use the crate's vector code; the tag is the same on every CPU (SEM-8). Argon2id's first
half pass addresses memory independently of the password, and the rest addresses it by
the data, as RFC 9106 §3.4 designs; no further constant-time property is required or
claimed. The kernel is RustCrypto `argon2` 0.6.0 with `Algorithm::Argon2id`,
`Version::V0x13` and `Argon2::new_with_secret` for a nonempty `key`, computing with
`hash_password_into_with_memory` over the admitted blocks.

**Std.** `std.argon2` is library code over the kernel. Its `PhcError` has two cases,
`Malformed` and `Argon2(Argon2Error)`.

```hirsel
fn hash(mut out: String, password: Bytes, salt: Bytes, cost: Argon2Cost) -> Result[(), std.argon2.PhcError] {
  std.argon2.hash(mut out, password, salt, cost)
}
fn verify(password: Bytes, phc: Bytes) -> Result[bool, std.argon2.PhcError] {
  std.argon2.verify(password, phc)
}
fn recommended() -> Argon2Cost { std.argon2.recommended() }
```

`hash` computes a 32-byte tag and writes
`$argon2id$v=19$m=<m>,t=<t>,p=<p>$<salt>$<tag>`, the PHC string format that libargon2 and
RustCrypto write, with decimal parameters without leading zeros and the salt and tag in
standard base64 without padding. `verify` parses exactly that form, recomputes with the
decoded salt, the parameters and the decoded tag's length, and compares the tags with
`hmac.equal`, whose time depends only on the lengths. Any other text is `Malformed`: another
variant (`argon2i`, `argon2d`), a version other than `19` or none, parameters out of order
or repeated, a `keyid` or `data` field, base64 with padding or outside the alphabet, and a
tag shorter than 4 bytes. A well-formed string whose parameters the kernel refuses gives
`Argon2(Params)`. The salt is the caller's, drawn with `host.random`; `std.argon2` takes no
capability. `recommended` returns RFC 9106 §4's second recommendation, `m = 65536`, `t = 3`,
`p = 4`, which costs `196,609` steps and 64 MiB.

A password sealed as a `Secret` derives a key with `secret.derive_argon2id`
([TLS-5](tls.md#tls-5-secrets)). It uses the same Argon2id parameters, block steps
and working-memory charge. TLS-5 defines the child policy, storage charge and
refusal order.

### Argon2id laws

In the scoped laws, `out` is moved into the scope and returned with the result, since
MEM-30 refuses a body that lends `mut` a place declared outside it; the other arguments are
locals bound outside.

| law | bug | oracle and setup |
|---|---|---|
| **AR1** RFC vector | a wrong `H0` (missing `K` or `X`, wrong length prefixes), wrong addressing, or Argon2i or Argon2d computed | `argon2.id` with `P` 32 bytes `01`, `S` 16 bytes `02`, `K` 8 bytes `03`, `X` 12 bytes `04`, `m = 32`, `t = 3`, `p = 4` and `len = 32` appends RFC 9106 §5.3's tag. |
| **AR2** reference vectors and PHC | a lane-count or memory-size slip that only shows at larger `m`, or a PHC encoding that other implementations do not read | The seven `Argon2_id` `hashtest` cases in [phc-winner-argon2](https://github.com/P-H-C/phc-winner-argon2) `src/test.c` (password `password` or `differentpassword`, salt `somesalt`, `m` from 2^8 to 2^18, `t` from 1 to 4, `p` 1 or 2): `argon2.hash` returns each case's PHC string exactly, and `argon2.verify` of it gives `true`. The same string with its tag's last character changed so the decoded tag differs gives `false`. |
| **AR3** parameter refusals | a refusal after work, or a crate error that fails the call | Each gives `Params`, appends nothing and, under `bound bytes 0 { bound steps 1 { ... } }` with its arguments bound outside, returns `Ok(Ok(Error(Params)))`: `m = 15, p = 2`; `t = 0`; `p = 0`; `p = 2^24`; a 7-byte salt; `len = 3`; 33 bytes of `data`. |
| **AR4** per-block charge | the work counted as one step, `m` not rounded down, or the steps taken after the work | With AR2's `m = 256, t = 2, p = 2` case (`m′ = 256`, so 512 blocks), `bound steps 513 { ... }` succeeds and `bound steps 512 { ... }` gives `Error(OutOfTime(steps: 512))` with nothing appended to `out`. With `m = 259` and otherwise the same, `m′` is still 256 and the same two bounds give the same two results. By hand from RFC 9106 §3.2 and MEM-30. |
| **AR5** memory admission | working memory taken from nowhere, kept after return, or admitted before the steps | Under a limit with `262,143` bytes free, AR4's call gives `Capacity(c)` with `c.requested = 262,144`; with `262,144` free it succeeds, and afterwards the limit has `262,144` free again. |
| **AR6** PHC strictness | a lenient parser that accepts a downgraded variant or version | Starting from AR2's first string, `argon2.verify` gives `Malformed` for `$argon2i$` in its place, `v=16`, `v=` removed, `t=2,m=65536` swapped, `m=065536`, a trailing `=` on the salt, and `,keyid=AAAA` after the parameters. |

The laws are cases in `core/core/tests/argon2.hirsel` and `core/std/tests/argon2.hirsel`
with `--backend all`. AR2's larger cases take a quarter of a GiB and a fraction of a second
each on native engines; on the evaluator only the `m = 256` cases run.

## HSE1 sealed objects

An HSE1 object is a byte string sealed to between 1 and 64 recipient public keys. Whoever
holds a recipient's key can open it, and whoever holds only public keys can make one. The
module `hse1` seals and opens an object one chunk at a time, in the caller's buffer.

```hirsel core
// module hse1
pub type Purpose = Chunks | Checkpoint
pub type Object { deployment: Bytes, tenant: Bytes, namespace: Bytes, object: Bytes, purpose: Purpose, generation: u64 }
pub type Commitment { header: Inline[u8, 48], recipients: Inline[u8, 48], root: Inline[u8, 48] }
pub opaque resource type Sealer
pub opaque resource type Opening

pub fn seal(o: Object, epoch: u64, recipients: List[Bytes], len: u64, r: Random, mut headers: Bytes) -> Result[Sealer, KeyError]
pub fn seal_chunk(mut s: Sealer, mut chunk: Bytes) -> Result[(), KeyError] noalloc
pub fn open(key: Secret, o: Object, epoch: u64, c: Commitment, headers: Bytes) -> Result[Opening, KeyError]
pub fn open_chunk(mut o: Opening, index: u64, proof: Bytes, mut chunk: Bytes) -> Result[(), KeyError] noalloc
pub fn recipient(key: Secret, mut public: Bytes) -> Result[u64, KeyError]
```

`KeyError` is [TLS-5](tls.md#tls-5-secrets)'s. A recipient key is a `Secret` whose one use
is `store_restore` (TLS-5).

### The object

Every integer is big-endian. A *vec* is a `u32` length and then that many bytes. SHA-384
of the concatenation of its arguments is written `S(…)`.

**The header H** is these fields in order:

| Field | Bytes |
| --- | --- |
| magic | ASCII `HSE1` |
| suite | one byte, 2 |
| deployment, tenant, namespace, object | four vecs, each of at most 255 bytes |
| purpose | one byte: 5 for `Chunks`, 6 for `Checkpoint` |
| generation | `u64` |
| use ceiling | a vec holding the canonical text of a TLS-5 policy. This module writes and accepts the one word `store_restore` |
| nonce | 32 random bytes |
| chunk size | `u32`, 65,536 |
| length | `u64`, the plaintext length, at most 67,108,864 |

The *header digest* is D = S(`"hirsel sealed header v1"` ‖ H).

**The recipient header R** is the epoch as a `u64`, the recipient count n as a `u16`, and
n entries in strictly increasing order of recipient id. An entry is the id (48 bytes), a
vec of 1,568 bytes (the encapsulated key) and a vec of 48 bytes (the wrapped data key). A
recipient's *id* is S(`"hirsel recipient v1"` ‖ `02` ‖ `00 00 06 20` ‖ its public key). The
**MAC** follows R, 48 bytes. The *recipient digest* is S(R ‖ MAC).

**Suite 2** is the only suite. A recipient public key is an ML-KEM-1024 encapsulation key
of 1,568 bytes (FIPS 203). The object has one random 32-byte data key. Each entry wraps
it with single-shot HPKE in base mode (RFC 9180 §6.1) under ML-KEM-1024, HKDF-SHA384 and
AES-256-GCM (KEM `0x0042`, KDF `0x0002`, AEAD `0x0002`), with `info` = `"hirsel sealed wrap v1"` ‖ `02` ‖ D and associated data
D ‖ id ‖ epoch. Two keys come from the data key by HKDF-SHA384 with D as salt: the
48-byte MAC key under `info` `"hirsel recipient header v1"`, and the 32-byte payload key
under `info` `"hirsel payload aes v1"`. The MAC is HMAC-SHA384 over D ‖ R.

**The chunks.** The plaintext is cut into chunks of 65,536 bytes. The last chunk holds
the rest, and an empty plaintext is one empty chunk, so an object has between 1 and 1,024
chunks and its length fixes each chunk's length. Chunk i is sealed with AES-256-GCM
under the payload key, with the nonce `00 00 00 00` ‖ i as a `u64` and the associated
data D ‖ i as a `u64` ‖ the chunk's plaintext length as a `u32` ‖ one byte that is 1 for
the last chunk and 0 otherwise. A sealed chunk is the ciphertext and then its 16-byte
tag.

**The tree.** Leaf i is S(`00` ‖ D ‖ i as a `u64` ‖ sealed chunk i). A node is
S(`01` ‖ left ‖ right). One leaf is its own root. A tree of n > 1 leaves gives its left
side the largest power of two below n and its right side the rest, the shape of
[RFC 6962 §2.1](https://www.rfc-editor.org/rfc/rfc6962#section-2.1). The *inclusion proof*
of a leaf is the sibling digest at each level, from the leaf's level up to the root's
children.

**The commitment** of an object is D, its recipient digest and its root. D covers every
header field, the length among them. The recipient digest covers the epoch, every
recipient and the MAC. The root covers every sealed chunk with its position. A writer
that signs the three has signed the whole object, and a reader that holds them from a
signed record needs nothing from the object itself to decide what it will open.

### Sealing

`seal(o, epoch, recipients, len, r, mut headers)` starts an object of `len` plaintext
bytes for the public keys in `recipients`, in any order. It appends H ‖ R ‖ MAC to the
spare of `headers` and answers a `Sealer`. The results, in this order:

- `Invalid` before issue: a field of `o` longer than 255 bytes; `len` above 67,108,864;
  fewer than 1 or more than 64 recipients; a recipient that is not 1,568 bytes; two
  equal recipients.
- `Capacity(c)` before issue: the headers do not fit the spare of `headers`, with their
  length as `requested`; or the current limit refuses the sealer's charge of 512 bytes.
- `Invalid` as a delivery: a recipient that is not a valid encapsulation key (FIPS 203
  §7.2). Nothing is appended.
- The `Sealer`, with the headers appended.

`seal_chunk(mut s, mut chunk)` seals the next chunk. `chunk` holds that chunk's plaintext.
The operation encrypts it in place and appends the tag to the spare, so `chunk` becomes
the sealed chunk. The sealer numbers the chunks itself: the first call seals chunk 0 and
each call the next, and no call names an index. The results, in this order:

- `Invalid`: every chunk of the object is sealed, or `chunk` does not hold exactly the
  next chunk's length.
- `Capacity(c)`: the spare of `chunk` is under 16 bytes.
- `()`.

A refusal changes neither the sealer nor `chunk`. Nothing ends an object but its last
chunk. A sealer dropped before that has made no object: H states the length, and no
reader accepts fewer bytes.

`seal` draws 64 bytes from `r`, the nonce and then the data key, and then 32 bytes for
each recipient in id order, the ML-KEM encapsulation randomness. The draws follow
[TLS-8](tls.md#tls-8-packet-ciphers-and-key-agreement)'s rule: a host `Random` draws
from the host's source and the bytes never pass the replay point, and a virtual `Random`
makes the object a function of its stream.

### Opening

`open(key, o, epoch, c, headers)` opens an object for one recipient. `headers` is the
object's H ‖ R ‖ MAC, and `c` is the commitment the caller holds for it. This is the
only operation that uses the recipient key for the object. The results, in this order:

- `Denied` before issue: `key` does not permit `store_restore`.
- `Invalid` before issue: a field of `o` longer than 255 bytes.
- `Capacity(c)` before issue: the current limit refuses the opening's charge of 66,048
  bytes.
- `Denied`: `headers` is not an H with the fields of `o`, the use ceiling
  `store_restore`, the chunk size 65,536 and a length within the limit, then an R for
  `epoch`, then a MAC, with nothing after; or H does not hash to `c.header`; or R ‖ MAC
  does not hash to `c.recipients`; or the key's id is not among R's recipients. No key
  is used.
- `Tampered`: the data key does not unwrap under the key, or the MAC does not verify.
- The `Opening`.

`open_chunk(mut o, index, proof, mut chunk)` opens chunk `index`. `chunk` holds that
sealed chunk and `proof` its inclusion proof, 48 bytes a digest. On success `chunk`
becomes the plaintext, 16 bytes shorter. Chunks open in any order, any number of them,
and any of them more than once. The results, in this order:

- `Tampered`: an earlier call on `o` answered `Tampered`. No key is used.
- `Invalid`: `index` is not a chunk of the object, or `proof` is not a whole number of
  digests.
- `Denied`: `chunk` is not that chunk's length plus 16; or `proof`, applied to the
  chunk's leaf, does not give `c.root` with exactly the digests of that leaf's path. No
  key is used.
- `Tampered`: the tag does not verify.
- `()`.

A refusal leaves `chunk` as it was, and no unverified plaintext reaches the program.

`recipient(key, mut public)` appends the 1,568-byte public key of `key` to the spare of
`public` and answers 1,568. It is `Denied` before issue when `key` does not permit
`store_restore`, and `Capacity(c)` when the spare is shorter.

### Failed opens

A *failed open* is a use of an object's keys on bytes that do not verify. It is what an
attacker who can choose those bytes learns from.

- `Tampered` is the only result that is a failed open. Every other refusal is decided
  from public bytes and the commitment, before any key is used.
- An `Opening` stands for at most one failed open. After its first `Tampered`, every
  call on it answers `Tampered` and uses no key.
- A chunk reaches the cipher only when its proof gives the committed root, and the
  headers reach the recipient key only when they hash to the commitment. So a party that
  cannot make the caller's commitment cannot cause a failed open, whatever bytes it
  supplies.

The module keeps no count across openings. A caller that must bound the failed opens
under one data key records one durable charge against D before each `open`, refuses
`open` at its bound, and may remove the charge after any outcome that held no
`Tampered`. The failed opens under that key are then at most the charges that stand.
Store's backup reader does this with a bound of 1,024
([STORE-SPEC §15.3](../../core/programs/store/STORE-SPEC.md)).

### Keys, memory and replay

- **Keys.** The recipient key's bytes are a `Secret`'s and stay in run-owned host memory
  (TLS-5). The host builds the provider's key from them inside `open` and `recipient`
  and frees it before the operation returns. The data key, the MAC key and the HPKE
  shared secrets exist only inside `seal` and `open`. The payload key lives in the
  `Sealer` or `Opening` and is erased when the sealer seals its last chunk and when
  either is dropped. None of them is a value the program can hold. The program holds
  the headers, the sealed chunks, the public keys and the chunks it opened.
- **Memory.** `seal_chunk` works in the caller's buffer and the host holds no chunk. An
  `Opening` holds one private chunk of 65,536 bytes, where a chunk is opened before it
  is copied out. The charges above are admitted at `seal` and `open` and refunded at
  the drop. Sealing or opening an object of any length needs one caller buffer of 65,552
  bytes.
- **Steps.** `seal_chunk` and `open_chunk` never wait. Each charges its call step and the
  [MEM-30](budgets.md#mem-30-step-bounds) work steps for the chunk's length after its
  preflight refusals. Time may depend on public lengths and never on key or plaintext
  values.
- **Replay.** Each operation is a provider operation
  ([CAP-5](capabilities.md#cap-5-provider-operations)): its issue and delivery pass the
  replay point. A recording holds no key. It holds the headers and chunks an operation
  delivered, so a recording of `open_chunk` is as sensitive as the plaintext it opened.
  On replay a sealer or opening has no key behind it and each call delivers the recorded
  result.

### HSE1 laws

| law | bug | oracle and setup |
|---|---|---|
| **E1** the chunked seal is the wire | a chunk numbered or flagged differently when sealed one at a time: an index off by one, the last-chunk byte on another chunk, a full-size last chunk | An object of 2 × 65,536 + 1 bytes made by an independent implementation (ML-KEM-1024 from FIPS 203, HKDF, HMAC and AES-GCM from a general library) with fixed draws. `seal` under a virtual `Random` with those draws, then three `seal_chunk` calls, give its headers and chunks byte for byte. A first chunk of 65,535 bytes, a fourth call and a spare of 15 bytes are refused as above. |
| **E2** a valid tag is not enough | the opener decrypts a chunk whose tag verifies and whose bytes the committed tree lacks | Seal two plaintexts of one length with the same draws and fields, A and B. They share D and the data key. Under A's commitment, with A's root and proofs from the independent implementation, `open_chunk(1)` with B's chunk 1 is `Denied`, and the same call with A's chunk 1 then opens. |
| **E3** one failed open per opening | a failed tag check leaves the opening usable | Change one bit of chunk 1 and commit the root of the changed bytes. `open_chunk(1)` is `Tampered`, and `open_chunk(0)` with the unchanged chunk 0 is then `Tampered`. Headers with one changed byte are `Denied` by `open`. |
| **E4** any order | the opener derives a chunk's nonce from the order of calls | The object of E1 opens to its plaintext with the chunks taken in the order 2, 0, 1. |

## Key state erasure

Hirsel zeroes the secret bytes and Argon2id working memory that it owns under the
respective rules. The AEAD, derivation, MAC, wrap and sign operations use uncharged,
run-owned memory. Their erasure guarantees exclude state held by the cryptographic
backend and earlier copies in registers and on the stack. An HSE1 sealer and opening erase
their payload key as [HSE1](#keys-memory-and-replay) says, under the same exclusions. TLS-8 defines which
[packet cipher state Hirsel erases](tls.md#tls-8-packet-ciphers-and-key-agreement).

### CT-1: Private kernel admission

`@private_kernel` declares a monomorphic function with private scalar inputs
and private buffer contents. The allocation address and length of a borrowed
byte buffer are public. Private control flow, indexing, division, traps,
callbacks, serialization and charges that depend on private data are refused.
Direct callees must also satisfy the kernel contract. A private function
cannot be taken as a callable or called from ordinary application code.

`core.ct.Mask` holds an opaque comparison result. `eq_fixed` requires equal
public lengths and reads every byte. `lookup_u8` requires a 256-byte table.
It reads the table at fixed addresses and combines the bytes with masks.
`select_u32` applies a mask to two words. The three unsigned value barriers
preserve the input bits through an opaque register dependency in native code.
`wipe` consumes a private region. Mechanical storage release erases every allocated byte before reuse,
including when a failed or exhausted finalizer abandons its body.

Admission of production key material requires inspection of the final linked
kernel for the specific backend, target, ISA and optimization settings.

### ML-KEM-768

`mlkem.generate(Kem768, random, mut public)` appends the 1,184-byte FIPS 203
encapsulation key and returns an opaque decapsulation key. Both generation and
encapsulation require a live OS Random. A virtual or recorded Random returns
`Denied` before consuming randomness or appending output.

`mlkem.public_from_bytes` checks the length and every encoded coefficient.
`mlkem.encapsulate` appends a 1,088-byte ciphertext on success. Its result and
the result of `mlkem.decapsulate` are KDF-only Secret designations. A ciphertext
of the wrong length returns `Invalid`. For a ciphertext of the correct length,
decapsulation uses FIPS 203 implicit rejection. The cached matrix is public.
The decapsulation key, seed buffer and arithmetic workspace occupy private
allocations erased on release. The freestanding Wasm32 core accepts deterministic
vector inputs and has no production Random provider.
