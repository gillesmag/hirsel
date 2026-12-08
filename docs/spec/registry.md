# Package registry

Phase 1 specifies online publication and named selection. The registry service, admission
policy, log writer and bucket protocol are Hirsel programs. The Rust toolchain checks library
content in a PACK-3 worker. A client needs only HTTPS GET on the static plane to verify a
release. The public origin is `https://pkg.hirsel.ai`. An installation can serve its own
origin with its own trust configuration. These are build contracts for Phase 1. The
Registry program and its deployment live in
[`hirsel-lang/registry`](https://github.com/hirsel-lang/registry), which is their source of
truth.

## 1. Names, bytes and ownership

Use the scope, identity, SemVer, binding tags, limits and package root P of
[Packages §1](packages.md#1-canonical-library-content). For `github.com/acme/json@1` the
scope is `github.com/acme`. For `acme.dev/json@1` it is `acme.dev`. Only scoped names can
be published. Every calculation of P, including in an audience, hashes the *expanded* C using
`Root::of`: SHA-256 over the length-framed domain `hirsel.library-root.v1` and length-framed
C. The frame lengths are little-endian u64s. Token, intent and sidecar digests use ordinary
SHA-256 of the specified bytes. A digest is 64 lowercase hex characters here, including P in
object keys and protocol fields. Manifests keep the `sha256:` prefix.

In the schemas below, brackets denote fixed-position JSON arrays, except that a list marked
`*` has zero or more elements. All protocol JSON bytes are RFC 8785 canonical UTF-8, with no
final newline. Reject unknown tags, extra/missing fields, duplicates, invalid UTF-8 and
noncanonical encodings. Binary in JSON is padded, canonical RFC 4648 base64. Counts, indices,
generations and Unix seconds in log and intent schemas are unsigned decimal **strings**, with no redundant zero and at
most the u64 maximum. Sets are distinct and sorted by canonical element bytes. `null` is
literal JSON null. A registry origin is an HTTPS origin whose host is a lowercase DNS name or
an IPv4 literal in four canonical decimal octets (a loopback registry names itself by
address), with no userinfo, path, query or fragment and the default port omitted. Protocol paths below start at that origin.
**Base32** here is RFC 4648 base32 written with the lowercase alphabet `a`–`z`, `2`–`7` and no
padding.

A scope has an immutable spelling, fixed at its first committed bind, and a **grant set**:
the subjects that may act in it and the role each holds. External proof is read once, at
**genesis** (the first bind). From then on the release log is the only authority for the scope.

### Subjects

A **subject** can authorize an operation. Two subjects are equal when their canonical wire
bytes are equal. The wire value is one of:

| Subject | Wire value | Proof for one intent |
|---|---|---|
| ML-DSA-65 key | `["ml-dsa-65",key]`, the 1952-byte public key | A 3309-byte FIPS 204 ML-DSA-65 signature over the intent bytes, pure mode with an empty context string, checked by `mldsa65.verify` ([Core cryptography](core-crypto.md)) |
| Ed25519 key | `["ed25519",key]`, the 32-byte public key | A raw 64-byte Ed25519 signature over the intent bytes, checked by `ed25519.verify`, **or** an SSHSIG signature of type `ssh-ed25519` over the intent bytes |
| FIDO Ed25519 key | `["sk-ed25519",key,application]`, the 32-byte public key and its application string | An SSHSIG signature of type `sk-ssh-ed25519@openssh.com` over the intent bytes |
| CI workload | `["oidc",issuer,repo_id,workflow,environment]` | A compact JWS ID token from `issuer`, checked under its claim profile (below) |

The first three kinds are **key subjects**. An SSHSIG signature follows OpenSSH
`PROTOCOL.sshsig` version 1 and is checked by `ssh.sig` of `hirsel.ai/ssh`. Its namespace is exactly
`hirsel-intent` and its hash is `sha256` or `sha512`. A signature made under any other
namespace never verifies, so an SSH authentication signature can never authorize an intent.
For `sk-ssh-ed25519@openssh.com` the registry verifies the signature over the application
hash, flags and counter. It requires no flag, user presence included. Whether a key needs a
touch is a property of how the key was made, not of the registry. A key proof of exactly 64
bytes is a raw signature. Any other key proof is the binary SSHSIG blob, which begins with the
six bytes `SSHSIG`. An `ml-dsa-65` key that is not 1952 bytes, or a signature that is not 3309
bytes, fails verification.

In an `oidc` subject, `issuer` is the `oidc` issuer of a configured forge profile row (below),
`repo_id` is the repository's numeric ID as a positive decimal string, `workflow` is the
workflow file's path within the repository, and `environment` is a deployment environment name
or null. Repository and owner logins never appear in a subject, so a renamed or recycled
repository name cannot inherit it.

The wire lets any key subject hold any role. The client makes new owner and recovery keys
`ml-dsa-65`, and adds the SSH key that proves a personal forge scope as a publisher
([CLI](cli.md#enrollment)), so a scope's long-lived ownership does not rest on a classical
key.

A subject's **fingerprint** is `SHA256:` followed by the unpadded base64 SHA-256 of the
OpenSSH public key blob for `ed25519` and `sk-ed25519` (the value `ssh-keygen -l` prints), of
the 1952 key bytes for `ml-dsa-65`, and of the canonical wire bytes for `oidc`. Output names
the kind before it, as `MLDSA65`, `ED25519`, `SK-ED25519` or `OIDC`. A fingerprint selects
and displays a subject. Signed write intents carry the subject itself.

### Grants and roles

A **grant** gives one subject one role:

```text
["owner",subject]
["publisher",subject,packages,actions]
```

`packages` is null, meaning every package of the scope, or a nonempty set of package `NAME`s
(the last component of a scoped name, [Packages §1](packages.md#1-canonical-library-content)).
`actions` is `["publish"]` or `["advise","publish"]`. A **grant set** is a nonempty list of
grants, sorted by the canonical bytes of each grant's subject, in which no subject appears
twice.

| Intent action | Owner | Publisher |
|---|---|---|
| `enroll`, or `publish` carrying enrollment | May sign as a member of the initial set | May sign as a member of the initial set; the release in a `publish` still follows the `publish` row |
| `publish` | Any package of the scope | Only a package in its `packages`, or any when null |
| `advise` | Any package | Only when `actions` holds `advise`, under the same package rule |
| `scope-rebind` | Yes | Never |
| `retire`, `reinstate` | Yes | Never |
| `takedown` | Never: only the registry legal key (§3) | Never |

These rules hold for every grant set the registry accepts:

1. **Every committed grant set holds at least one owner grant.** An enrollment or rebind
   whose grant set holds none refuses with `no-owner`.
2. **Only a key subject can hold an owner grant.** An enrollment or rebind with an `oidc`
   subject in an owner grant refuses with `owner-must-be-key`. A CI token therefore never
   changes a grant set.
3. **A publisher grant authorizes nothing outside its row.** A publish of a package outside
   the signer's `packages`, an advise by a publisher whose `actions` lacks `advise`, and a
   `scope-rebind`, `retire` or `reinstate` signed by a publisher each refuse with `role`
   before any outside lookup or compile.
4. **Only genesis lets a member that is not an owner choose owners.** The proof channel, not
   the signer's role, authorizes the initial grant set; its signer need only be a member of
   it. After genesis only an owner of the current generation changes the set.

A compromised publisher is contained, not gated: it can release only what its grant names,
every release it makes is logged, and automatic selection waits for the minimum age (§5).
An owner can retire such a release and revoke the grant without any outside step.

### Intents

The bytes to authorize are
`["hirsel-intent-v1",origin,action,scope,generation,root,body]`:

| Action | Generation | Root | Body |
|---|---|---|---|
| `enroll` | `"0"` | null | The initial grant set |
| `publish` | `"0"` when it carries enrollment, otherwise the current generation | P | `["publish-v4",identity,version,min_hirsel,description,source_commit,enrollment,ceilings,docs]` |
| `scope-rebind` | The current generation | null | The complete next grant set |
| `retire`, `reinstate`, `advise`, `takedown` | As in §3 | The affected P | `[previous_event,payload]` as in §3 |

`min_hirsel` is the head's minimum Hirsel as `MAJOR.MINOR.PATCH`
([packages MIN-1](packages.md#minimum-hirsel)). The description is the released package's own
manifest `description`, or empty when it has none ([packages §2](packages.md#2-hirselhcfg)).
`enrollment` is the initial grant set when the
publish enrolls the scope, otherwise null. An `enroll` commits the scope-bind entry alone. A
publish that carries enrollment commits the same scope-bind entry, followed by its release, in
one batch. The generation is zero for enrollment, one for the initial committed bind, and
increases by one at each committed rebind. Metadata is covered even when a retry uses another
token.
For each checked non-toolchain binding, the publisher includes one
`[alias,[kind,...]]` row in `ceilings`. Sort aliases and grant kinds in byte order.
An omitted manifest allowance yields an empty kind list. Admission rejects unknown kinds,
duplicate or missing aliases, duplicate kinds and grants on toolchain bindings. These are
the publisher's declared allowances for the consumer. Build-time authority checks still apply.
`docs` is the head's docs digest `sha256:<64 hex>` ([packages §7](packages.md#7-package-archives-fetching-and-the-store)),
or null when the package has neither `README.md` nor `USAGE.md`. Signing it binds the
publisher's documents to publisher, identity, version and P. A docs edit changes `docs` and
never P.

A key subject signs the exact intent bytes. A workload presents an ID token whose single
audience depends on its claim profile's **audience mode**:

- **PerIntent.** The audience is
  `origin + "/intent/" + action + "/" + (root or "-") + "/" + hex(SHA256(intent))`. A profile
  in this mode never accepts any other audience, the bare origin included.
- **Fixed**, only for issuers that cannot put the intent digest in the audience. The audience
  is exactly the origin. `exp − iat` is at most the row's `max_token_s` (unset: 3600 seconds).
  The token authorizes only `enroll` and `publish`, the two actions that commit to the release
  log. **A fixed-audience token authorizes at most one intent digest:** when SHA-256 of the
  token appears in the `auth` of a committed release-log entry or of a pending release-log
  proposal for a different intent digest, the submission refuses with `token-reused`. The
  registry checks this at admission and again at step 3 of §4 against the exact parent it
  extends, so of two submissions racing with one token at one parent, at most one commits.
  The same token on the same intent digest is an authenticated retry.

Use the actual compact JWS ASCII bytes for `token_sha256`. Verify with the issuer's public
JWKS over TLS and its pinned asymmetric algorithm allowlist, using `std.jwt.jwks_public` and
`verify_jwt_public`. The registry fetches each configured issuer's pinned JWKS at startup and
refreshes it on a timer, with at most one fetch in flight per issuer. It uses the held keys
until they expire. A submission can wait for an in-flight fetch if the registry has no
current keys. Reads continue during refresh. A token whose kid is absent from the current
keys gets the 503 refusal. Submissions never start a refresh. Require an unambiguous key,
the pinned issuer, the audience above, unexpired exp, valid nbf when present, iat no later
than admission, and the profile's signed claims. The registry selects the key URL and
algorithms from its own configuration.

### Claim profiles

A forge profile row's `kind` selects one claim profile. A token matches an `oidc` subject when
its `iss` equals `issuer`, its repository ID claim equals `repo_id`, its workflow equals
`workflow`, and, when the subject's `environment` is not null, its environment claim is
present and equal to it. A subject whose `environment` is null matches a token from any
environment or none.

| Profile | Repository ID claim | Workflow | Environment claim | Audience mode |
|---|---|---|---|---|
| `github` | `repository_id` | `workflow_ref` with the prefix `<repository>/` (from the signed `repository` claim) and the suffix from its last `@` removed; a `workflow_ref` without that prefix refuses | `environment` | PerIntent |
| `gitlab` | `project_id`; a token whose `pipeline_source` is `merge_request_event` refuses, because there `project_id` names the source project | `ci_config_ref_uri` with the prefix `<issuer host>/<project_path>//` and the suffix from its last `@` removed; a token without the claim, or whose claim names another project, refuses | `environment` | Fixed |
| `forgejo` | `repository_id` (with `repository_owner_id`, per [Forgejo Actions OIDC](https://forgejo.org/docs/latest/user/actions/security-openid-connect/#custom-claims)) | `workflow_ref`, as for `github` | None: only a subject whose `environment` is null matches | Fixed |

A reusable workflow claim alone cannot identify the calling repository. The registry refuses
tokens from an issuer without a configured `oidc` profile. The GitHub workflow
`acme/build/.github/workflows/publish.yml@refs/tags/release-12` in repository 123, run in
environment `release`, matches
`["oidc","https://token.actions.githubusercontent.com","123",".github/workflows/publish.yml","release"]`
for every tag and branch, and still matches after the organization or repository is renamed.
A team that wants to limit which refs may publish configures that on the forge's deployment
environment; the registry reads no environment rules and adds no approval step.

### Genesis

At genesis the client computes the **enrollment value**
`["hirsel-enroll-v1",origin,scope,grants]`, where `grants` is the initial grant set, and its
**proof line**:

```text
hirsel-enroll=<base32(SHA-256(canonical enrollment value))>
```

The line has 52 characters after `=`. The registry recomputes the value from the intent and
looks for the exact line in the scope's channel. Because the value names the origin, the
scope and every grant with its role, **a proof line or token made for one origin or scope
never enrolls another, and a line never enrolls a grant set other than the one it digests.**
The genesis intent is an `enroll`, or a `publish` carrying enrollment, signed by a member of
the initial grant set.

The scope's spelling selects its channels. There is no reserved list.

| Scope | Channels, checked in this order | Proves |
|---|---|---|
| `HOST`, or `HOST/TENANT` where HOST is not `k.hirsel.ai` and has no forge profile | DNS, then HTTPS, on HOST | Control of the domain. A domain's owner also enrolls tenants under it. |
| `HOST/TENANT` where HOST has a forge profile and TENANT is a user | Forge key list, then the user's profile bio | Control of the forge account |
| `HOST/TENANT` where HOST has a forge profile and TENANT is an organization or group | The organization or group description | Consent of its administrators |
| `k.hirsel.ai/FP` | None: the spelling itself (self-certifying) | Possession of the initial keys |

- **DNS.** Query TXT for `_hirsel.HOST` through both of the registry's configured
  DNS-over-HTTPS resolvers, using `std.doh` (RFC 8484) and `std.dns` (RFC 1035). The channel
  concatenates the character-strings within each TXT record in wire order. Both answers
  must contain a complete TXT record equal to the enrollment line. When
  exactly one does, the enrollment refuses with `enrollment-refused`. The refusal message
  gives both resolver hosts and the SHA-256 of each DNS response. When neither does, the registry
  checks HTTPS.
- **HTTPS.** Fetch `https://HOST/.well-known/hirsel-enroll`, a text document of at most
  4 KiB. The channel proves the scope when one of its lines equals the line.
- **Description and bio.** The forge account or organization record proves the scope when
  its profile field (bio for a user, description for an organization or group) contains the
  line as one complete line.
- **Forge key list.** The signer of the genesis intent is an `ed25519` or `sk-ed25519`
  subject whose key appears in the forge's public SSH key list for the user (rules below).
  The signer commits to every other grant in the set through the signed intent, so this
  channel needs no proof line.
- **Self-certifying.** `FP` is the first 26 characters of
  base32(H("hirsel.key-scope.v1", canonical initial grant set)), where H is the
  length-framed SHA-256 used for P. The registry makes no outside lookup. **A
  self-certifying scope binds only a grant set whose digest equals its spelling.** Later
  rebinds keep the spelling, as for every scope.

**Forge key-list rules.** Key lists are parsed by `ssh.parse_lines` of `hirsel.ai/ssh`.

- Only `ssh-ed25519` and `sk-ssh-ed25519@openssh.com` lines can match. **A line of an RSA, DSA
  or ECDSA type (`ssh-rsa`, `ssh-dss`, `ecdsa-sha2-*`, `sk-ecdsa-*`) or of any other type never
  matches**, whatever key it holds.
- An `ed25519` subject matches a line with the same 32-byte key. An `sk-ed25519` subject
  matches a line with the same key and application.
- Where the forge separates signing keys from login keys, the registry reads the **signing
  list** first and the **login list** only when the key is absent from it. A match in the
  signing list records `signing`; **a match found only in a login list records `login` in the
  evidence**, and the client reports the warning `login-key-proof`.

**Forge profiles are data.** A `RegistryDeploy.forges` record names the forge `host`, `kind`
and `api_base`, with the pinned `issuer`, `jwks_url` and `algorithm` for OIDC. It can set
`max_token_s` and name an `org_credential` file under the registry configuration directory.
`kind` is one of
`github`, `gitlab` or `forgejo` (which also covers Gitea), and fixes
the URL shapes and JSON field names in one exhaustive match. The account record classifies
TENANT as a user or an organization or group and supplies its numeric ID.

| Kind | Signing list | Login list | Profile field |
|---|---|---|---|
| `github` | `api.github.com/users/<u>/ssh_signing_keys` | `github.com/<u>.keys` | `bio`; organization `description` |
| `gitlab` | `/api/v4/users/<id>/keys` with `usage_type` `signing` or `auth_and_signing` | `<host>/<u>.keys` | `bio`; group `description` |
| `forgejo` | None | `<host>/<u>.keys` | `description`; organization `description` |

The GitLab lookup reads the array returned by `/api/v4/users?username=<u>`. Exactly one row
must match the requested `username` without regard to case. Its numeric `id` selects the signing
key list and goes into the evidence. [GitLab Users API](https://docs.gitlab.com/api/users/#list-users)
and [User SSH Keys API](https://docs.gitlab.com/api/user_keys/).

The supported public forge hosts are `github.com`, `gitlab.com`, `codeberg.org` and `gitea.com`.
A self-hosted forge opts in through its own domain. When HOST has no row and its DNS or HTTPS
channel holds the line `hirsel-forge=<kind>`, a
`HOST/TENANT` genesis treats HOST as a forge of that kind with `api_base` `https://HOST` and no
`oidc` issuer, and archives the declaration with the evidence. A HOST without a row or a
declaration is a plain domain. A forge declaration affects genesis proofs only. It never
selects a route, a trust pin or content. Each resolver must agree on the forge kind.
Distinct declarations in one DNS answer refuse regardless of record order.

**Fetches.** Every genesis fetch uses the public-only `Net` narrow with system-trust TLS, port
443 only, no redirects, a 5 second deadline, at most one concurrent fetch per host, and a body
cap of 64 KiB (16 KiB for key lists). The registry seals the read credential for the
configured API host, sends it only there, and omits it from archived evidence. A 429, or
a 403 with explicit rate-limit headers, puts that host into backoff. The registry refuses
during backoff without retrying the lookup and returns 503 with `["rate-limited"]`. The
writer bounds this backoff cache and evicts the entry with the earliest expiry when
inserting into a full cache. After a lookup finishes without a proof, the negative cache
answers subsequent requests with the same scope and enrollment value digest for 10 minutes.

**Evidence.** The scope-bind entry's `enrollment_digest` is the SHA-256 of the canonical
evidence array `[channel,list,account,enrollment,fetches]`, stored at `e/<digest>`:

- `channel` is `dns`, `https`, `forge-keys`, `forge-bio`, `forge-org` or `self-certified`;
- `list` is `signing` or `login` for `forge-keys`, otherwise null;
- `account` is `[kind,api_base,id]` with the numeric account or organization ID for a forge
  channel, otherwise null;
- `enrollment` is the enrollment value;
- `fetches*` holds `[url,time,body]` for every outside response the decision read, in fetch
  order: both DoH answer messages, documents, account records, key lists and any forge
  declaration. It is empty for `self-certified`.

### After genesis

Read the folded release log. The first committed scope bind fixes the enrollment. A
concurrent enrollment for an already bound scope refuses. An owner of the current generation signs a
`scope-rebind` from that generation to the complete next grant set; the generation increases
by one and releases keep their original spelling. An owner may remove or demote its own grant.

**The log is authority after genesis.** No outside fact changes a committed scope:

| Case | Result |
|---|---|
| A forge user renames their login | The scope keeps its grant set; whoever later takes the old login cannot enroll it, because it is committed. The evidence keeps the numeric ID. |
| A login is recycled before its first owner enrolled | The new holder can enroll. Nothing was logged under the scope. |
| A domain lapses and is re-registered | The new holder cannot reset the scope. |
| An owner loses every key | No reset exists. A recovery owner (see [CLI](cli.md#registry-publication-and-routing)) is the remedy. |
| The proof line is removed after enrollment | No effect: the evidence is archived and the log is authoritative. |

**A recycled login, a lapsed domain or a removed proof line never changes a committed
scope.**

### Namespace policy

Only scoped names publish, so toolchain names and `local/` names never do. No scope is
reserved in code or configuration: a scope under `hirsel.ai` needs a proof from `hirsel.ai`'s
DNS or HTTPS, and `github.com/hirsel-lang` needs that organization's description line. The
admission configuration's `namespaces` list restricts which scopes a registry accepts; a
private registry uses it, and the public registry sets `["*"]`. Its deny rows refuse
non-legal writes from named scopes or subjects with `denied`. The bucket object
`policy/deny.json` is a canonical JSON array `["<version>", [<rows>]]`. The version is a
positive decimal u64 string and increases on every replacement. Rows are
`["scope",scope,reason]` or `["subject",subject,reason]`. Publish a higher version with
an empty row array to lift all suspensions. Clients and the Directory handle names that
look alike.

Each writer reads the object at startup and refreshes it during service. A missing object
means empty policy at startup. A writer atomically replaces the whole policy used by upload
admission and the sequencer. Before it creates a
non-legal proposal, it refreshes and checks the policy again, including after a
compile or a wait in the queue. An unreadable, missing or invalid update leaves the last
accepted version in force. A writer refuses older versions and different bytes at the same
version. Denials leave existing releases verifiable and preserve public reads and legal
takedowns.

For an operator acknowledgement, run `tools/registry-deny-ack POLICY_FILE WRITER_ORIGIN...`
with the exact bytes written to the bucket and the direct loopback origin of every serving
writer, using individual tunnels if needed. Keep the writer roster and policy fixed during
the check. Each `GET /v1/deny-version/<version>` is uncached. A writer returns its version
and policy SHA-256 only after activation, settlement of outstanding proposals in both logs
and publication of its per-scope snapshots. The command acknowledges the update after every
listed writer confirms the exact bytes.

### Admission order and quotas

The registry checks a submission in this order, cheapest first, and **writes nothing before
the last check passes**:

1. Edge request budgets.
2. Metadata size and decoding.
3. Origin, `namespaces`, and the active deny policy.
4. Verify the signed intent from metadata. For workload tokens, use the configured issuer's
   current cached keys.
5. Check the grant and committed quotas. Charge a separate attempt for each admitted
   non-legal write, including attempts whose lookup or check later fails.
6. Verify any required genesis proof. Unproved external claims use a bounded lookup lane.
7. Reserve a scope position and body bytes, then read the frames and run §2 admission.
8. Recheck the relevant scope, label, grants, quotas and deny policy against the current
   verified fold before writing evidence for the commit.

Steps 1 to 3 make no outbound requests. The registry refuses invalid signatures without
retaining compressed frames or assigning a scope position. It can discard the remaining body
within the HTTP byte and time limits so clients that send the entire request can read the
refusal. The HTTP server sends the refusal and only drains within its bounded keep-alive
budget.

The self-certifying and external channels each have a check worker. The self-certifying
channel can run one check at a time and the external channel has its own check opportunity.
Each channel processes ready scopes in arrival order, with at most one position per authorized
scope until the request finishes. External enrollment lookups, frame expansion, and PACK-3
checks run outside the single writer. Rebinds and non-legal status changes reserve a
scope position and body bytes from the same pool, then go directly to the writer. Status
reads and legal takedowns have capacity separate from those reservations.

The registry bounds pending requests per proof channel. The total funded body bytes are
`host.registry.pending_bytes`, which defaults to twice the configured maximum request body
size and is shared equally between the channels. Each admitted request reserves its declared
body length or the maximum request body size when the length is unknown. A full queue or
unavailable reservation returns 503 with `["busy"]` and `Retry-After`.

Quotas count committed records whose `time` lies within the window ending at admission time,
plus the proposed record.

| Budget | Default |
|---|---|
| Release entries per scope per 24 h | 50 |
| Rebinds per scope and per signing subject per 24 h | 50 each |
| Non-legal status entries per scope and per signing subject per 24 h | 50 each |
| Declared compressed frame bytes per scope per 24 h | 512 MiB |
| Declared compressed frame bytes per scope in total | 4 GiB |
| Frame size, without a raised per-scope quota | 64 MiB |
| `scope-bind` entries whose `auth` subject is the genesis signer, per 24 h | 3 |
| Self-certified `scope-bind` entries per hour | 20 |
| Externally proved `scope-bind` entries per hour | 180 |

The release row records `compressed_bytes`, the positive decimal string of the sum of the
submitted Zstd frame lengths. The quota counts every submitted frame, including a frame
already present in the bucket. A self-certifying scope gets half of each per-scope default.
Operators set limits in `host.registry.quota`. The registry configuration's last field contains
scope overrides `[scope,releases,bytes_day,bytes_total,frame]`. Each limit there is a decimal
string or null to inherit the scope's default. The two hourly bind allocations cannot borrow
from each other. The 24-hour signer limit spans both channels. Changing a quota changes
admission policy without altering log entries or clients.
The `releases` setting and scope override also set the per-scope limits for rebinds and
non-legal status entries. The writer accounts for these two action types separately.
Their per-subject limits use the global `releases` setting. An unchanged grant set is
invalid as a rebind and consumes no attempt or committed quota.

Replay coalesces charges with the same principal and second. Admission expires buckets
strictly older than the rolling window and checks the remaining totals. A release at the
oldest included second still counts. Lifetime scope bytes include every committed release,
including expired buckets. If the admission clock is behind the relevant quota watermark,
the writer returns temporary unavailability until it can evaluate an exact window.

The writer keeps rolling attempt budgets in memory for self-certified work, unproved external
claims, and established external scopes. Each budget allows 4,096 attempts in an hour, with
`host.registry.attempts_per_subject` attempts per verified signer in that window (120 by
default). Replaying the committed logs reconstructs bind, release, rebind, and status quotas.
A writer restart
begins a new attempt window.

A quota refusal writes nothing and returns 429 with `["quota",budget,limit]`. Budget names
are `releases`, `bytes-day`, `bytes-total`, `frame`, `scopes-subject`, `scopes-self-certified`,
`scopes-external`, `attempts-subject`, `attempts-channel`, `control-scope`, and
`control-subject`. Queued work whose parent
or deny snapshot changed must be submitted again. Private objects from an earlier admitted
attempt may already exist if that attempt lost a commit race.

### Public records

Persist the signed intent digest and public evidence. For OIDC the log commits the token
digest. Where the issuer's historical keys can be archived, accept the matching compact token
for a public evidence archive **only after expiry**, validated against its historical keys and
admission time. The publisher or a monitor can deposit it after expiry. Distinguish missing
archival evidence from independently reverified evidence. Never persist a live bearer in a
row, pending intent, diagnostic or log. Scope records hold public identifiers and keys. There
are zero publisher accounts, password hashes, reusable tokens or credential tables.
Service-owned bucket, log-signing, witness transport and forge read credentials are outside
publisher state.

## 2. Compiler admission

The host explicitly grants a `Compiler` value. Its waiting operation
`check_library(compiler, request) -> Result<CheckedLibrary, Refusal>` runs one isolated,
target-independent check. Calling it reaches the `Compiler` authority kind. It conveys no
general process launch, path lookup, network access or native module admission. Registry
admission uses the [PACK-3 supervisor](packing.md#pack-3-the-compiler-service) for seats,
queueing, bounded diagnostics and the process-group deadline. Registry admission requires
OS aggregate caps. Darwin currently returns `Unavailable` before spawn. The
following is a typed value schema. Pass length-delimited bytes by value or by
read-only handle with a checked length.

```text
CheckLibrary = { root: digest, content: bytes,
                 closure: [{root: digest, content: bytes}],
                 history: [{origin: origin, identity: id, version: semver, root: digest}] }
CheckedLibrary = { root: digest,
                   header: {identity: id, version: semver, min_hirsel: core, charge: "charge-v1"},
                   bindings: [Binding], interface: InterfaceV1, authority: Card }
Binding = [alias, id, "toolchain"] | [alias, id, "exact", tested_root]
        | [alias, id, "floor", tested_root, bound_version]
Refusal = Rejected(text) | Unsupported(text) | Minimum(core, version)
        | Limit(Input|Cpu|Wall|Memory|Output) | Busy | Unavailable(text) | Internal(text)
```

`Unavailable` means the check did not run or was cancelled: the host cannot confine a
worker, the worker cannot start, or the request ended first. `Internal` means a started
worker ended or replied outside its protocol. This includes a crash, an unknown exit
status, an undecodable reply, or a mismatch between the reply and the request. The same
classification applies to source reads and PACK-3 module compilation.

The registry constructs `history` **only** from release leaves whose inclusion it verified at
a trusted checkpoint of the registry routed for the child's scope. The uploader may supply
proofs and bytes but cannot assert a verified history row. Supply a row for every distinct floor
target in the closure; supplied rows for exact children must match their decoded headers too. The worker computes every root and decodes every C with the driver's
canonical decoder. Verify the exact tested closure under
[CAC-2](launch.md#content-addressed-publications), then perform the library front-end check
with the installed toolchain. The worker's decoder applies the minimum check of packages MIN-4
with the installed toolchain's version to the head and to every closure entry. An unsatisfied
minimum is `Minimum(required, running)`: the package's minimum and the registry's version. For **each** floor compare the child's decoded identity,
version and root against both the binding and its verified history tuple. A self-declared
SemVer, a label, or a valid proof from another scope's registry cannot establish a floor.
Exact pins require the matching child's C; toolchain bindings come from the installed
toolchain. No native linking, foreign initialization, package tests or publisher code run.

The worker front-end checks the head from its own bytes. When the closure selects `std`,
every package below the head (an installed toolchain library or a closure entry) is read
from its package image ([PKG §10](packages.md#package-images)): first from the images the
installed toolchain shipped, then from the designation's image cache. A package with no
valid image in either is checked from its `C`, children first, and its image is written.
A missing, damaged or mismatched image is a miss. It is never a refusal and never a hit.
The head gets no image at its own publish; the first later request that binds it checks
it once. The worker opens no remote, so every image it reads was checked by this host or
shipped by its toolchain.

The designation's image cache is the directory
[`host.registry.check.images`](../operator-settings.md#host-registry-check-images). Unset, the cache
lives in the designation's private scratch and ends with the service process. The supervisor
is its only writer. A worker reads the accepted images and writes one staging directory of
its own job, which is removed when the job ends. After a worker that accepted or rejected
its head exits, the supervisor moves each staged image under its key with one rename; any
other end discards the staging directory. An accepted image is never replaced or removed
while another worker is seated. The summed file length of the accepted images never exceeds
[`host.registry.check.image_bytes`](../operator-settings.md#host-registry-check-image-bytes): the
supervisor evicts whole images, oldest first, while no other worker is seated, and
otherwise drops the staged image. A dropped or evicted image costs one later check and
nothing else. Images the toolchain shipped are outside the cache and its limit. A toolchain
upgrade changes every key, so no earlier image is opened again; earlier images leave by the
limit.

Return bindings in C order. `InterfaceV1` is the unfiltered interface projection of
`hirsel inspect --interface --json` for the head package (version, package, modules with
path, extends_core and items with definition, name, kind, signature and optional doc).
`Card` has the same fields and meanings as the §11 audit projection: `carried` maps export
to `{takes,returns}`, `reached` maps export to `{kinds,operations,provided,contained,unresolved}`, and
`verdict` is pure, conditional, unknown or the reached-kind list. `operations` is the set of
reached operation names and is encoded as a sorted JSON array. Compute this from the
checked program. Later instantiations and consumer ceilings still get checked on every build.
Publish the RFC 8785 encoding of the success object as a sidecar. Discovery checks the digest of the intent at `e/<intent-digest>`, its canonical envelope,
registry origin, action, release fields and checked alias coverage before exposing declarations.
Replay refuses a publish body other than `publish-v4`.
Missing or corrupt evidence refuses replay. The log binds the sidecar digest
and the compiler build identity. The service never implements a second Hirsel decoder for C.

Ingress checks each compressed length against [`host.registry.upload.frame_bytes`](../operator-settings.md#host-registry-upload-frame-bytes) and the sum against
[`host.registry.upload.total_bytes`](../operator-settings.md#host-registry-upload-total-bytes) before allocation. During expansion it enforces
[`host.registry.check.raw_bytes`](../operator-settings.md#host-registry-check-raw-bytes) per C, [`host.registry.check.total_bytes`](../operator-settings.md#host-registry-check-total-bytes) including the head, and
[`host.registry.check.packages`](../operator-settings.md#host-registry-check-packages) including the head. The worker independently checks those lengths and counts.
Each C occupies one Zstd frame with a declared size, no dictionary and a valid checksum when present.
The decoder checks [`host.registry.zstd_window_bytes`](../operator-settings.md#host-registry-zstd-window-bytes) against the advertised frame window. It reserves at most the smaller of the configured window and the declared output size for history, and bounds the output as it decodes.

The registry reserves space for [`host.registry.max_body`](../operator-settings.md#host-registry-max-body) and its incoming chunk before opening the listener.
`host.registry.max_body` must stay below the request-body cap of any proxy in front of the registry, so the registry's typed refusal is what a client sees.
Each of the [`host.registry.http_slots`](../operator-settings.md#host-registry-http-slots) readers must have space for a frame and its input chunk.
A Registry writer may use `compiler.check_library_input` with an ordered manifest of
authenticated roots and exact expanded lengths plus verified release history. The
Compiler admits the manifest and reserves its queue charge before the stage producer
can send. The Registry owns the immutable stage and its reservation. It expands one
extent in bounded chunks and marks the extent complete after checking its exact end
and root. The worker checks the same expanded bytes under the same confinement. The
handoff requires every extent's exact end and producer completion followed by EOF.
Refusal, cancellation, or the worker deadline closes the handoff so the compiler can
return while the stage owner settles any outstanding read.

The supervisor counts [`host.registry.check.history_bytes`](../operator-settings.md#host-registry-check-history-bytes) separately from package bytes. Worker confinement enforces [`host.registry.check.cpu_seconds`](../operator-settings.md#host-registry-check-cpu-seconds), [`host.registry.check.wall_ms`](../operator-settings.md#host-registry-check-wall-ms) and [`host.registry.check.memory_bytes`](../operator-settings.md#host-registry-check-memory-bytes). The supervisor bounds the result and diagnostic channels with [`host.registry.check.output_bytes`](../operator-settings.md#host-registry-check-output-bytes) and [`host.registry.check.diagnostics_bytes`](../operator-settings.md#host-registry-check-diagnostics-bytes).

An operator can pass the registry configuration file to a designated compiler with `hirsel run --settings FILE`. Grant settings also accept scoped `--set` assignments. The registry reads `settings.hcfg` from its configuration directory and refuses an explicit compiler limit that differs from its grant. Omitted compiler limits inherit the designation. The writer and discovery service accept their registry settings as program arguments, for example `--set host.registry.upload.frame_bytes=1048576`. An assignment that repeats a field in the settings file refuses startup.

The discovery supervisor reads `registry_readiness` from `/etc/hirsel/host.hcfg`
when the file exists. To use a different file, start the discovery image with
`hirsel launcher run IMAGE -- --hirsel-registry-host-settings=FILE`.
The recorder is off unless the host settings explicitly enable it.

```hcfg
host_v1.Host(registry_readiness: Some(RegistryReadiness(
    enabled: Some(true),
    threshold_ms: Some(1000),
    memory_bytes: Some(65536),
    interval_ms: Some(60000),
)))
```

The example shows the defaults for the three limits. The threshold must be
positive and the interval must be at least one minute. Both must fit in
monotonic nanoseconds. The process memory allowance must be at least 8 KiB.

Each summary reports elapsed nanoseconds since the readiness handler began.
It marks dispatch, worker entry, checkpoint verification, the release head
check, and the directory reply. A deadline miss qualifies even below the
threshold, including when a queued request expires before entering a worker.
Missing stages are shown as `-`. The bounded queue drops samples when full
without delaying the readiness reply. The writer counts rate-limited summaries
and carries losses forward as producers report them. It emits to stderr using
the discovery process's existing grant, independently of trace sampling.

The managed launcher uses the same setting for the Runner's slow Store calls.
The Runner requires a threshold of at least 1,000 milliseconds and accepts a
memory allowance from 8 to 64 KiB. It records dispatch, worker entry and the
Store reply, and captures deadline misses below the threshold. Only fixed-width
timings and counts travel over the lifecycle stream. The launcher writes at most
one summary per interval across all its Places. Recorded launches omit these
diagnostics.

The OS confines the worker before processing input. Expose only the toolchain, request bytes,
a private scratch directory and, to a `check_library` worker, the accepted images read-only
and its own staging directory. Clear inherited environment and file descriptors except the
bounded request/reply channels. Deny socket creation and access to the host network,
credential stores, other jobs, host home, agent sockets and service secrets. On Linux a
read-only mount allowlist, OS network/socket denial and a memory cgroup can enforce this.
Every supported host must enforce equivalent denial and aggregate resource caps or return
`Unavailable` before spawning. An empty environment or a CLI offline flag alone is
insufficient. The Linux worker is one task: its `pids` cgroup admits no second thread or
process and its syscall allowlist has no `clone`, `clone3`, `fork`, `vfork` or `execve`. The
supervisor sets its stack limit before `exec`, and the worker evaluates constants on that
stack. A cap or isolation failure yields a typed refusal and no registry writes.

The same grant offers `compiler.read_source(c, content, path, limit) -> Result[String,
SourceReadError] waits`. It decodes one expanded C v5 archive with the same decoder,
validates a canonical relative `.hirsel` path, and returns the member's UTF-8 text.
`InvalidPath` covers paths outside the canonical syntax, `MissingPath` covers absent
members, and `MalformedArchive` covers undecodable archives and non-UTF-8 members.
`Limit(Output)` refuses a member larger than the requested byte limit before returning
any text. The worker and queue use the same confinement and resource refusals as
admission. The Registry verifies the release status and the bounded Zstd frame against
its signed release root before requesting the source. The MCP, HTTP and CLI discovery
entries require a `Compiler` grant. The registry checks [`host.registry.mcp_source_bytes`](../operator-settings.md#host-registry-mcp-source-bytes) against the escaped reply budget before fetching source. An `Internal` source
refusal returns HTTP 500 with `["internal"]` on the JSON discovery route.

Discovery can request a library inventory through the same confined Compiler grant.
`compiler.index_release` decodes the verified C once. It returns members in canonical path
order with their assigned module components, original UTF-8 bytes and public declarations.
A declaration records the syntax kind, name and byte offset of its first significant token.
The inventory excludes foreign artifacts. The caller supplies ceilings on file count,
aggregate and per-file bytes, line count, bytes per line, public declarations and encoded
output. A deterministic input limit identifies the dimension that refused the inventory.

`compiler.list_source` returns a page of member metadata by ordinal. A historical
`compiler.read_window` returns the selected member, a sidebar page, the original bytes
in the requested window and the starts of its neighboring windows. A line feed advances
one line. The CR in CRLF belongs to the terminator. A trailing line feed adds no empty
line. All three operations use the source worker's confinement and preserve its typed
resource and availability refusals.

The `source` tool accepts a release root and an optional `path`. With a path it
returns that file's text. Without a path it returns `files`, the total member count
and a `next` ordinal, or null at the end. Pass that ordinal as `first` to continue.
The Directory projects member metadata during replay of the verified release logs.
Inventory reads use that projection, including for historical releases. An archive that
exceeds the compiler inventory limits returns an explicit refusal. Both operations
check the release status and pass the final signed status fence.

The discovery tools share their arguments and results across MCP, HTTP
(`POST /v1/discovery/<tool>`) and the read-only command (`--json <tool> <object>`).
`code_search` finds matching physical lines of current releases and returns pinned
source locations and numbered context. It generates candidates from the least frequent
query atom, ranks them by that atom's BM25 score, and verifies the full query against each
candidate line that can rank. `symbol_search` searches checked exports and
returns the defining line when the compiler can identify it. Both report eligible and
indexed roots and reasons for excluded roots. A current release is the highest active
stable version, or the highest active prerelease if all active versions are prereleases.

`dependencies` lists checked bindings of a release by alias, including their tested
roots, floor versions and declared or toolchain ceilings. `dependents` lists
each active dependent identity once with its highest qualifying version. Continuations
bind the query to its target and the verified release and status heads. Release search
accepts either `depends_on` for an exact tested root or `depends_on_identity` across
versions. Its `authority` filter requires a reached kind. Searches without text
can seek the indexed lifecycle, authority facet and scope prefix before applying
the remaining filters.

`POST /v1/discovery/subject_scopes` accepts `{"fingerprint":"SHA256:..."}`. The fingerprint
uses the canonical unpadded base64 form from §1. The endpoint returns HTTP 200 with
`{"fingerprint":"SHA256:...","scopes":[{"scope":"example.org","role":"owner","bind_leaf_index":12}]}`.
Each scope appears once, in ascending scope-name order. The role is `owner` or `publisher`.
If more than one grant shares a fingerprint in a scope, `owner` takes precedence.
`bind_leaf_index` is the zero-based release-log index of the scope's latest bind or rebind.
The response carries `Cache-Control: no-store` and `hirsel-release-head` for the served
projection. An unknown fingerprint returns an empty `scopes` array. Malformed or missing
fingerprints return HTTP 422. A subject with more than 100 candidate scopes returns
HTTP 422 with `"query too broad"`.

The Directory seeks to the fingerprint's key range in its fingerprint-and-scope index.
Each bind or rebind updates that index. A rebind removes revoked grants.
Clients use the result to find candidate scopes and verify current authority against the
signed release log.

**Directory scope pages.** `/s/<scope>` shows a scope's genesis proof (`channel`, the matched
key `list` and the forge `account`), its current grant set with each grant's role, kind,
fingerprint, packages and actions, and its newest 100 releases. It marks a scope whose owners
are all `ml-dsa-65` keys, and warns when the proof matched only a login key list.
`/s/<scope>/feed.atom` is an Atom feed (RFC 4287) of the same releases in log order. `/enroll`
teaches the enrollment sessions and `/policy` states the abuse, takedown and appeal process.
Because `/enroll` and `/policy` render fixed build documentation rather than live Directory state,
HTTP serves them directly (without querying the Directory snapshot or emitting
`Hirsel-Release-Head`) with `Cache-Control: public, max-age=60, must-revalidate`, a deterministic
quoted SHA-256 build ETag, conditional `If-None-Match` (`304 Not Modified`) handling, and no query
parameters. Authenticated requests carrying `Authorization` still receive `Cache-Control: no-store`
without an ETag. `/p/datastar-rocket.js` and `/p/register.js` follow the same `public, max-age=60, must-revalidate`, build ETag,
conditional `304`, and query-rejection contract.
The `scope`, `flags` and `guide` discovery tools return the data each page renders.

Scope and Atom rendering reverse-scan a Store projection keyed by scope and release
leaf index, stopping after the newest 100 rows. The flags seek a predecessor by
version precedence and read the scope's dependent totals from the projected graph.
The final signed status fence covers these responses.

**Anomaly flags.** A release page's authority card shows its scope's proof channel and these
flags. They are display only and never refuse a release:

- `new-kind`: the release reaches a kind that the highest lower version of its identity did not.
- `young-scope`: the release reaches `Exec`, `Foreign` or `Cred` and was published less than 30
  days after its scope's genesis.
  The page shows a release in the project's own `hirsel.ai` scope with an Official badge in place
  of this note. The `flags` tool still reports it.
- `confusable`: the scope's skeleton (remove `-` and `_`, map `1` to `l`, `0` to `o`, then `rn`
  to `m`) equals that of another scope with more than ten times its dependents.

Discovery verifies and ingests the current signed release head before it folds the
Directory's search projections. A release that advances the head during ingestion
joins that pass. A release that arrives during the fold can enter the next pass.
The working rows, graph and search projections become visible together when the
Directory replaces its named Store pin. Retired generations are reclaimed in
bounded maintenance steps after publication. HTTP responses that serve a Directory snapshot include
`Hirsel-Release-Head`, the decimal size and lowercase hexadecimal tree root of
the served release head separated by a space.

Discovery serves the previous pinned snapshot while it builds the next one,
including after a restart. Until the first complete snapshot is published,
discovery reports that its projection is unavailable. The deployment probe,
`GET /v1/discovery/ready`, returns 200 through the same serving pin and signed
status check as a discovery query. A recovered pin must also match a prefix
of the writer's verified release log before the dispatcher accepts it.

The JSON and MCP listeners share a bounded pool of readers over the same immutable
Store pin. Each admitted request keeps its pin through the status check, including
while it fetches and verifies a source frame. A full pool returns temporary
unavailability. The operator's [HTTP slot setting](../operator-settings.md#host-registry-http-slots)
bounds listener connections, MCP streams, and concurrent discovery answers. Each
of those limits has its own hard ceiling.

Before sending a successful content-bearing response, discovery compares both
the size and tree hash of a recently verified signed status checkpoint with
the prepared snapshot. A single worker fetches and verifies the writer's
checkpoint with a two-second deadline. Concurrent callers share the result, and
discovery reuses it for at most one second after verification. A mismatch or
failed verification makes the response temporarily unavailable. Failures expire
after the same interval, so a failed refresh replaces the previous head.
The read-only command verifies the writer's checkpoint directly.
Live Directory HTML, JSON, Atom and MCP responses
(`/`, `/search`, `/p/...` other than `/p/datastar-rocket.js` and `/p/register.js`, `/s/<scope>`, `/s/<scope>/feed.atom`,
`/v1/discovery/...`, `/mcp`) use `Cache-Control: no-store` with no application ETag. Both the
writer and discovery dispatchers skip queued calls whose request deadline has already expired so
timed-out clients do not consume origin work. A query that exhausts its read budget returns
`query too broad` as a request error. Snapshot and checkpoint unavailability remain temporary
failures.

## 3. The two logs

The release and status prefixes are `/log` and `/status`, respectively. Their distinct
checkpoint origins are the registry authority (host and nondefault port) followed by the
prefix. Each has a pinned log public key. Use C2SP signed notes, checkpoints, timestamped
Ed25519 witness cosignatures and tlog-tiles. No checkpoint extensions. In each log, entry
bytes E are the canonical JSON row below. The bundle frames E with its two-byte big-endian
length (maximum 65,535). The leaf is SHA-256(0x00 || E), a branch is SHA-256(0x01 || left ||
right), and the empty tree is SHA-256(empty). Use RFC 6962 tree shape and proof order.

| Entry | E, in field order |
|---|---|
| Initial scope | `["scope-bind",scope,grants,enrollment_digest,time,auth]` |
| Scope change | `["scope-rebind",scope,old_generation,grants,time,auth]` |
| Release | `["release",identity,version,min_hirsel,root,description,source_commit,time,generation,compiler_id,facts_digest,compressed_bytes,auth]` |
| Retirement | `["retire",root,previous_event,reason,message,time,auth]` |
| Reinstatement | `["reinstate",root,previous_event,message,time,auth]` |
| Advisory | `["advise",root,previous_event,osv_id,osv_digest,time,auth]` |
| Legal removal | `["takedown",root,previous_event,reason,message,time,auth]` |

The first three types belong only to the release log, the last four only to status. `time`
is registry admission time in UTC Unix seconds. `source_commit` is a full lowercase hex Git
object name (40 or 64 digits) or null for a non-Git source. Description, message and reason
are UTF-8 strings. Retirement reason is one of security, deprecated, invalid, renamed, other.
`compiler_id`, `facts_digest`, `enrollment_digest` and `osv_digest` are digests. `grants` is
a grant set and `enrollment_digest` addresses the genesis evidence, both as in §1.
`auth` is `[subject,intent_digest,token_sha256,signature]` with exactly the field of its
proof kind populated, the other null: `token_sha256` for an `oidc` subject, otherwise
`signature`, the base64 key proof (a raw Ed25519 signature, an ML-DSA-65 signature or an
SSHSIG blob). Store canonical intent bytes and referenced public
evidence at `e/<digest>`, addressed by ordinary SHA-256. For a status action its intent
payload is the row's fields between previous_event and time, in order, as an array. Its
generation selects the grant set in the release log. Takedown uses a separately configured
registry legal operator key (the route pins its public key as `legal-key`), generation zero. Every other status event
requires a grant in that generation whose role permits the action (§1) for the committed release. There is no status for a nonexistent root.

Fold status rows in index order. `previous_event` is null for the first event on that root,
otherwise the leaf hash of the immediately preceding event on it. A retire changes active
to retired, reinstate changes retired to active, and takedown is terminal. An advise upserts
the current OSV record by (root, osv_id) independently of retirement. The public canonical
OSV JSON sidecar must match the digest and id, name the package under ecosystem `Hirsel`,
and cover that exact version in affected versions or a SEMVER range. Preserve OSV aliases,
severity, references, modified and withdrawn fields; a later withdrawal clears that advisory
only. A structurally invalid transition or missing required evidence refuses verified use.
Neither reinstatement nor withdrawal erases history.

At each prefix serve `checkpoint`, `tile/<level>/<index>[.p/<width>]` and
`tile/entries/<index>[.p/<width>]`. Use the C2SP base-1000 three-digit grouping with an
`x` on each nonfinal group, 256 hashes per full tile, partial widths 1–255 and levels spaced
eight binary heights apart. A full entry bundle has 256 framed rows. Use C2SP content
types and serve these resources without redirects. A full tile can supply the prefix of a historical partial; when the origin synthesizes a partial
tile or entry bundle by slicing a full object, it computes a representation-correct strong ETag
over the sliced bytes rather than forwarding the full object's ETag. Release checkpoints,
historical heads and version hints use
[`host.registry.checkpoint_cache_s`](../operator-settings.md#host-registry-checkpoint-cache-s)
with revalidation. Status checkpoints are not cacheable (`Cache-Control: no-store`, never `304`).
Tiles, entry bundles and content-addressed evidence use
[`host.registry.cache_immutable_s`](../operator-settings.md#host-registry-cache-immutable-s).
For anonymous cacheable GET/HEAD responses with an ETag (mutable checkpoints/heads/hints, tiles,
synthesized partials, evidence, frames after status check, `/p/datastar-rocket.js`, `/p/register.js`, `/enroll`, and `/policy`),
the origin evaluates RFC 9110 `If-None-Match` (weak comparison, tag lists, and `*`) and returns
`304 Not Modified` with an empty body and matching `ETag` and `Cache-Control` (preserving
`Cloudflare-CDN-Cache-Control` when present). All canonical static URLs (`/c/<P>.zst`,
`/e/<digest>`, `/{log,status}/tile/...`, `/{log,status}/checkpoint`, `/{log,status}/heads/<size>`,
`/versions/<name>`, `/p/datastar-rocket.js`, `/p/register.js`, `/assets/*`, `/.well-known/hirsel-registry.json`, `/enroll`,
`/policy`) refuse stray query strings (`400`, `no-store`). The origin checks takedown status on
every frame read. Frames carry `Cache-Control: public, max-age=0, must-revalidate`, so clients and
downstream shared caches revalidate every request. With
[`host.registry.purge`](../operator-settings.md#host-registry-purge) set, the origin adds
`Cloudflare-CDN-Cache-Control: public, max-age=31536000, must-revalidate` for the purgeable edge.
The origin omits that header when purge is unset. Verified use requires the complete status suffix
described below. Requests carrying `Authorization` or session headers, `POST` responses,
`Set-Cookie` responses, `410` takedowns, and errors are forced `Cache-Control: no-store` (and
`Cloudflare-CDN-Cache-Control: no-store`).

**Deployment configuration.** The writer and Directory tools read the named-field
`RegistryDeploy` JSON object in `registry.json`. The `trust` record pins the origin and
release, status and legal keys. Its `witness` is either the JSON string `"Preview"` or a
`"Witnessed"` object whose payload has exactly two named endpoints, `first` and `second`.
Each endpoint carries a verifier `key` and an HTTPS `url`. Witnesses must have distinct
operators, public keys and URLs. The parser accepts JSON whitespace and refuses positional
deployment arrays, unknown fields and extra witness entries. Ports including `writer_port`
are unsigned 16-bit JSON numbers.

`storage` names the registry and snapshot buckets and their shared generation prefix. The
Directory gets its pins and the writer's port from the deployment file. The supervisor
supplies the local projection size and selects public reads for the release Machine.
The installed CLI embeds the public deployment's trust pins. The image build derives
the static enrollment document's origin and scope from the same trust record.

**Edge ingress.** The deployment's Hirsel Registry front serves registry traffic
only over the private Cloudflare Tunnel Unix socket (`unix:/run/registry-tunnel/origin.sock`),
trusting `CF-Connecting-IP` only on that socket. A separate private `:8081` listener serves
Fly's `GET /healthz` check and `/v1/discovery/ready`. On the tunnel socket it refuses
unknown hosts (`421`), unsupported methods (`405`), noncanonical paths (`400`), and unexpected or
stray query parameters (`400`) before origin routing, strips `Cookie` headers on anonymous static
routes before cache lookup and origin fetch, and enforces per-visitor and global rate and
concurrency caps across `/`, `/search`, `/p/...`, `/s/...`, discovery, `/mcp`, `/v1/submit`, and
the catch-all writer route while reserving dedicated capacity for `/v1/discovery/ready` and
`/status/checkpoint`.
[Tiles](https://c2sp.org/tlog-tiles) · [Checkpoints](https://c2sp.org/tlog-checkpoint) ·
[Witness protocol](https://c2sp.org/tlog-witness)

**Acceptance.** Verify the log signature, origin and two pinned independent external witness
operators over the *same* checkpoint text in **each** log. Both signed timestamps must be in
the inclusive interval ending at the verification time and extending back by [`host.registry.witness_fresh_s`](../launch-settings.md#host-registry-witness-fresh-s). Pin the pair for a trust domain: arbitrary two-of-many
disjoint quorums do not establish a common history. A quiet log periodically resubmits its
unchanged size and root for fresh signatures and CAS-replaces only the signed envelope.
A deployment with no independent witnesses must explicitly advertise and configure a
single-operator signed-log wipeable preview (quorum 0). The public origin can serve this
preview. Selection and audit output labels it as unwitnessed. Preview still checks log
signatures, consistency, inclusion and status replay. Never auto-downgrade on an outage or
count two keys of one operator as independent. Public witnessed selection starts only with
two independent operators. The verifier accepts a witnessed checkpoint only within the stated timestamp window.
That predicate concerns the signed prefix.

For each origin keep the last verified checkpoint. A smaller head, a different root at the
same size, or failure to prove RFC 6962 consistency to a larger head refuses. Keep both signed
notes as evidence without replacing the trusted head. Requests for named add, update and
audit verify both logs. Fetch the release row and verify its O(log N) inclusion path against
the release checkpoint, comparing identity, version, P and facts to what was requested.
A label or a version-list hint may locate a leaf but cannot authenticate it. Inclusion does
not prove completeness of version discovery. For status, start at zero on first use, or from
a previously verified local replay state and its exact checkpoint. Fetch **every** successive
entry through the new status size, rederive the RFC 6962 root using the saved frontier, and
apply every transition before using any result. Missing suffixes, gaps, corruption, stale
signatures, wrong origins or an incomplete replay refuse the command. Persist the folded
state, frontier and signed head atomically. A mirror returning an empty per-root status list
cannot conceal a retirement present in the accepted checkpoint. All refusals precede any
manifest or lock write.

## 4. Bucket commit and recovery

For the authority over exported copies, see [CAC-3](launch.md#store-holds).

Use a bucket with strongly consistent per-key reads, conditional creation and strong ETags.
Writers read the bucket directly. One witnessed checkpoint CAS publishes a nonempty batch in
one log. Acknowledgement requires proof of inclusion in the committed log.

| Bucket key | Contents and writer |
|---|---|
| `c/<P>.zst` | One package frame, indexed by its uncompressed library root. Fresh retrieval of taken-down content is disabled. |
| `e/<digest>` | Immutable public evidence or compiler facts. Expired tokens here are raw compact JWS, other evidence has the canonical encoding in §§1–3. |
| `log/pending/<N>`, `status/pending/<N>` | Private, immutable winning proposal at parent size N (ungrouped decimal). |
| `log/tile/…`, `status/tile/…` | Immutable C2SP hash tiles and entry bundles. |
| `log/checkpoint`, `status/checkpoint` | Current signed checkpoint, including required cosignatures. Initialize a signed empty head by conditional creation. |
| `log/heads/<size>`, `status/heads/<size>` | First quorum envelope for a batch ending at size, immutable. It becomes a publication-time receipt only after inclusion in the committed history. |

At the origin, expose the two C2SP prefixes, content and public evidence. Keep pending
proposals private. For `/deny/<scope>.json`, derive a JSON array of
`["scope",scope,reason]` and `["subject",subject,reason]` rows from the active deny policy and
the scope's grants at the verified release checkpoint. Serve a strong validator for the exact
body and send `Cache-Control: no-store` on both positive and negative responses. A bind or
rebind evicts the scope's URL at a configured CDN.
The Directory reads this URL for `/s/<scope>` and the JSON and MCP
`scope` results. HTTP 404 means no deny rows. The JSON and MCP results
include a `denials` array of objects with `kind`, `target` and `reason` fields.
The target is the scope name or the subject's fingerprint.
The derived static version hint at `/versions/<name>` is a canonical list
of `[version,min_hirsel,release_index,first_head_size]` rows. It may be rebuilt by scanning the release
log; lag may delay discovery. A publisher receipt supplies the same locator immediately.
Clients check hints against the logs. The history is sufficient to regenerate every hint.

The origin reserves `/`, `/search`, `/p/` and `/assets/` for a human-readable view of the
registry. These paths carry no protocol meaning, and clients must not depend on them.

0. **Admit before any write.** Verify the precise intent and current scope authority,
   capture the parent and authenticated child history, check the Zstd and C limits and P,
   and run §2. Check that the header's identity, version and minimum equal the intent's. Check all row
   sizes, the signer's grant and role, quotas, generation, label conflicts and state
   transition in the order of §1. A refused admission writes nothing. Freeze the entry
   bytes, timestamp and public evidence. For a status change first read the status parent, then authenticate against the
   committed release and scope generation read during this admission. Retain that status
   parent through step 3 or restart admission. A rebind overlapping
   an already admitted status operation can follow that authorization read; a later request
   must use the new generation. A retry at a different status parent needs fresh admission.
1. **Store bind evidence.** For first use, conditionally create the public evidence
   referenced by the proposed scope bind. For an idempotent retry, verify inclusion and
   return the original locator before any blob PUT.
2. **Store input.** With `store_no_clobber` install the verified frame(s) and public evidence
   required for this batch. On `Exists` verify the expanded root and frame limits (two valid
   compressions may differ); for a digest-addressed sidecar verify its bytes. Before step 3,
   a dead writer may leave unreferenced content or evidence. The scope and label remain
   available until a proposal wins the pending slot. A helper can finish the saved proposal
   using only the durable inputs.
3. **Choose the next leaves.** Read the signed parent and strong ETag together from the
   destination log. Against that exact committed state recheck uniqueness, scope generation,
   status predecessor, admission validity and the single use of a fixed-audience token (§1).
   An `enroll` proposes its authenticated scope bind as one leaf. A first publish proposes
   its scope bind followed by its release in **one** CAS. Later operations cite the resulting
   generation. The proposal at `pending/<N>` has bytes
   `["hirsel-pending-v1",checkpoint_origin,N,parent_tree_hash,[base64(E),…]]`,
   where the hash is hex and the last list is nonempty. Every required input is durable
   before `store_no_clobber` chooses this slot. On `Exists` read the winner. If its
   (origin,N,hash) still equals the current parent, **finish those exact bytes** at steps
   4–6, even on behalf of another request. No re-encoding, clock reading, renewed bearer
   or lease is needed to help. If the parent has advanced, check whether one's operation
   is already included. Otherwise recheck the affected scope, label, token, roots, quotas
   and deny policy at the new parent. A nonconflicting proposal can reuse its verified
   proof and compiler result while both remain applicable.
4. **Materialize.** From the committed prefix and the saved batch derive the unique new
   entry bundle(s), partial/full hash tiles and checkpoint text. Write each new immutable
   object with `store_no_clobber`; on `Exists` verify byte equality. A mismatch is a hard
   integrity failure. No mutable tile can point a client at another successor.
5. **Witness.** Sign the candidate checkpoint text with the log's deterministic Ed25519
   signature. Submit to each configured witness with its last known size and consistency
   proof. Each POST uses the absolute commit deadline. Verify every returned cosignature
   with the configured maximum age and 15 seconds of forward clock skew. On a protocol
   `409 text/x.tlog.size`, parse the
   returned size. If behind the candidate, resubmit from that size with a consistency proof.
   If at the candidate size, resubmit the **same signed head** with old size equal to candidate
   and an empty proof. Only a verified success signature counts. If ahead, re-read the
   committed head and reconcile ancestry; an unreconciled fork or a same-size different hash
   refuses. Create the historical envelope by no-clobber. On `Exists`, verify the same
   signed text and quorum, allowing different valid cosignature timestamps. Refresh expired
   signatures for the current envelope while keeping the first receipt for age.
6. **Publish.** `store_if(checkpoint, Match(parent_etag), witnessed_envelope)` is the commit.
   `Applied` permits acknowledgement with origin, leaf index, P (when applicable) and
   checkpoint. On `Mismatch`, fetch the current head. A heartbeat can change ETag at the
   same size/hash; repeat the CAS with its fresh ETag and sufficiently fresh signatures.
   A later head permits acknowledgement **only** with inclusion of this operation and proof
   of extension. If a helper committed another request, resume the caller's request at step
   0. Status idempotence uses the authorized intent digest and predecessor; once committed,
   replay returns the existing index even if intervening events changed state. A lost reply
   never implies a second publish or status transition.

Apply the same readback rule at every uncertain PUT, including genesis and checkpoint CAS.
The object client can reconcile its own put-id metadata for no-clobber requests; an
`Uncertain` escaping it has no success verdict. Read from the origin. Compare actual bytes,
expanded root, or witnessed ancestry as appropriate. If absent, retry the same conditional
creation; if still at the parent, retry the same conditional CAS. Readback unavailability
leaves the caller unacknowledged. Never substitute an unconditional PUT or a bucket listing.
A helper handles each log independently, including after a crash between witness responses.
On startup, read the signed checkpoints, fold the C2SP entry bundles, and verify each
reconstructed root before installing its fold. Read pending proposals only at the current
parents.
A heartbeat races on the current checkpoint's ETag by the same rules, so cannot roll it back.

**G14 fault matrix.** Use persisted bucket bytes and each witness's independent accepted
(size, root) as the oracle; the caller retains a list of received acknowledgements.

| Interrupt or race | Required result after recovery |
|---|---|
| Death after admission, evidence or blob PUT (0–2) | The writer leaves no scope or label claim. Another authorized intent can use the same scope or version. |
| Death after pending, any tile/bundle or either witness reply (3–5) | Another writer finishes the winner byte-for-byte with no original request, including equal-size 409 resubmission. |
| Death immediately before/after checkpoint CAS or after commit before reply (6) | Zero or one committed operation, exactly one after retry, one consistent history containing every acknowledged operation. |
| Lose response on each conditional PUT with the write applied and with it absent | Readback distinguishes the outcomes or leaves the caller unacknowledged. |
| Two writers at one parent, one resuming a full publish late; concurrent heartbeat | No overwrite, duplicate leaf or stale acknowledgement. Both nonconflicting requests can finish. |
| 100 contenders with distinct roots for one label; concurrent enrollment/rebind | Exactly one committed root for the label and one valid scope history. A removed grant cannot win at a later release parent. |
| Terminal takedown versus delayed frame PUT; interruption before cleanup | The committed denial and deletion marker survive retries. A fresh fetch gets the logged reason. |
| Crash after terminal status commit, before CDN purge | The edge can still hold the frame. Reconciliation withdraws it and purges its URL before the takedown completes. |
| CDN refuses the purge or its reply is lost | Cleanup remains incomplete. Reconciliation repeats the purge until the CDN confirms removal. A fresh edge fetch then returns HTTP 410. |
| No CDN configured | Frame responses omit `Cloudflare-CDN-Cache-Control`. Cleanup completes at the origin. |

The origin serves content frames only for roots in committed release metadata. A takedown
first commits its terminal status. From that commit the origin serves the logged
removal reason (HTTP 410) for the frame. Cleanup then withdraws the stored frame and, when
[`host.registry.purge`](../operator-settings.md#host-registry-purge) is set, purges the frame's
public URL `<origin>/c/<root>.zst` at the CDN. No other public URL serves the removed bytes:
the origin refuses a frame request that carries a query, so the frame has one cache key.
The takedown is complete only when the CDN confirms the purge. A repeat of the committed
submission also waits for confirmed eviction before returning the original receipt.
Reconciliation retries outstanding cleanup on its own timer, independent of the log
heartbeat. The committed status log restores the outstanding work on restart.
To prevent a delayed step-2 PUT resurrecting a deleted key, replace its frame by a
permanent zero-byte deletion marker using its strong ETag (or create the marker if absent).
The marker is private, never served as a package and never erased by an uploader. Delete
older object versions if the bucket uses versioning. Static serving must enforce the denial even during cleanup.
Fresh verified fetches consult status on a miss; an already cached locked build uses its
verified C offline. Retirement alone does not remove the frame.

## 5. Client selection and transport

Trust configuration belongs to the invoking user's `hirsel/config.hcfg` under XDG_CONFIG_HOME
(default `~/.config`). Each `Route` in `user_v1.Config.routes` has `prefix`, `url`,
`release_key`, `status_key`, `legal_key` and `quorum`. Use `Preview` for quorum 0 or
`Witnessed(first: ..., second: ...)` for two independent pinned C2SP note-verifier keys.
Prefix is `Global`, `HostPrefix(HOST)` or `Tenant(host: HOST, tenant: TENANT)`. Match complete
components of the canonical name and use the longest match.
Reject duplicate prefixes, malformed trust or contradictory trust for the same origin.
The toolchain ships a built-in `Global` route: the public origin with the release, status and
legal keys of its deployed discovery document and that document's quorum, `Preview` until
witnessed selection is activated. User routes still win by longest prefix, and a user `Global`
row replaces the built-in one.
A manifest, remote index, redirect or fetched dependency cannot supply trust or reroute
a scope. Never fall back from a failing private route to the public one. Key caches and
verified checkpoints by origin, log and trust policy. Changing a URL for a pinned manifest
source requires an explicit source change; preview state cannot seed witnessed acceptance.

`hirsel publish [DIR] [--workspace]` captures and checks the member
([CLI](cli.md#registry-publication-and-routing)).
Each released member's description comes from its own manifest, or is empty when the
manifest declares none; no command-line text replaces it.
The client reads the scope's current generation before signing: at a verified release-log
checkpoint, the newest `scope-bind` or `scope-rebind` entry for the scope. `scope-bind`
starts generation 1; after a rebind the current generation is its `old_generation` plus one.
The client checks all selected scopes at fresh verified checkpoints before discovering
signers or submitting a release. A scope with no bind is unclaimed: the client refuses to
publish until it is explicitly enrolled. `hirsel registry enroll` signs an `enroll` intent at
generation zero with the complete initial grant set. `hirsel publish` sends `publish-v4` at
the verified positive generation, with enrollment null. Historical combined genesis
entries remain verifiable under the same wire rules. For every tested non-toolchain child,
check its C and match its identity, full version and root to a release proved at the receiving
log's accepted checkpoint. A child must route to that origin under the same trust policy.
An earlier workspace submission counts only after verified readback; a dry run lists it as
planned, not as a release locator. Encode floors only for eligible stable registry or workspace
bindings. Local exact pins and prereleases remain exact. Send active registry roots, tested
floor roots, and confirmed earlier workspace jobs as release hints. Send other exact children
as verified frames. The publisher builds the C bytes before computing P, compressing and
obtaining root-bound authorization. Neither the content nor the hints carry acquisition
paths or URLs. A single publish cannot upload under another scope's release label.

Every command that changes a grant set builds the complete next grant set from the current
one, at the generation it derived from the verified release log, and signs a `scope-rebind`
with an owner of that generation. The client verifies the matching rebind entry in the
release log before reporting success.

The write endpoint is
`POST /v1/submit` over TLS. The body is a four-byte big-endian metadata length, canonical
JSON metadata `[intent,subject,proof,frame_roots,child_releases]`, then for each listed root a four-byte
big-endian frame length and one frame. Metadata is at most 1 MiB. `subject` is the signer's
subject, and `proof` is the compact JWS for an `oidc` subject or the base64 key proof (§1). Check the head first, then distinct tested child roots in
byte order. Each child release hint is `[identity,version,root,release_index]` in root order.
The registry routes by identity and verifies inclusion itself; the authenticated rows and
any missing logged frames become §2 inputs. Reject missing, duplicate or unrelated entries.
The worker checks that all floors have history. Non-publish actions have two empty lists. For advise, the canonical OSV
sidecar follows the metadata as a u32-length-prefixed value (at most 1 MiB). A publish whose
`docs` is non-null is followed, after its frames, by exactly one u32-length-prefixed docs
payload of at most 64 KiB. The registry refuses a payload over the cap, one whose docs
digest differs from the signed `docs`, one that documents another root, a non-UTF-8 or
non-canonical one, and a trailer that `docs` does not announce. Other actions
accept no trailer. Success returns `[checkpoint_origin,leaf_index,first_head_size,root]`
using a committed head, with null root for a rebind. An authenticated repeat returns the
same locator. Use 403 for authority, 409 for label, generation or predecessor conflicts,
422 for invalid input, 413 for size caps, 429 for quotas (§1) and 503 for a temporarily
unavailable service or uncertain outcome. A 503 body is `["busy"]` for the submission
queue, `["rate-limited"]` for a genesis host in backoff, or `["unavailable"]` for other
transient failures. A 403, 409 or 422 body is `[code,message]` with a
UTF-8 message and one of these codes: 403 `authority` (no grant, or a proof that does not
verify), `role`, `token-reused`, `enrollment-refused` or `denied`; 409 `label-conflict`
(including publishing a taken-down root), `stale-generation` (including a scope already bound
under another enrollment) or `predecessor` (including a status change after a
terminal takedown); 422 `invalid`, `no-owner`, `owner-must-be-key` or
`check-failed` (a §2 `Rejected` or `Unsupported`).
For `invalid`, the message names the field or invariant that failed. For an
unpublished dependency it names the package identity, expected root and registry
origin when the release hint or frame identifies the package. A root mismatch
reports the expected and published or computed roots. For `check-failed`, the
message identifies missing closure input, missing floor history or a floor
version mismatch when the compiler supplies that detail. Diagnostic values come
from validated public package metadata. Proofs, credentials and raw worker
diagnostics stay private. Clients display the message and use the code for
programmatic handling.

The writer reports process-local authorization refusal totals on stderr for
`POST /v1/submit`. The only labels are the normalized route and the typed
refusal class. The writer keeps only numeric totals in memory and includes
refusals at admission and commit. It emits changed totals at most once per
minute.

Every 413 from the writer is `["too-large",limit,decimal_value]`. `limit` names the setting
that refused the submission, such as `host.registry.max_body`, `host.registry.upload.*` or
`host.registry.check.*`, or a fixed protocol bound: `registry.submit.metadata_bytes` and
`registry.submit.osv_bytes` (1 MiB each), or `registry.log.entry_bytes` (65535). A check
worker's `Limit(Cpu)`, `Limit(Memory)`, `Limit(Output)` and `Limit(Input)` name
`host.registry.check.cpu_seconds`, `memory_bytes`, `output_bytes` and `history_bytes`. These are
per-submission caps. The publishing CLI reports the limit, its value and the submission's encoded
byte length. A 413 with any other body comes from a layer in front of the writer, such as an
edge body cap. The CLI reports it as a size refusal with the byte length and the first 200 bytes
of that body. `Limit(Wall)` returns 503 with `["unavailable"]` because host contention
can exhaust the wall budget. A §2 `Internal` refusal returns 500 with `["internal"]` and
writes nothing. An unsatisfied minimum returns 422 with `["min-hirsel",required,registry_version]`
and writes nothing.
With a workspace, preflight the entire requested member graph for cycles, unpublishable names
and routing. Publish dependency-first, breaking ties by canonical identity. Use the committed
child root and version when packing its parent. Obtain separate authorization per root and
origin. Stop at the first refusal and identify committed members, failed member and unattempted
members. Rerunning confirms existing matching releases before continuing. There is no
workspace-wide commit across labels or registries. `hirsel build --emit recipe --code-store DIR` still emits an executable
release recipe, a v7 recipe with its declared exports ([launch](launch.md#release-recipe-and-host-assembly)).
A registry release carries package root P and no recipe: it names no `Serve` or `Replay`
export and authorizes invoking none, and the Card's per-export facts describe a library's
`pub` interface, not recipe exports.

Named add accepts `HOST[/TENANT]/NAME`, optionally followed by `@MAJOR` or `@VERSION`.
An unqualified new name takes the highest eligible stable version. Update of an existing
identity stays within its major and the [resolution floors and 0.minor rules](packages.md#5-resolution). Explicit local directory paths
use `./` or `../` when they resemble a scoped name. For every involved registry obtain
accepted release/status heads, verify release inclusion, replay all status events, filter
retired/taken-down roots and apply floors, exact pins, compatibility, the minimum Hirsel bound
([packages MIN-7](packages.md#minimum-hirsel)) and the
[dependency authority ceilings](packages.md#11-dependency-authority).
The client reads each candidate's minimum from its release row, verified by inclusion. A
fetched `C` whose minimum differs from its row refuses as `fetch mismatch`. A locked build
performs no selection and refuses an unsatisfied minimum from `C` alone.
Report advisories with OSV IDs. Audit checks the effective graph and reports current statuses
and advisories for affected roots, exiting nonzero on a retired, taken-down or affected
unwithdrawn advisory pin (exit 2). An offline audit can use an already complete, fresh verified replay
or must refuse before opening a socket. A locked build never performs named selection.

Automatic selection requires verified age at least [`host.registry.min_age_s`](../launch-settings.md#host-registry-min-age-s). For age evidence verify the
release was included in its first committed covering batch and the historical signed head
extends to the accepted one. The stored first head is log-signed and bears its original
quorum; validate its signatures at publication, without applying today's freshness
test to that historical envelope. Use the later of leaf time and the two original witness
times. A monitor compares leaf time with first witnessed inclusion. A later valid covering
head provides a conservative upper bound on publication time. Preview uses the log time and
labels it as unwitnessed. Only a fully specified SemVer bypasses age; it still verifies
inclusion, status, graph, compiler check and authority. Prereleases require an exact version.
A retired pin with no eligible replacement makes plain update fail before any write. If the
sole otherwise eligible fix is young, print its exact upgrade command, e.g.:

```text
json 1.4.0 is retired (security: incorrect input validation).
json 1.4.1 was published 2 h ago, inside the 72 h wait.
To take it now: hirsel update json@1.4.1
```

Build/fetch of registry roots uses one `GET /c/<64hex>.zst` per missing root. Use the
Phase 0 pooled HTTP/1.1 agent with [`host.registry.fetch_workers`](../launch-settings.md#host-registry-fetch-workers) and the per-read timeout [`host.registry.worker_silence`](../launch-settings.md#host-registry-worker-silence), incremental bounded Zstd, framed
streaming root hash and sharded `xx/<62hex>` store. Verify root, identity and canonical C
before installing. Walk actual selected children. An unlogged exact child's bytes can be
served by its registry carrier without conferring release history on it. Offline uses the
existing request-scoped transport permission, including resident requests. Reuse immutable
tiles, authenticated replay prefixes, unchanged frames and undamaged local entries. The G3
target is a cold 30-package fetch in ≤1.0 s and ≤2.2 MB transferred. G4 is a one-package
update in ≤300 ms and ≤100 KB. Both use 50 ms RTT and 50 Mbit/s, with verification enabled.
