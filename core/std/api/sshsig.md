# SSH signatures

[API overview](../API.md). [OpenSSH public keys](ssh_key.md). [Base64](base64.md).
[TLS and secrets](../../../docs/spec/tls.md#tls-5-secrets).

`std.sshsig` signs and verifies the detached SSH signatures of
[PROTOCOL.sshsig](https://github.com/openssh/openssh-portable/blob/master/PROTOCOL.sshsig),
the format `ssh-keygen -Y sign` writes and `ssh-keygen -Y verify` checks. It verifies
`ssh-ed25519` and `sk-ssh-ed25519@openssh.com` signatures with the core `ed25519.verify`
and the `sha256` and `sha512` kernels, and signs with `secret.sign` under `Ed25519`.

```
pub type SshsigHash: key + send = Sha256 | Sha512
pub type Sshsig: send { key: ssh_key.Key, namespace: String, hash: SshsigHash, sig_kind: String, sig: Bytes, sk: Option[SkFields] }
pub type SkFields: key + send { flags: u8, counter: u32 }
pub type Verified: send { key: ssh_key.Key, sk: Option[SkFields] }
pub type SshsigError: send = Malformed | TooLarge | Version | Hash | Namespace
    | Unsupported(kind: String) | BadSignature | Key(ssh_key.KeyError) | Sign(KeyError)
pub const MAX_SIG: u64 = 16384
pub const USER_PRESENT: u8 = 1
pub fn signed_data(namespace: String, hash: SshsigHash, msg: Bytes) -> Bytes
pub fn parse(armored_or_binary: Bytes) -> Result[Sshsig, SshsigError]
pub fn verify(sig: Sshsig, namespace: String, msg: Bytes) -> Result[Verified, SshsigError]
pub fn sign(key: Secret, namespace: String, msg: Bytes, mut out: Bytes) -> Result[u64, SshsigError]
```

## Formats

The **signed data** is `byte[6] "SSHSIG"`, then `string namespace`, `string reserved`
(always empty), `string hash_algorithm` (`sha256` or `sha512`) and `string H(msg)`, each
`string` a big-endian `uint32` length and its bytes. `signed_data` returns it.

The **blob** is `byte[6] "SSHSIG"`, `uint32 version`, then `string publickey` (an
[`ssh_key`](ssh_key.md) blob), `string namespace`, `string reserved`,
`string hash_algorithm` and `string signature`. The signature is
`string "ssh-ed25519"` and `string` of the 64-byte Ed25519 signature, or, for a security
key, `string "sk-ssh-ed25519@openssh.com"`, `string` of 64 bytes, `byte flags` and
`uint32 counter` ([PROTOCOL.u2f](https://github.com/openssh/openssh-portable/blob/master/PROTOCOL.u2f)).

The **armored** form is `-----BEGIN SSH SIGNATURE-----`, LF, the padded standard base64
of the blob in lines, LF, and `-----END SSH SIGNATURE-----`, with one optional final LF.

## Invariants

1. **One parse.** `parse` takes the armored form when its input starts with the header,
   and the binary blob otherwise. In the armored form CRLF is read as LF, each line between
   header and footer is non-empty and holds only base64, and the joined base64 is
   canonical: other bytes, an empty line, missing padding or nonzero trailing bits are
   `Malformed`. A blob longer than `MAX_SIG`
   is `TooLarge`. A version other than 1 is `Version`, though `ssh-keygen` takes 0. A
   hash name other than `sha256` or `sha512` is `Hash`. An empty namespace, a non-empty
   reserved field, a trailing byte, a short field, or a signature whose framing or
   64-byte length is wrong is `Malformed`: no signer writes those, and a reader that took
   them would see one signature in many byte strings. A signature type name that does not
   belong to the key (invariant 3) is `Malformed` here too. A public key blob `ssh_key`
   refuses gives `Key(e)`. For an `Unsupported` key, the signature's type name must be an
   RFC 4251 §6 name and the rest of the signature field is kept unread in `sig`.
2. **Exact namespace.** `verify` compares `namespace` with the blob's byte for byte. Any
   other value, an empty one included, is `Namespace`. The namespace is the domain
   separation of PROTOCOL.sshsig, so it has no prefix, case or Unicode matching.
3. **Supported keys only.** A key that parsed to `Unsupported(kind)` gives
   `Unsupported(kind)` from `verify` before any hash is taken, so an `ssh-rsa`,
   `ecdsa-sha2-*` or `ssh-dss` blob is refused whatever its signature. The signature's
   type name must belong to the key (`ssh-ed25519` for `Ed25519`,
   `sk-ssh-ed25519@openssh.com` for `SkEd25519`), otherwise `Malformed`.
4. **What is verified.** For `Ed25519`, `ed25519.verify(pk, signed_data(namespace, hash,
   msg), sig)`. For `SkEd25519`, `ed25519.verify` over `SHA256(application) ‖ flags ‖
   counter ‖ SHA256(signed_data(…))`, flags one byte and counter big-endian. A false
   verdict is `BadSignature`.
5. **Policy is the caller's.** `verify` returns the key and, for a security key, its
   signed `flags` and `counter` in `Verified.sk`. It applies no user-presence, user-
   verification or counter policy: a caller that requires a touch checks
   `flags & USER_PRESENT != 0`. The `sk` fields of a `Sshsig` are unauthenticated until
   `verify` returns them.
6. **Signing.** `sign` reads the public key with
   `secret.public_key(key, Ed25519, …)`, hashes `msg` with SHA-512 (the `ssh-keygen`
   default), signs `signed_data` with `secret.sign(key, Ed25519, …)`, and appends the
   armored form, base64 lines of 70 characters as `ssh-keygen` writes them. It returns the
   bytes appended. An empty namespace is `Namespace`. A refusal from `secret` is
   `Sign(e)`. An error leaves `out` at its entry length. Ed25519 draws nothing, so `sign`
   passes `secret.sign` a `Random` that supplies no draw. `sign` and law SS5 land with
   the `secret.public_key` of [TLS-5](../../../docs/spec/tls.md#tls-5-secrets) (slice K2);
   until then the module has no `sign`.

- **Authority.** Verification needs none. Signing uses the key's `sign(ed25519)` use
  ([secrets](../../../docs/spec/tls.md#tls-5-secrets)).
- **Charging.** Work is linear in the signature and the message: one hash of `msg`, one
  of the signed data and, for a security key, one of the application, plus one Ed25519
  verification under its [MEM-30](../../../docs/spec/budgets.md#mem-30-step-bounds) row.
- **Replay.** Parsing and verification are pure. `sign`'s `secret` operations record
  their public key and signature, never the key.

## Laws

Cases sit in `core/std/tests/sshsig.hirsel`. The oracle is a checked-in table made with
`ssh-keygen -Y sign` and checked with `ssh-keygen -Y verify`: each row holds the
`ssh-keygen` version, the key's `.pub` line, its `ssh-keygen -l -E sha256` fingerprint,
the namespace, the message and the armored signature. Rows cover `ssh-ed25519`,
`sk-ssh-ed25519@openssh.com` with and without user presence, both hashes, and an empty
message. The RSA and ECDSA rows hold signatures that `ssh-keygen` made with those keys.

| Law | Bug it catches | Oracle |
|---|---|---|
| **SS1** table verifies | a wrong signed-data layout, hash or sk framing | Each Ed25519 and sk row's signature, parsed, verifies under its namespace and message, and `Verified.key` equals `parse_line` of the row's key line. For an sk row, `Verified.sk` holds the flags and counter `ssh-keygen -Y verify` reported. |
| **SS2** exact binding | a namespace matched by prefix or case, or a message not bound | Each row under its namespace with one byte appended, with one letter's case changed, and under the empty namespace gives `Namespace`. Its message with one byte changed gives `BadSignature`. |
| **SS3** refused kinds | an RSA or ECDSA signature verified or passed through | The `ssh-rsa` and `ecdsa-sha2-nistp256` rows parse and give `Unsupported` with that kind from `verify`. |
| **SS4** strict blobs | a malleable blob read as the same signature | From one table row: version 0 and 2 give `Version`; a non-empty reserved field, a trailing byte, a 63-byte signature and a key/signature type mismatch give `Malformed`; `sha1` gives `Hash`; armored text with a corrupted padding bit gives `Malformed`. |
| **SS5** sign round trip | an armored form or signed data `ssh-keygen` rejects | `sign` with the table's Ed25519 key, sealed under `sign(ed25519)`, gives the row's armored signature byte for byte (Ed25519 is deterministic, and the row uses `sha512`), so `ssh-keygen -Y verify` accepted that output. |
| **SS6** CLI differential | the CLI signer and `std.sshsig` disagreeing on the format | The Rust CLI's ssh-agent signer signs a message under a namespace and the blob verifies under `std.sshsig`. The case sits in the CLI's signer tests. It lands with that signer. |

## Open items

- **Hybrid post-quantum signatures.** `ssh-mldsa44-ed25519` verification joins this
  module with an ML-DSA-44 backend once its composite signature encoding is confirmed.
