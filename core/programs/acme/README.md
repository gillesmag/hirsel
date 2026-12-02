# acme

An ACME client ([RFC 8555](https://www.rfc-editor.org/rfc/rfc8555)) as a pure step
function. It needs no capability beyond the randomness a signature takes: it holds no
state, reads no clock and sends nothing. The caller owns the transport, the timers and
the storage; `certs@1` ([certs.md](../../../docs/spec/certs.md)) is that caller in-tree.

## The step contract

An `Order` is a plain value that holds everything about one certificate order: the
account, the names, the challenge type, the CSR, where the order stands and what the CA
has said so far. Two functions work on it.

```hirsel signatures acme/acme
pub fn request(o: Order, k: Key, r: Random) -> Result[Request, Error]
pub fn step(take o: Order, k: Key, r: Random, take reply: Response) -> Result[(Order, Next), Error]
```

- `request(o, k, r)` is the request the order needs sent now. It depends only on the
  order value and the key, so it can be built again from a stored order at any time.
- `step(o, k, r, reply)` takes the CA's reply to that request and returns the next order
  value with one of:
  - `Send(request, wait_ms)`: send this next, after `wait_ms` when the CA gave a
    `Retry-After`;
  - `Issued(chain)`: the PEM chain; the order is at `Issued`;
  - `Failed(failure)`: the order could not proceed. `Rejected` leaves the order at the
    refused step so the caller may retry it. `Validation`, `OrderInvalid`, `Unoffered`
    and `ProfileUnavailable` leave it `Dead`.

An order can select a profile advertised in the directory's `meta.profiles`.
A literal IP is sent as an `ip` identifier and requires the `shortlived` profile.
An unadvertised profile ends the order with `ProfileUnavailable`. An IP order
using DNS-01 returns `IpDns01` before contacting the CA.

A `Response` is the status, the `Replay-Nonce`, `Location` and `Retry-After` headers and
the body. `Key` is the account key as a std key handle with its public point: every
signature is made by `secret.sign`, and the package never sees key bytes. New-account
requests are signed with `jwk`, every later request with the account URL as `kid`.

`step` handles a `badNonce` refusal itself: it returns the same step signed again with
the nonce from the refusal. `at(o)` names the step an order is at.

Before the CA is told a challenge is ready, the order's `answer` holds the `Proof` to
publish: `HttpToken` for HTTP-01, `DnsRecord` for DNS-01, or `AlpnDigest` for TLS-ALPN-01,
whose digest goes to `std.x509_build.acme_tls_alpn_p256`. The caller publishes it while the
order is at `MarkReady`, before sending that request.

## Recording a step before sending (CERT-2)

Every request that changes the CA is recorded before it is sent, so a caller that
restarts knows what may have reached the CA.

1. Commit the order value returned by `step` (or `order` for a new one) to storage.
2. Build the request with `request(o, k, r)` and send it.
3. Pass the reply to `step`, and commit the order it returns before sending again.

A caller that finds a committed order with no reply, or that takes an order over from
another owner, does not send its request again. It calls `doubt(o)` first:

| step in doubt | `doubt` moves it to | what the CA answers |
|---|---|---|
| `NewAccount` | `FindAccount`, a new-account with `onlyReturnExisting` | the account, or `accountDoesNotExist`, after which `step` goes back to `NewAccount` |
| `MarkReady` | `ReadChallenge`, a read of the challenge | its status; still pending means the request never arrived, and `step` sends it |
| `Finalize` | `ReadOrder`, a read of the order | its status; still ready means the request never arrived, and `step` sends it |

For every other step `doubt` changes nothing but the nonce, which it drops, so the order
fetches a new one: reads are safe to repeat, and a new order that may have been lost is
simply the next attempt.

## Renewal information (RFC 9773)

- `certificate_id(der)` is the identifier of a certificate.
- `renewal_request(endpoints, id)` and `renewal_window(reply)` read the CA's suggested
  renewal window and its `Retry-After`.
- `order(account, names, challenge, csr, Some(id))` places the order as a replacement.
  When the CA refuses the field, `without_replaces(o)` is the same order without it.

## Laws

`laws.hirsel` drives `step` against a model CA written from RFC 8555's message flow. The
model verifies every signature under RFC 7515 A.3's public key, accepts each nonce once
and refuses any request the RFC does not allow at that point.
