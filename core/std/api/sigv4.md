# SigV4

`std.sigv4` signs Signature Version 4 requests, either with an
Authorization header or as a query-string presigned URL. Open one
sendable `Signer` per sealed access key, region and service. The root Secret
requires the `kdf` use. The key chain derives a `mac`-only signing key for
the UTC day. Opening during the first 15 minutes of a day also prepares the
previous day's key.

The cache owner loops over `wait_for_change`. That function waits on the
wall clock until midnight to derive the new key, or until 00:15 to discard
the previous key. After each change, send each lane a `share_keys(signer)` snapshot
and drop the replaced snapshot. Each snapshot adds a holder using
`secret.share` and has no derivation authority.

Use `write_date` to format the timestamp for `x-amz-date`. Call
`authorize` with the same timestamp and the unadjusted wall clock reading.
Pass the AWS-encoded URI and sorted encoded query. Supply the headers
to sign, sorted by lowercase name, with repeated fields combined. Include
`host` and `x-amz-date`. A temporary credential's session token is public
and must be included as `x-amz-security-token`.

The `Tls` and `Plaintext` payload modes use `UNSIGNED-PAYLOAD`. For S3,
send that value in `x-amz-content-sha256`. `Plaintext` also requires a
signed CRC32C or CRC64NVME checksum header. The `Sha256` mode signs a
supplied SHA-256 payload digest.

`authorize` writes the header value to a caller-provided buffer and uses
caller-provided scratch space for canonicalization. It returns `NoSpace`
if either buffer has insufficient capacity. `sign` accepts an already
prepared string to sign. Both operations allocate no storage and reject a
timestamp with no eligible cached key.

`share_signer` gives another lane a signer with the same root, scope and
keys. `refresh` updates the cache for the current wall time without waiting.

Access key IDs may contain ASCII letters, digits, underscores and hyphens.

## Presigned URLs

```hirsel
pub type UrlMethod: send = Get | Put
pub type Presign: send { method: UrlMethod, origin: String, uri: String, query: String,
    expires: u64, token: String }
pub fn presign(keys: SigningKeys, mut out: Bytes, mut scratch: Bytes, now_ms: u64,
    timestamp_ms: u64, access_key: String, p: Presign) -> Result[(), Error]
```

`presign` lets a key holder hand a client a short-lived URL for one `GET`
or `PUT` of an object on any S3-compatible store. The client needs no keys.
It shares `authorize`'s key selection, credential scope and signing steps,
and writes the full URL into `out`:
`origin`, `uri`, `?`, then `X-Amz-Algorithm`, `X-Amz-Credential`,
`X-Amz-Date`, `X-Amz-Expires`, `X-Amz-Security-Token` when `token` is
non-empty, `X-Amz-SignedHeaders=host`, the caller's `query`, and finally
`X-Amz-Signature`. Only `host` is signed and the payload hash is the literal
`UNSIGNED-PAYLOAD`, so a `PUT` body is not bound to the signature.

- `origin` is `https://` or `http://` followed by the authority the client
  sends as `Host`, including a non-default port.
- `uri` is the encoded path, as for `authorize`.
- `query` holds extra parameters, such as `partNumber=1&uploadId=...` for
  one part of a multipart upload. They must already be sorted and encoded,
  and each name must start with a lowercase ASCII letter, so they sort after
  the `X-Amz-*` parameters. Pass `""` for none.
- `token` is a temporary credential's session token, or `""`. `presign`
  encodes it.
- `expires` is the lifetime in seconds from `timestamp_ms`, in
  `1..=604800` (7 days). Any other value returns `InvalidExpiry` and is
  never clamped.

`presign` returns `KeyUnavailable` when no cached key covers
`timestamp_ms` and `InvalidRequest` for a bad access key, origin, path or
query. It returns `NoSpace` if `scratch` or `out` lacks capacity, and
allocates nothing. The URL can outlive the day's signing key: the store
checks it against `X-Amz-Date` and `X-Amz-Expires`.

```hirsel
fn download_url(keys: std.sigv4.SigningKeys, now: u64, access_key: String) -> Result[Bytes,
    std.sigv4.Error] {
    let p = std.sigv4.Presign(method: Get, origin: "https://bucket.store.example",
        uri: "/reports/2026.csv", query: "", expires: 900, token: "")
    let mut scratch: Bytes = list.with_capacity(512)
    let mut url: Bytes = list.with_capacity(1024)
    std.sigv4.presign(keys, mut url, mut scratch, now, now, access_key, p)?
    // https://bucket.store.example/reports/2026.csv?X-Amz-Algorithm=AWS4-HMAC-SHA256
    // &X-Amz-Credential=...&X-Amz-Expires=900&X-Amz-SignedHeaders=host&X-Amz-Signature=...
    Ok(url)
}
```
