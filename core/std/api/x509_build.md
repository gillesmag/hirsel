# X.509 certificate building

[Standard library](../API.md). [Operations](../x509_build.hirsel).

`std.x509_build.self_signed_p256(mut out, key, random, point, serial, common_name,
not_before, not_after)` appends a DER-encoded X.509 v3 certificate to `out`. The issuer
and subject use the same common name. The point is the 65-byte uncompressed
public key that `secret.sign_key(P256, …)` appends. Use a positive serial and validity times
with whole seconds. `Sign` carries a refusal from `secret.sign`. `Invalid`
covers invalid arguments or a signature that fails verification with the
supplied point. Every builder here appends to `out` only after signing succeeds, so an error
leaves `out` at its entry length.

`p256_signature_der(mut out, raw)` appends a 64-byte fixed-width P-256 signature as an
ASN.1 DER sequence of two minimal integers, reserving its 72-byte maximum first. It returns
`false` for other lengths and leaves `out` unchanged.

An `Issuer` holds a signing key, its 65-byte point and its common name.
`ca_p256(mut out, issuer, random, serial, not_before, not_after)` appends the issuer's
self-signed CA certificate: basicConstraints with cA set and keyUsage
keyCertSign and cRLSign, both critical, and a subjectKeyIdentifier.
`leaf_p256(mut out, issuer, random, point, serial, common_name, names, not_before,
not_after)` appends a server certificate for `point` signed by the issuer:
basicConstraints without cA and keyUsage digitalSignature, both critical,
extKeyUsage serverAuth, a subjectAltName holding `names`, and the subject and
authority key identifiers. A `San` is `Dns(name)`, a DNS name of 1 to 253
bytes whose labels are 1 to 63 letters, digits and hyphens with an optional
leading `*.`, or `Address(ip)`, encoded as 4 or 16 octets ([RFC 5280
§4.2.1.6](https://www.rfc-editor.org/rfc/rfc5280#section-4.2.1.6)). An empty
`names` is `Invalid`: verifiers check the SAN only, not the common name
([RFC 6125 §6.4.4](https://www.rfc-editor.org/rfc/rfc6125#section-6.4.4)).
Key identifiers are the SHA-1 of the point (RFC 5280 §4.2.1.2, method 1).

The builder signs the DER `TBSCertificate` with SHA-256 and converts the
fixed-width signature into the two positive DER integers required by
[RFC 3279 §2.2.3](https://www.rfc-editor.org/rfc/rfc3279#section-2.2.3).
For a WebRTC fingerprint, pass the complete appended certificate to
`sha256.hash`. The digest includes the signature.

`csr_p256(mut out, key, random, point, names)` appends a DER PKCS#10
certification request ([RFC 2986](https://www.rfc-editor.org/rfc/rfc2986)) for
`point`, signed by `key`: version 0, an empty subject and one extensionRequest
attribute holding a subjectAltName with `names`. An ACME CA takes the names
from that extension ([RFC 8555 §7.4](https://www.rfc-editor.org/rfc/rfc8555#section-7.4)).

`acme_tls_alpn_p256(mut out, key, random, point, serial, domain, digest,
not_before, not_after)` appends the self-signed certificate that answers a
TLS-ALPN-01 challenge ([RFC 8737 §3](https://www.rfc-editor.org/rfc/rfc8737#section-3)):
a subjectAltName holding only `domain` and a critical `id-pe-acmeIdentifier`
extension holding `digest`, the SHA-256 of the key authorisation. An IP literal
is encoded as an `iPAddress` SAN (RFC 8738 section 6). A wildcard domain or a
digest that is not 32 bytes is `Invalid`.

Both follow [Output buffers](../API.md#output-buffers): they append to `out`
and leave it unchanged on failure.
