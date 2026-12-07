# Certs

`certs@1` is the built-in durable Place that obtains, renews and holds the certificates a
host's ingress serves ([Launch H1](launch.md#the-front-terminates-public-tls)). It is
registered as `fleet@1` is: on one host it uses that host's Store, and in a Fleet it is
Bucket-backed on `objects@1` ([FLT-9](fleet.md#flt-9-the-edge-place-certs1-and-the-edge-kek)).

ACME (RFC 8555) is the only source of a served certificate. The directory is any RFC 8555
directory, and there is no imported certificate: an operator with a private or offline
deployment points the directory at their own ACME CA. The protocol itself (JWS, the
directory, the order steps, renewal information) is the library `acme`, a pure step
function over an order value with no state of its own. `certs@1` owns every row, every
decision to send, and every time.
The [certs workspace](https://github.com/hirsel-lang/certs) contains `hirsel.ai/certs`,
`hirsel.ai/acme`, and its two DNS provider libraries.

What `certs@1` uses in place of a cluster certificate manager's machinery:

| a conventional manager needs | `certs@1` uses |
|---|---|
| a storage lock per name, with a staleness timer | the Place's `objects@1` claim, with a commit before every request (CERT-2) |
| a renewal scan every few minutes on every host | one `At(T)` trigger per certificate (CERT-3) |
| each host re-reading shared storage to notice a renewal | a subscription from each ingress to the certificate rows (CERT-5) |

```hirsel unbuilt
// package certs
pub type Challenge: codec + key + send = TlsAlpn01 | Http01 | Dns01
pub type Budget: codec + key + send = Orders | Domain | NameSet | Failures
pub type Deferred: codec + send { by: Budget, until_ms: u64 }
pub type State: codec + send = Absent | Valid | Renewing(u32, u64) | Held(Deferred) | Expired

// The DNS-01 seam, one implementation per provider.
pub type DnsApi: send = Route53(dns_route53.Provider) | Cloudflare(dns_cloudflare.Provider)
pub type DnsProvider: send { api: DnsApi, carrier: Sender[DnsExchange], clock: Clock }
pub type DnsError: codec + send = Declined(u16, String) | Garbled | Crowded | Unsigned | Unanswered
    | Unreached | Overdue | Ungranted
pub fn present(p: DnsProvider, name: String, value: String, until: Until) -> Result[(), DnsError] waits
pub fn clear(p: DnsProvider, name: String, value: String, until: Until) -> Result[(), DnsError] waits
pub fn lookup(p: DnsProvider, name: String, value: String, until: Until) -> Result[bool, DnsError] waits

// The carrier (CERT-8): the one way a request leaves the Place.
pub type Carried: codec + send = Replied(Reply) | Unsent | Doubt
pub type Line: send { net: Net, clock: Clock, trust: Trust, wait_ms: u64 }
pub const REPLY_MAX: u64 = 1048576
pub fn carrier(take line: Line, tasks: Tasks, take ca: Receiver[Exchange], take dns: Receiver[DnsExchange]) waits
```

### CERT-1: Tables

| table | row | notes |
|---|---|---|
| `account` | directory URL, account URL, contact, the account key as a `wrap` blob, `kek_gen` | one row per directory; the key is ES256 |
| `names` | name → its `Challenge` and the group that owns it | the holder derives these rows from committed `groups.front.names` over the edge feed |
| `certs` | `{ name, chain, key_wrap, kek_gen, not_before, not_after, renew_at, ari }` | one row per name; `renew_at` is a named `At(T)` alarm |
| `orders` | the order's step, its URLs, the new key as a `wrap` blob, `attempt`, `retry_at`, and whether it carries `replaces` | at most one live order per name |
| `challenges` | `Http01(token)` → key authorisation, or `TlsAlpn01(name)` → the 32-byte digest | present only while an authorisation is pending |
| `budget` | per `Budget` key, the commit times of the counted events inside its window | read before an order starts (CERT-3) |
| `dns` | zone → the granted provider entry that answers DNS-01 for it (`"*"` is the default entry when a host grants one `host.certs.dns` provider) | synced from `host.certs.dns` or written by the operator |
| `kek` | `{ gen, asked, refused, seq }` | one row: the generation new keys wrap under, the generation a rewrap was last asked for, and the one last refused (CERT-6) |

- **One certificate per name.** Each `FrontName` has its own certificate, key and order.
  A wildcard is one name. A failure, a limit or a renewal of one name touches no other.
- **The catalog owns the declaration.** On a `front` write it fills an omitted
  challenge with `TlsAlpn01` for an exact name or `Dns01` for a wildcard. It refuses
  an explicit non-DNS challenge for a wildcard with `ChallengeForWildcard`.
- **The holder owns the projection.** The ingress sends the declared names from the
  whole [routes table](launch.md#the-edge-feed) to the `certs@1` holder. In its own
  Store transaction the holder replaces that catalog's declarations and records the
  applied catalog position. Replaying a position or delivering an older one changes
  nothing. An unchanged name keeps its order and alarms. A change of owner or
  challenge retires work for the old declaration. When a name leaves, the holder
  deletes its `names`, `certs`, `orders` and `challenges` rows together.
  A late completion of a deleted order cannot recreate any of them.
  In a Fleet the source is the authenticated host. Its table replaces only its own
  declarations. Identical declarations share one certificate until the last is
  withdrawn. Conflicting declarations block issuance for that name and appear in
  per-name status with the declaring hosts and groups.
- **DNS admission belongs to the holder.** It checks a `Dns01` declaration against
  the longest matching zone in its `dns` table (CERT-4) before it starts an order.
  With no matching row the catalog write still succeeds and the route stays declared.
  Per-name status reports `NoDnsProvider(name)`, with state `Absent` before first
  issuance. The holder starts no order for this name and spends no order budget.
  Other names keep issuing, and a certificate already installed stays in the set. Adding the missing
  zone rechecks the declaration and makes it eligible without another catalog write.
- **IP identifiers.** An IPv4 or IPv6 front name uses the ACME `ip` identifier and
  an `iPAddress` subject alternative name in the CSR. The order requests
  `profile: "shortlived"` and requires that profile in the directory's
  `meta.profiles` before it orders. HTTP-01 and TLS-ALPN-01 are valid for IP names.
  An IP declaration with DNS-01 returns `ChallengeForIp`. TLS-ALPN-01 validators
  send the reverse IP name in SNI and receive a challenge certificate with the
  binary IP address in its SAN (RFC 8738).
- **The account.** The first order creates the account from
  `place.certs.directory`, `place.certs.contact` and `place.certs.terms_agreed`. The
  last two have no default. Without both, `certs@1` creates no account, starts no order,
  and every name's state is `Absent` with the missing setting named in status. The
  operator supplies them once, at host setup.

### CERT-2: One sender: commit before send

**No ACME request is sent before the commit that records it.**

Renewal is a triggered, granted entry of `certs@1`. Each request to the CA or to a DNS
provider (new account, new order, a challenge marked ready, finalise, a poll, the
certificate download, `present`, `clear`) is an outside step (RUNNER-SPEC §12.1):

1. The step commits `Started` with its attempt number. On `objects@1` that commit is a
   conditional head write under the Place's `(epoch, holder)` claim.
2. Only then does it send.
3. A crash or a takeover between the two leaves the step `InDoubt`. The next holder
   resolves it by a lookup and never resends blind.

A host that has lost the claim fails step 1 and therefore sends nothing. So at most one
host speaks to the CA for a recorded attempt, and the reason is a register write, never a
timer. There is no lock, no lease and no "check the work again after taking the lock".

How each doubtful step is resolved:

| step in doubt | lookup | then |
|---|---|---|
| new account | a new-account request with `onlyReturnExisting` (RFC 8555 §7.3.1) | found: record its URL. Absent: send as the next attempt |
| new order | none: the reply that named the order was lost | send a new order as the next attempt, counted again against the budget. The lost order issues nothing, because only finalise issues |
| a challenge marked ready | a read of the challenge URL | `pending`: send as the next attempt. Any other status: the CA received it |
| finalise | a read of the order URL | `ready`: send as the next attempt. `processing` or `valid`: the CA received it |
| a poll, or the download | none needed | send again; they change nothing at the CA |
| `present`, `clear` | a read of the record at the provider | absent or present as the step wanted: done. Otherwise send as the next attempt |

So the CA receives finalise for one order at most once, and no recorded attempt of any
step is ever sent by two hosts or sent twice.

**`replaces`.** A renewal order names the certificate it replaces (RFC 9773 §5). If the
CA rejects the field, `certs@1` sends one new order without it, as the next attempt, and
records that the order does not carry `replaces`.

### CERT-3: Renewal time and budget

**When a certificate renews.** `renew_at` is drawn once and stored, so a restart or a
takeover neither moves it nor redraws it:

- When the CA offers renewal information (RFC 9773), `renew_at` is a uniformly random
  instant in the suggested window. `certs@1` reads the information again at the CA's
  `Retry-After`. It keeps the drawn instant while the window is unchanged and draws again
  when the window changes.
- Otherwise `renew_at` is `not_before` plus two thirds of the lifetime, plus a jitter
  drawn uniformly from the first twentieth of the lifetime.
  For a 160-hour certificate, the fallback starts about four and a half days
  after `not_before`.
- **Emergency.** Inside the last twentieth of the lifetime a certificate renews at once,
  whatever the CA's window says, and its state is reported at the status root
  ([TLS-10](tls.md#tls-10-rotation), rule 5).

Every time here is the Store transaction's wall time. None decides who may send.

**Retries.** A failed attempt sets `retry_at` and raises `attempt` in the order row, in
the transaction that records the failure. The delay starts at
`place.certs.retry_initial_s` and doubles to `place.certs.retry_max_s`. The CA's
`Retry-After` is a floor under it. The row is durable, so a restart or a takeover resumes
the schedule and cannot reset it.

**The budget.** Before an order starts, and before a challenge is marked ready,
`certs@1` reads the budget in the same transaction that would commit `Started`. A budget
is a count of events in a trailing window. At its limit the step does not start: the
order's state is `Held(Deferred { by, until_ms })`, where `until_ms` is when the oldest
counted event leaves the window, and that time is the row's next alarm. Nothing is
dropped and no answer is changed: a held order runs when its window opens.

| budget | key | counts | default | the CA limit it stays under |
|---|---|---|---|---|
| `Orders` | the account | new orders without `replaces` | 150 in 3 hours | 300 new orders per account per 3 hours |
| `Domain` | the registered domain | new orders without `replaces` | 25 in 7 days | 50 new certificates per registered domain per 7 days |
| `NameSet` | the name | new orders without `replaces` | 2 in 7 days | 5 new certificates per exact set of identifiers per 7 days |
| `Failures` | the name | failed validations, with or without `replaces` | 3 in 1 hour | 5 authorization failures per identifier per account per hour |

- The defaults are half of each Let's Encrypt limit or less, taken from
  [Let's Encrypt's rate limits](https://letsencrypt.org/docs/rate-limits/). The limits
  are the operator's settings `place.certs.budget.orders`, `.domain`, `.name_set` and
  `.failures`, each a count and a window. A deployment that uses another CA sets them
  for that CA.
- That page exempts a renewal the CA's renewal information coordinates from every limit,
  when the order's `replaces` names a certificate that has not been replaced before. An
  order that carries `replaces` is therefore not counted against `Orders`, `Domain` or
  `NameSet`. An order sent without `replaces` after the CA rejected the field is counted.
- `Failures` counts every failed validation. A failed validation is a fault of this
  deployment, and a loop of them is the bug this budget exists to stop.
- The `Domain` key uses the registrable domain from the pinned Public Suffix List,
  including its ICANN and PRIVATE rules. For example, `api.example.co.uk` and
  `www.example.co.uk` share a budget, and each tenant of `github.io` has its own.
  The key uses lowercase DNS A-labels. A wildcard certificate shares the budget of
  its base name, and a trailing root dot leaves the budget unchanged. When the
  name is itself a public suffix, its own canonical name is the key.
- A trailing-window count at half a token bucket's capacity never empties that bucket,
  so a deployment alone on its account and domain meets the CA's limit at any arrival
  order.

What closes each storm:

| source | closed by |
|---|---|
| N hosts renew one name | one Place, one claim (CERT-2) |
| a crash loop orders the same certificate again | the order row is durable, and a doubtful step is looked up |
| retries after an outage | `retry_at` and `attempt` in the row; `Retry-After` as a floor |
| many names renew at one instant | the CA's random instant, or the stored jitter |
| a hostile SNI asks for a new name | names come from the catalog only (CERT-1) |
| a bug loops | the budget holds the order with `Deferred` |

### CERT-4: Challenges

The challenge follows from the name's row. It is never chosen by trying one and falling
back to another, because each failed validation counts against the CA's failure limit.

| name | challenge | what answers it |
|---|---|---|
| a wildcard | `Dns01` | the zone's provider writes `_acme-challenge.<name>` |
| a name the CA reaches directly on 443 (the default) | `TlsAlpn01` | the ingress, during the handshake |
| a name declared `Http01`, for a host behind a CDN that terminates TLS | `Http01` | the ingress, on port 80, before any routing |

- **TLS-ALPN-01** (RFC 8737). The challenge row maps the name to the SHA-256 digest of
  the key authorisation. After `tls.hello`, an ingress that reads ALPN offers including
  `acme-tls/1` finds the row for the SNI name. It builds a self-signed certificate for
  that name carrying the critical `acmeIdentifier` extension with the digest, under a
  P-256 key it draws for this one handshake, accepts with ALPN `acme-tls/1`, and closes
  after the handshake. The key never leaves the ingress and is dropped with the
  connection. Without a row the ingress declines the hello.
- **HTTP-01** (RFC 8555 §8.3). The ingress answers
  `GET /.well-known/acme-challenge/<token>` on port 80 with the row's key authorisation
  as `application/octet-stream`. A token with no row is `404`.
- **DNS-01** (RFC 8555 §8.4). `certs@1` calls `present(name, value)` on the zone's
  provider with the base64url SHA-256 of the key authorisation, and `clear(name, value)`
  when the authorisation settles. Each provider is one package: a credential and an HTTP
  API. Both calls are outside steps (CERT-2).
  - The zone is the `dns` row of the longest zone suffix of the name (a wildcard's `*.`
    dropped), falling back to the host default key `"*"` (`DEFAULT_DNS_ZONE`) when
    present. When a host configures a single `host.certs.dns` entry, `certs@1` syncs
    `"*"` to that entry automatically; entries whose name is a valid DNS zone also
    populate that zone unless overridden by an explicit operator `set_dns` row. The row
    names a provider entry granted to the Place. A row naming an entry the Place was not
    granted fails the attempt with `Ungranted`.
  - `present` runs before the challenge is marked ready. The challenge is not marked ready
    if `present` fails, and the attempt fails with cause `dns`. `clear` runs once the order
    moves past the authorisation or ends. A failed `clear` leaves the record and changes
    no order.
  - Each call reads the name's TXT records first and writes only what is missing, so a
    call sent twice writes nothing twice. `lookup` is that read alone. It resolves a
    doubtful `present` or `clear` (the CERT-2 table).
  - `until` is `place.certs.dns_wait_s` from the call. Route 53's `present` returns only
    once `GetChange` reports the change `INSYNC`.
  - Providers: `dns_route53` (`ChangeResourceRecordSets`, `ListResourceRecordSets`,
    SigV4) and `dns_cloudflare` (the v4 DNS records API with an API token). Each
    package's README states its credential grant and what its lookup reads. A provider is
    chosen only by the zone's row, never by falling back to another provider or
    challenge.

**Any host answers.** A CA validates from several vantage points, and with more than one
host they reach different hosts. A challenge row therefore reaches every ingress by its
subscription. An ingress that receives a validation for a row it does not hold asks the
holder of `certs@1` for that row once before it answers. `certs@1` marks a challenge
ready at the CA only after the row's commit is durable. The ingress builds the
TLS-ALPN-01 certificate itself, so no key crosses hosts for a challenge.

**A challenge is a route.** While an authorisation is pending, its challenge is an entry
of kind `Challenge` in the Front route table: the HTTP-01 token path, or the pair of an
SNI name and `acme-tls/1`. It is registered at the row's commit and removed when the
authorisation settles, and it joins the route events of the Front's class-wide route law.

### CERT-5: The ingress installs by proof

Each ingress subscribes to the query `edge` on a Wire session to `certs@1`
([Launch H1](launch.md#the-edge-feed)). An answer is every `certs` row and
every `challenges` row of one snapshot, so a certificate and the challenge that preceded
it never come from two states. `certs@1` grants `edge` only to a Wire session bound
to the origin of the supervised ingress's own dial. The Front sets the transport
peer to `Ingress` on the private Open to `certs@1`. The accepting Runner preserves
that origin through Wire binding on that session. An ingress has no group
registration. A registered group's
`PlaceCaller`, a generic local dial, a loopback address and client-supplied bytes
confer no such grant. For a remote Open the enrolled host's mutually pinned link
must authenticate both the host and the ingress origin of this exchange (FLT-9).
An unverified session receives no row. The ingress removes a served name that an
answer no longer holds. When a `certs` row arrives that it has not proven, the ingress
proves it under [TLS-10](tls.md#tls-10-rotation):

1. It unwraps `key_wrap` under the edge KEK of the row's `kek_gen`.
2. The chain parses, and its leaf covers the row's name and is not past `not_after`.
3. The key signs a fresh probe, and the signature verifies under the leaf's public key.

Only then does it publish a new certificate set with `latest.publish`. The served key is
the same blob unwrapped with the single use `tls_serve`; the key that signed the probe is
dropped. A row that fails any step, or whose `not_after` has passed, is not installed, the
set in use stays, and the host's status names the row, the snapshot version and the reason
(`expired`, or `unproven:` the step), as `EdgeRowsRefused` in its refused set
([Launch H1](launch.md#the-edge-feed) "Refused rows"). An `Unproven` row is proved again from
the record until it applies; an `Expired` row waits for new bytes.

A chain and a key are one row and commit together, so no reader sees a chain of one
issuance beside the key of another.

### CERT-6: Keys at rest and the edge KEK

- **One key per issuance.** When an order row is created, `certs@1` draws a P-256 key
  with `sign_key(P256, r, "tls_serve sign(p256)", …)` from the host's `Random`, so it is opaque
  ([TLS-5](tls.md#tls-5-secrets)). It signs the certificate request with it and stores it
  as a `wrap` blob under the edge KEK. The blob binds both uses. Each reader narrows at
  `unwrap`: the ingress serves with `tls_serve` alone (CERT-5). A renewal draws a new key.
- **The edge KEK** is one `Secret` with use `wrap`, held by `certs@1` and by every
  ingress. It is a secret right on each host
  ([FLT-9](fleet.md#flt-9-the-edge-place-certs1-and-the-edge-kek)), which makes it
  opaque, as wrapping an opaque key requires. Every blob's row carries `kek_gen`.
  The launcher opens the sealed generations in `host.edge.kek` at every start of the `certs@1`
  host and of the ingress, and passes each generation as a secret right
  ([Launch H1](launch.md#the-edge-feed)).
- **The wrapping generation is a row.** `kek.gen` names the generation that wraps every
  new key. The first issuance writes the holder's newest generation there. After that
  only a rewrap changes it, so a holder that has taken a newer generation at its start
  keeps wrapping under the one the Store names, which every ingress already holds. A
  holder that lacks the named generation mints nothing and the order fails `Kek`.
- **Rewrap.** The operator's request names a generation and commits `kek.asked` with
  the trigger that carries it out. The run reads the holder's generations. Without the
  asked one it writes `kek.refused` and changes nothing else, and status shows
  `KekMissing` for that generation. With it, the run sets `kek.gen` and then moves one
  blob per transaction: it unwraps under the row's `kek_gen`, wraps under the new
  generation outside the Store, and swaps the row only if it still holds the blob it
  read. A newer request replaces a running one. A row whose old generation the holder
  lacks stays as it is and the run ends `Unsettled`.
- **No KEK, no claim.** `certs@1`'s configuration is refused `KekMissing` when the
  holder has no generation, before any Store is opened or claimed.
- **The canary.** For each KEK generation `certs@1` keeps one blob that wraps a
  known sealed value. A holder of a generation proves it by unwrapping that blob
  ([TLS-10](tls.md#tls-10-rotation)).
- **Nothing in the clear.** The Store, and so the bucket, holds serving keys and the
  account key only as `wrap` blobs. No row, object, log line or status field holds key
  bytes.
- **One host** is the same design: one ingress, a local Store, and a KEK source on that
  host.

### CERT-7: Failure behaviour

| event | behaviour |
|---|---|
| a renewal fails | the installed certificate stays. `retry_at` moves down the schedule. Status shows the cause |
| the CA rate-limits | `retry_at` is at least the CA's `Retry-After`, and the budget holds the order |
| `certs@1` has no holder | every ingress keeps serving its installed set. No certificate renews until a holder exists |
| a certificate passes `not_after` unrenewed | it stays installed and is served, and its state is `Expired` |
| a new name, before its first issuance | the ingress can serve a covering wildcard certificate under the Launch H1 SNI rules. With no covering certificate it declines with `unrecognized_name` |
| the KEK on a host is wrong or missing | every proof fails there, nothing installs, and the host reports it. Other hosts are unaffected |
| the ingress restarts | it rebuilds the set from the first `edge` answer before it accepts on 443 |
| the ingress's session to `certs@1` ends | the installed set stays. The ingress dials again through its Front directory and compares the next answer with the set |
| a validation reaches a host without the row | the ingress asks the holder once; with no answer it declines, and the failure is counted |

In a Fleet, a local reader can serve the rows from its bucket follower without a
holder. A host with an eligible reader can therefore rebuild its certificate set
while `certs@1` has no holder or is moving. Issuance and changes to the name
projection resume when a holder is available.

**Status.** For each name: its `State`, any declaration refusal (including
`NoDnsProvider` before an order exists), `not_after`, `renew_at`, and for a live order
its step, `attempt`, `retry_at` and last cause. For each host: the certificate set's
installed rows, each failed proof, and the KEK generations it holds. `certs.status_of`
and `certs.statuses` read the per-name part from `certs`, `orders` and `names` in one
snapshot, and `certs.rotation` reads the `kek` row. They return no blob. A `Deferred`
order is `Held` with its `until`.

### CERT-8: The carrier

**A request is in doubt exactly when the CA or provider may have received it and no whole
response came back.**

`certs.carrier` serves both of the Place's outbound channels: the CA's `Exchange` and
the DNS providers' `DnsExchange`.
Each request is one HTTPS exchange on a new connection over `std.http_client`.
The server is verified under the `Line`'s `trust`.
The whole exchange, from the connect to the last body byte, must end within the `Line`'s
`wait_ms`.
The CA's `Fetch` is sent as `GET`, `Probe` as `HEAD`, and `Submit` as `POST`.
A `Submit` carries its body unchanged, with `Content-Type: application/jose+json` (RFC
8555 §6.2).
Every request to the CA carries `User-Agent: hirsel-certs/1` (RFC 8555 §6.1).
A DNS request is sent with the method, headers and body its provider's fetch names.

The carrier reads four things from a response head: the status, `Replay-Nonce`,
`Location` and `Retry-After`.
`Retry-After` may be delay-seconds or an HTTP-date (RFC 9110 §10.2.3).
An HTTP-date becomes a wait in milliseconds from the `Line`'s clock, and a date already
past is a wait of zero.
A `Retry-After` of neither form is ignored.
The carrier reads at most `REPLY_MAX` (1 MiB) of a body.
A longer body is `Doubt`, because the request was received and no whole response was
read.

Each request gets one of three answers:

| answer | when |
|---|---|
| `Replied(Reply)` | a whole response was read |
| `Unsent` | no byte of the request was written: the URL is not `https`, the name did not resolve, or no address connected and completed the TLS handshake |
| `Doubt` | a byte of the request was written and no whole response was read: a write or read error, `wait_ms` passing, a truncated response, or a body past `REPLY_MAX` |

An `Unsent` CA request fails its attempt with the cause `unsent`.
The order stays as it was, not in doubt, and the next attempt sends the same request with
no lookup.
A `Doubt` CA request is resolved by CERT-2's lookup for its step.
A DNS request's `Unsent` is `DnsError.Unreached`, and its `Doubt` is
`DnsError.Unanswered`.

### CERT-9: The host starts `certs@1`

`certs@1` is part of the platform installation. Its serving child is a dedicated
Execution of the installed `certs_host` helper, which links `hirsel.ai/certs@1` at a
vendored root. The catalog host starts, stops and restarts it through the launcher as
it does any group's serving child.

- **The group.** A host whose `host.edge.kek` lists a generation holds the group
  `certs@1` in its catalog from its first start, on the host's own Store under
  `certs` in the host's state directory. A host with no generation holds no such group
  and starts nothing. In a Fleet the group is placed by a deploy request and
  Bucket-backed (FLT-9). No operator request creates it on one host, and none removes
  it: both are refused `Denied`.
- **The image.** The group names no deployed assembly. The launcher resolves it to the
  installed helper, so no code store holds it and no release replaces it.
- **What the entry receives.** `main` takes no parameter for a key or a credential. An
  entry grant binds one source to one parameter, and the lists below have the length the
  operator's settings give them. The launcher reads the sources on the host at every
  start of the child and passes them as secret rights
  ([Launch H1](launch.md#the-edge-feed)):

  | what | source | arrives as | becomes |
  |---|---|---|---|
  | each generation of the edge KEK, a `Secret` with use `wrap` | `host.edge.kek` | a secret right of set 1, numbered by generation | `Seed.keks` |
  | each DNS provider credential | `host.certs.dns` | a secret right named by a label in the grant list: set 2 for a Cloudflare token, set 6 for a Route 53 key pair (key id and secret key) | `Seed.dns`, under the entry name a `dns` row names |
  | each DNS provider entry's name and zone | `host.certs.dns` | a codec-encoded list of named grants with explicit secret-right labels | the same `Seed.dns` entry |
  | ACME directory URL, account contact and terms acceptance | `host.certs.directory`, `host.certs.contact` and `host.certs.terms_agreed` | arguments of the child | `Seed.config` |
  | a `Net` that covers the CA directory and each provider's API, and the trust roots | the helper's Net grant | the helper's Net grant | the carrier's `Line` |
  | the Store's directory | the helper's Dir grant | the helper's Dir grant | the Place's backing |

  A Cloudflare credential is the API token and may only be sent to
  `api.cloudflare.com`. A Route 53 credential is the entry's key id and secret access key,
  held as a `Cred` whose secret may only derive a signing key; no argument names the key
  id. A KEK source or a configured DNS credential
  that is missing, unreadable, or malformed refuses the child's start with an explicit
  diagnostic naming the entry and cause; hosts with no `host.certs.dns` entries are
  unaffected.
  The catalog host's own entry takes none of these. The ingress takes the KEK
  generations alone.
- **The supervisor.** The entry spawns two tasks: `certs.carrier` over the `Line`
  (CERT-8), and `runner.operate` over `certs.place_config`. The channel ends between them
  are the only link. When the carrier ends unexpectedly while serving, the entry exits
  `75` and the catalog host starts the child again under its usual backoff; a graceful
  stop exits `0`.
- **Refusals.** With no KEK generation the entry ends before it opens or claims a Store
  (`KekMissing`, CERT-6), and the host's status names it. A `dns` row that names an entry
  not configured in `host.certs.dns` fails that name's order `Ungranted`; no other name
  is affected.
- **Attachment.** A holder or local reader of `certs@1` keeps running when its
  ingress ends. Losing the Front stream retires that attachment and its sessions.
  The launcher attaches a fresh stream to the same child under `certs@1` after the
  replacement ingress answers its challenge ([Launch H1](launch.md#the-edge-feed)).
  The child keeps its Store and serving role throughout. Only the catalog host
  orders a new serving child after a child failure.

## Settings

| setting | scope | default |
|---|---|---|
| `place.certs.directory` | Place | `https://acme-v02.api.letsencrypt.org/directory` |
| `place.certs.contact` | Place | none; required before any order |
| `place.certs.terms_agreed` | Place | none; required before any order |
| `place.certs.retry_initial_s` | Place | 60 |
| `place.certs.retry_max_s` | Place | 21,600 |
| `place.certs.budget.orders` | Place | 150 in 10,800 s |
| `place.certs.budget.domain` | Place | 25 in 604,800 s |
| `place.certs.budget.name_set` | Place | 2 in 604,800 s |
| `place.certs.budget.failures` | Place | 3 in 3,600 s |
| `place.certs.dns_wait_s` | Place | 600 |
| `host.edge.kek` | Host | none; a list of distinct u32 generation numbers provisioned under the host seal. With none, the host holds no `certs@1` |
| `host.certs.directory` | Host | Let's Encrypt production. Set an HTTPS directory URL to use staging or another CA. |
| `host.certs.contact` | Host | none; required before any order |
| `host.certs.terms_agreed` | Host | false; must be true before any order |
| `host.certs.dns` | Host | none; a list of `DnsEntry(name, provider)` with distinct names. Use `Cloudflare(zone_id, token)` or `Route53(hosted_zone, access_key_id, secret_key)` with a credential binding |

`certs.read_config` decodes the `place.certs` object into `certs.Config`. An absent
field takes the default above, and a budget is `{ count, window_s }`.
For the built-in helper, set `certs: Some(CertSettings(contact:
Some("mailto:operator@example.org"), terms_agreed: Some(true)))` in the operator's
`/etc/hirsel/host.hcfg` `Host` record. The catalog supplies the names for which the helper
orders certificates.

## Build slices

| slice | depends on | content |
|---|---|---|
| **A1** `alpn_offers` | — | [TLS-9](tls.md#tls-9-server-handshake)'s accessor |
| **A2** `acme` library | — | RFC 8555 as a step function over an order value; ES256 JWS; renewal information and `replaces`; the certificate request and TLS-ALPN-01 certificate builders in `std.x509_build` |
| **A3** `certs@1` | A2 | CERT-1 to CERT-3 and CERT-8: the tables, the renewal trigger, outside steps with commit before send, the budget, names derived from the catalog, the carrier |
| **A4** ingress TLS | A1, A3 | [Launch H1](launch.md#build-slices) and CERT-5 |
| **A5** `std.rotate` | — | [TLS-10](tls.md#tls-10-rotation), with the object client, the WebTransport endpoint and the JWKS watch moved onto it |
| **A6** DNS-01 | A3 | the `present` and `clear` seam, Route 53, then Cloudflare |
| **A7** Fleet | A3 | [FLT-9](fleet.md#flt-9-the-edge-place-certs1-and-the-edge-kek): `certs@1` on `objects@1`, the KEK grant and its generations, status |
| **A9** host start | A3 | CERT-9: the `certs_host` helper, its secret rights from `host.edge.kek` and `host.certs.dns`, the supervisor of `certs.carrier` and `runner.operate`, and the group `certs@1` in a serving host's catalog |
| **A8** edge feed | A4, A9 | [Launch H1](launch.md#the-edge-feed): the `edge` query and its ingress grant, the ingress's session, and the KEK generations at ingress start |

The Front directory selects a registered local reader for the rows subscription
(CERT-7), otherwise the holder.

## Laws

Each law names the bug it catches, its oracle and the harness its cases join.

- **`certs_one_sender`.** Over every interleaving of takeover and crash, with the claim
  moving at each commit boundary and between `Started` and the send, no recorded attempt
  is sent twice or by two hosts, the CA receives finalise for an order at most once, and
  a host that has lost the claim sends nothing. *Bug:* two hosts renew one name; a crash
  loop orders again. *Oracle:* the request log of a model CA. *Harness:*
  [certs laws](https://github.com/hirsel-lang/certs/blob/main/certs/laws.hirsel). `certs_one_sender` restarts one host on a disk
  Store, and `certs_one_sender_two_hosts` runs two hosts on one loopback bucket, the
  second taking the claim with the first's request unsent and with it delivered.
- **`certs_carrier`** (CERT-8). On a live loopback TLS server with a test CA, a
  `Retry-After` HTTP-date is read as a wait from the clock, a server that reads the whole
  request and closes without a byte gives `Doubt`, a refused connect gives `Unsent`, and
  a `Submit` arrives as a `POST` of exactly its body as `application/jose+json`. At each
  request of an HTTP-01 issuance, a refused connect gives `Unsent`, and the Place's next
  request is that same request, not a lookup. *Bug:* a lost answer resent blind; an unsent
  request taken for a doubtful one; a date `Retry-After` ignored. *Oracle:* the bytes the
  server read, RFC 9110's example date against a fixed clock, and the request log of a
  model CA. *Harness:* [certs laws](https://github.com/hirsel-lang/certs/blob/main/certs/laws.hirsel), `certs_carrier_*` and
  `certs_unsent_sends_again`.
- **`edge_handshake_never_gaps`** (class-wide over certificate events: issued, renewed,
  renewal failed, no holder, and an install at each wait point of a handshake). Every
  handshake for a configured name completes with a chain that verifies for that name and
  matches its key, and no established connection closes because of a certificate event.
  *Bug:* a swap drops handshakes in flight; a key and a chain of two issuances are
  paired. *Oracle:* a TLS client that is not Hirsel's, and byte counts on a long-lived
  connection. *Harness:* the rustls-client cases of
  `crates/hirsel-core-rt/src/host/tls/tests/server.rs` for the handshake, the scripted cases of
  `core/core/tests/provide_tls_serve.hirsel` for an install at each wait point, and
  `core/programs/platform/platform_front_laws.hirsel` for the ingress.
- **`edge_rows_reach_set`** (class-wide over feed events: a row issued, a row renewed,
  a name removed, the ingress restarted, the session to `certs@1` ended, `certs@1`
  without a holder). With an ingress that is given its KEK and its rows only as
  production gives them, every name with a `certs` row completes a handshake with that
  row's chain, a removed name is declined, and after each event the served names equal
  the rows that pass their proof. *Bug:* an ingress that starts with no KEK generation
  and proves nothing; rows that are never subscribed to; a set that is not rebuilt after
  a restart or a lost session; a removed name that keeps being served. *Oracle:* a TLS
  client that is not Hirsel's, reading the leaf it was served, against the rows of the
  Place's own snapshot. *Harness:* the ingress cases of
  `core/programs/platform/platform_front_laws.hirsel`, beside
  `edge_handshake_never_gaps`.
- **`certs_host_start`** (A9). On a host started as production starts it, with a KEK
  source and a model CA, a name written to a group's `front` is issued with no step that
  names `certs@1`. A `Dns01` name with no matching zone commits in the catalog,
  shows `NoDnsProvider` in certificate status and sends no order to the CA. Adding
  the zone starts issuance. Replaying a routes table leaves the order count unchanged.
  Removing the name clears its certificate, order and challenges in one snapshot,
  even after delivery of an older table. A host with no KEK source reports
  `KekMissing` and claims no Store. Ending the carrier task ends the child, and the
  restarted child finishes the order it found. *Bug:* nothing starts the Place; the carrier or the KEK is not wired to
  the entry; a dead carrier leaves a Place that never sends. *Oracle:* the model CA's
  request log and the Store's claim record. *Harness:*
  `core/programs/platform/platform_fleet_laws.hirsel`, beside `challenge_any_host`.
- **`edge_feed_grant`.** The supervised ingress reads a known row. A loopback Web
  client, a generic local dial, a registered group on its own stream, and a client
  relayed across a pinned link each receive a refusal and no row.
  *Bug:* a group or a browser reads every certificate row and challenge. *Oracle:* the
  grant rule of CERT-5. *Harness:* [certs laws](https://github.com/hirsel-lang/certs/blob/main/certs/laws.hirsel).
- **`challenge_any_host`.** After `certs@1` marks a challenge ready, a validation that
  arrives at any host answers with the correct key authorisation. *Bug:* a validation
  from a second vantage point reaches a host without the token. *Oracle:* the key
  authorisation computed from RFC 8555 §8.1 and RFC 7638's thumbprint vector. *Harness:*
  `core/programs/platform/platform_fleet_laws.hirsel`.
- **`renew_budget`.** Over CA failures, `Retry-After` values and restarts, counted
  events per key per window never pass the budget, and no attempt precedes the CA's
  `Retry-After`. *Bug:* a restart resets a backoff kept in memory; a retry storm.
  *Oracle:* a model counter. *Harness:* `core/programs/runner/runner_trigger_laws.hirsel`.
- **`rotate_prove_then_install`** is [TLS-10](tls.md#laws)'s, and the served certificate
  is one of its materials.
- **`key_never_clear_at_rest`.** No object in the bucket contains the bytes of a serving
  key or of the account key. *Bug:* a key written unwrapped. *Oracle:* the two scalars
  read from the virtual stream the Place draws its keys from, each proved against its
  public point by signing, searched for in every object; the public points must be
  found. *Harness:* the loopback bucket in the [certs laws](https://github.com/hirsel-lang/certs/blob/main/certs/laws.hirsel).
- **Route events.** The Front's class-wide route law gains *challenge registered* and
  *challenge cleared*, with its permitted outcomes unchanged
  (`core/programs/platform/platform_front_laws.hirsel`).
