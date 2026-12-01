# OpenSSH public keys

[API overview](../API.md). [SSH signatures](sshsig.md). [Base64](base64.md).

`std.ssh_key` reads OpenSSH public keys: the wire blob of
[RFC 4253 §6.6](https://www.rfc-editor.org/rfc/rfc4253#section-6.6) and
[RFC 8709 §4](https://www.rfc-editor.org/rfc/rfc8709#section-4), and the one-key lines of
`authorized_keys` files and of a forge's `.keys` listing. It renders `SHA256:`
fingerprints. It verifies nothing; [`std.sshsig`](sshsig.md) verifies with the keys it
returns.

```
pub type Key: key + send = Ed25519(Bytes) | SkEd25519(key: Bytes, application: String) | Unsupported(kind: String)
pub type KeyError: key + send = Malformed | TooLarge | Options | TypeMismatch | Unsupported(kind: String)
pub const MAX_BLOB: u64 = 16384
pub const MAX_LINE: u64 = 32768
pub fn parse_blob(blob: Bytes) -> Result[Key, KeyError]
pub fn parse_line(line: String) -> Result[Key, KeyError]
pub fn parse_lines(text: String) -> List[Result[Key, KeyError]]
pub fn encode(k: Key, mut out: Bytes) -> Result[u64, KeyError]
pub fn fingerprint(k: Key, mut out: String) -> Result[u64, KeyError]
```

## Key kinds

| Blob type name | `Key` | Fields after the type name |
|---|---|---|
| `ssh-ed25519` | `Ed25519(pk)` | `string` of exactly 32 bytes |
| `sk-ssh-ed25519@openssh.com` | `SkEd25519(key: pk, application)` | `string` of exactly 32 bytes, then `string` application ([PROTOCOL.u2f](https://github.com/openssh/openssh-portable/blob/master/PROTOCOL.u2f)) |
| any other name | `Unsupported(kind)` | not read |

RSA (`ssh-rsa`), DSA (`ssh-dss`), ECDSA (`ecdsa-sha2-*`), their security-key and
certificate forms and every other name parse to `Unsupported(kind)`, with `kind` the
blob's type name. A caller sees that the key exists and what it is, and no `std` function
signs or verifies with it. That rule is a property of the type: `Key` has no variant an
RSA, DSA or ECDSA verifier could take.

## Invariants

1. **Exact blobs.** A blob is a `string` type name followed by that kind's fields and
   nothing else. A length past the blob, a trailing byte, a wrong key length or an
   application that is not UTF-8 or holds a NUL byte is `Malformed`. A blob longer than
   `MAX_BLOB` is `TooLarge`. The type name of an `Unsupported` blob must be non-empty
   printable ASCII, at most 64 bytes ([RFC 4251 §6](https://www.rfc-editor.org/rfc/rfc4251#section-6)),
   and the rest of that blob is not parsed. So `encode` of a parsed `Ed25519` or
   `SkEd25519` key gives the input blob byte for byte.
2. **Lines.** `parse_line` reads `type SP base64 [SP comment]`, with one or more spaces or
   tabs as each separator, at most `MAX_LINE` bytes (`TooLarge`). The base64 is the
   standard padded alphabet with zero trailing bits ([base64](base64.md)); anything else is
   `Malformed`. The line's type name must equal the blob's (`TypeMismatch`). A line that
   starts with `authorized_keys` options (`restrict`, `from="…"`, `command="…"` and the
   rest, [sshd(8) AUTHORIZED_KEYS FILE FORMAT](https://man.openbsd.org/sshd#AUTHORIZED_KEYS_FILE_FORMAT))
   is `Options`: an option narrows what a key may do, and a parser that dropped it would
   hand back a wider key than the file grants. As in sshd, a line whose start does not
   read as a key is read again past one options field (up to the first space or tab
   outside double quotes); if a key follows it, the line is `Options`, and otherwise the
   first reading's error stands.
3. **Files.** `parse_lines` splits on LF, drops one CR before it, skips empty lines,
   lines of only spaces and tabs, and lines whose first non-blank byte is `#`, and returns
   `parse_line` of each remaining line in file order, duplicates included. A bad line is
   its own `Error` and hides no other line's key; what a caller does with it is the
   caller's policy. The [registry](../../../docs/spec/registry.md)'s forge key-list rule
   matches a subject against the `Ed25519` and `SkEd25519` results only.
4. **Fingerprints.** `fingerprint` appends `SHA256:` and the unpadded standard base64 of
   the SHA-256 of `encode(k)`, the form `ssh-keygen -l` prints. An `Unsupported` key gives
   `Unsupported(kind)`, since its fields were never read. `encode` of an `Unsupported`
   key gives the same. A hand-built `Key` that no blob encodes (a key other than 32 bytes,
   an application holding a NUL byte) gives `Malformed`.

`encode` and `fingerprint` append to `out` and return the bytes appended. An error leaves
`out` at its entry length.

- **Authority.** None. The module is pure.
- **Charging.** Work is linear in the blob or text, which `MAX_BLOB` and the caller's
  text bound. A fingerprint adds one SHA-256 of the blob.
- **Replay.** Pure; recomputed.

## Laws

Cases sit in `core/std/tests/sshsig.hirsel`, with the SSHSIG cases.

| Law | Bug it catches | Oracle |
|---|---|---|
| **SK1** keygen table | a misread field order, an application read as the key, or a fingerprint over other bytes than the blob | Each row of the `ssh-keygen` table ([sshsig.md](sshsig.md#laws)) holds a `.pub` line and the `ssh-keygen -l -E sha256` output for it. `parse_line` of the line gives the row's key, and `fingerprint` gives the printed fingerprint. Rows cover `ssh-ed25519` and `sk-ssh-ed25519@openssh.com`. |
| **SK2** refused kinds are a type | an RSA, DSA or ECDSA key returned in a form a verifier takes | `ssh-rsa`, `ssh-dss`, `ecdsa-sha2-nistp256` and `sk-ecdsa-sha2-nistp256@openssh.com` lines from the same table parse to `Unsupported` with the line's type name. |
| **SK3** exact blobs | a trailing byte, a short key or an over-long length accepted | Hand-built blobs from the RFC 8709 §4 layout: a 31- and a 33-byte Ed25519 key, one trailing zero byte, a length one past the blob, and an application holding a NUL each give `Malformed`. |
| **SK4** lines stand alone | one bad line ending the list, so a later key is never seen | `parse_lines` of a table `.pub` line, a line with a corrupted base64 byte, a comment, an `ssh-rsa` line and a second `.pub` line gives, in order, the first key, `Malformed`, `Unsupported("ssh-rsa")` and the second key. |
| **SK5** options refused | an options prefix stripped and the key returned | A table line prefixed with `restrict ` and one with `from="10.0.0.1" ` give `Options`; the same line without them parses. |
| **SK6** type mismatch | a line's type name trusted over the blob's | An `ssh-ed25519` blob under an `ssh-rsa` line name gives `TypeMismatch`. |

## Open items

- **Certificates.** `*-cert-v01@openssh.com` blobs parse to `Unsupported`. Reading
  certificates is a separate module if a consumer needs one.
- **Hybrid post-quantum keys.** `ssh-mldsa44-ed25519` parses to `Unsupported` until its
  composite encoding is confirmed and a verifier exists.
