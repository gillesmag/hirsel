# Package registry

Phase 1 specifies online publication and named selection. The registry service, admission
policy, log writer and bucket protocol are Hirsel programs. The Rust toolchain checks library
content in a PACK-3 worker. A client needs only HTTPS GET on the static plane to verify a
release. The public origin is `https://pkg.hirsel.ai`. An installation can serve its own
origin with its own trust configuration. These are build contracts for Phase 1.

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
literal JSON null. A registry origin is an HTTPS origin with lowercase DNS host, no userinfo,
path, query or fragment and the default port omitted. Protocol paths below start at that origin.

A scope has an immutable spelling and an initial nonempty set of subjects. Each subject can
authorize an operation. Its wire value is one of:

| Subject | Fields and equality |
|---|---|
| workload | `["oidc",issuer,id,workflow_ref]`, pinned HTTPS issuer, tagged positive decimal `owner/ID` or `repo/ID`, and exact workflow selector |
| signing key | `["ed25519",key]`, the 32 public key bytes |

The issuer profile specifies which signed claims supply the **numeric** identifier and workflow
selector. For GitHub Actions, use `repository_owner_id` or `repository_id` respectively.
Match the token's `workflow_ref` against its signed `repository` prefix and use
`<repository_id>/<workflow path>@<full git ref>` as the selector. Thus an owner login change
preserves the selector, and another repository of the same owner cannot supply it. A reusable
workflow claim alone cannot identify the calling repository. Unknown issuers or claim profiles
refuse. For example, a workflow at
`acme/build/.github/workflows/publish.yml@refs/heads/main` in repository 123 keeps selector
`123/.github/workflows/publish.yml@refs/heads/main` after an org rename. A different forge
can be enrolled by an authorized rebind.

**Enrollment.** Read the folded release log and the first-bind reservation at `s/<scope>`.
For an unclaimed forge tenant, require the signed current owner login to match TENANT and the
workflow to be explicitly authorized by the organization for *scope enrollment*. The forge
profile must verify that delegation. The GitHub organization profile reads the public
organization record directly from the pinned GitHub API, checks its login and numeric id
against the signed owner claims, and requires its owner-controlled description to contain
the complete standalone line `hirsel-enroll-v1=<digest>`. The digest commits to the canonical
enrollment array below. This lets the organization delegate just this subject set without
handing the registry an administrator credential. An ordinary repository job cannot supply
the organization's endorsement. Other forge profiles require equivalent administrator proof.
For a custom domain read `https://HOST/.well-known/hirsel-registry.json` over certificate-verified
HTTPS, no redirects, from a public address for the public service. Its value is
`["hirsel-enroll-v1",origin,scope,subjects]`. Compare all fields, require proof of
possession by one listed subject and bind exactly that set. A forge authorization names the
same fields and subjects. The first successful reservation fixes that enrollment. On `Exists`,
read it and use only its subjects until the first bind commits. Afterward use only the logged
generation. DNS control, a recycled login, or an unsigned replacement document cannot reset
it. No lost-key reset exists. A currently authorized subject signs a rebind of the same scope
from its current generation to the complete next set. The old set authorizes the change;
generation increases by one and releases keep their original spelling.

**Intent.** The bytes to authorize are
`["hirsel-intent-v1",origin,action,scope,generation,root,body]`. For a release, action is
`publish`, root is P, and the body is
`["publish-v2",identity,version,description,source_commit,enrollment,ceilings]`. The
description is the released package's own manifest `description`, or empty when it has none
([packages §2](packages.md#2-hirselhcfg)).
Enrollment is the initial subject set for first use, otherwise null. For `scope-rebind`,
root is null and body is the new subject set. For each status action, root is the affected P
and body is `[previous_event,payload]` as in §3. The generation is zero for enrollment, one
for the initial committed bind, and increases by one at each committed rebind. Metadata is
covered even when a retry uses another token.
For each checked non-toolchain binding, the publisher includes one
`[alias,[kind,...]]` row in `ceilings`. Sort aliases and grant kinds in byte order.
An omitted manifest allowance yields an empty kind list. Admission rejects unknown kinds,
duplicate or missing aliases, duplicate kinds and grants on toolchain bindings. These are
the publisher's declared allowances for the consumer. Build-time authority checks still apply.

An Ed25519 publisher signs these exact bytes. A workload requests a token with a single
audience equal to `origin + "/intent/" + action + "/" + (root or "-") + "/" + hex(SHA256(intent))`.
Use the actual compact JWS ASCII bytes for `token_sha256`.

Verify with the configured issuer's public JWKS over TLS and its pinned asymmetric algorithm
allowlist, using `std.jwt.jwks_public` and `verify_jwt_public`. Require an unambiguous key,
issuer, exact audience, unexpired exp, valid nbf when present, iat no later than admission,
and the signed subject claims. No key URL or algorithm supplied by the token selects the
trust policy. For keys, use `ed25519.verify`. First-use key publication still requires
enrollment. Persist the signed intent digest and public evidence. For OIDC the log commits
the token digest. Where the issuer's historical keys can be archived, accept the matching
compact token for a public evidence archive **only after expiry**, validated against its
historical keys and admission time. The publisher or a monitor can deposit it after expiry.
Distinguish missing archival evidence from independently reverified evidence. Never persist
a live bearer in a row, pending intent, diagnostic or log. Scope records hold public
identifiers and keys. There are zero publisher accounts, password hashes, reusable tokens or
credential tables. Service-owned bucket, log-signing and witness transport configuration is
outside publisher state.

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
CheckedLibrary = { root: digest, header: {identity: id, version: semver, charge: "charge-v1"},
                   bindings: [Binding], interface: InterfaceV1, authority: Card }
Binding = [alias, id, "toolchain"] | [alias, id, "exact", tested_root]
        | [alias, id, "floor", tested_root, bound_version]
Refusal = Rejected(text) | Unsupported(text) | Limit(Input|Cpu|Wall|Memory|Output)
        | Busy | Unavailable(text) | Internal(text)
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
canonical v3 decoder. Verify the exact tested closure under
[CAC-2](launch.md#content-addressed-publications), then perform the library front-end check
with the installed toolchain. For **each** floor compare the child's decoded identity,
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
Replay refuses a publish body without the version tag and ceilings.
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
The supervisor counts [`host.registry.check.history_bytes`](../operator-settings.md#host-registry-check-history-bytes) separately from package bytes. Worker confinement enforces [`host.registry.check.cpu_seconds`](../operator-settings.md#host-registry-check-cpu-seconds), [`host.registry.check.wall_ms`](../operator-settings.md#host-registry-check-wall-ms) and [`host.registry.check.memory_bytes`](../operator-settings.md#host-registry-check-memory-bytes). The supervisor bounds the result and diagnostic channels with [`host.registry.check.output_bytes`](../operator-settings.md#host-registry-check-output-bytes) and [`host.registry.check.diagnostics_bytes`](../operator-settings.md#host-registry-check-diagnostics-bytes).

An operator can pass the registry configuration file to a designated compiler with `hirsel run --settings FILE`. Grant settings also accept scoped `--set` assignments. The registry reads `settings.hcfg` from its configuration directory and refuses an explicit compiler limit that differs from its grant. Omitted compiler limits inherit the designation. The writer and discovery service accept their registry settings as program arguments, for example `--set host.registry.upload.frame_bytes=1048576`. An assignment that repeats a field in the settings file refuses startup.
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
SourceReadError] waits`. It decodes one expanded C v4 archive with the same decoder,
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
versions. Its `authority` filter requires a reached kind.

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

Before sending a successful content-bearing response, discovery verifies the current
signed status checkpoint against the prepared snapshot. If either its size or tree
hash differs, or verification fails, the response is temporarily unavailable. The
read-only command performs the same check. Content-bearing responses use
`Cache-Control: no-store`. A query that exhausts its read budget returns `query too broad`
as a request error. Snapshot and checkpoint unavailability remain temporary failures.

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
| Initial scope | `["scope-bind",scope,subjects,enrollment_digest,time,auth]` |
| Scope change | `["scope-rebind",scope,old_generation,subjects,time,auth]` |
| Release | `["release",identity,version,root,description,source_commit,time,generation,compiler_id,facts_digest,auth]` |
| Retirement | `["retire",root,previous_event,reason,message,time,auth]` |
| Reinstatement | `["reinstate",root,previous_event,message,time,auth]` |
| Advisory | `["advise",root,previous_event,osv_id,osv_digest,time,auth]` |
| Legal removal | `["takedown",root,previous_event,reason,message,time,auth]` |

The first three types belong only to the release log, the last four only to status. `time`
is registry admission time in UTC Unix seconds. `source_commit` is a full lowercase hex Git
object name (40 or 64 digits) or null for a non-Git source. Description, message and reason
are UTF-8 strings. Retirement reason is one of security, deprecated, invalid, renamed, other.
`compiler_id`, `facts_digest`, `enrollment_digest` and `osv_digest` are digests. Enrollment
evidence bytes are the canonical array `[profile,source,document]`: profile is "domain" or
the configured forge issuer, source is the authenticated enrollment URL, and document is the
verified enrollment value from §1.
`auth` is `[subject,intent_digest,token_sha256,signature]` with exactly the field of its
proof kind populated, the other null. Store canonical intent bytes and referenced public
evidence at `e/<digest>`, addressed by ordinary SHA-256. For a status action its intent
payload is the row's fields between previous_event and time, in order, as an array. Its
generation selects the subject set in the release log. Takedown uses a separately configured
registry legal operator key (the route pins its public key as `legal-key`), generation zero. All other status events require scope authority for
the committed release. There is no status for a nonexistent root.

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
types and serve these resources without redirects. A full tile can supply the prefix
of a historical partial. Release checkpoints, historical heads and version hints use
[`host.registry.checkpoint_cache_s`](../operator-settings.md#host-registry-checkpoint-cache-s)
with revalidation. Status checkpoints are not cacheable. Tiles, entry bundles and
content-addressed evidence use [`host.registry.cache_immutable_s`](../operator-settings.md#host-registry-cache-immutable-s).
The origin checks takedown status on every frame read. Frames carry `public, max-age=0,
must-revalidate, s-maxage=` [`host.registry.cache_immutable_s`](../operator-settings.md#host-registry-cache-immutable-s):
shared caches may hold a frame that long, and the takedown purge bounds it; downstream caches
revalidate every request. With [`host.registry.purge`](../operator-settings.md#host-registry-purge)
unset, the origin omits `s-maxage`. Verified use requires the complete status suffix described
below. Requests carrying Authorization, POST responses and errors are not cacheable.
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
one log. Search, listings, label reservations, and the existence of a blob or a cosignature
are insufficient to acknowledge it.

| Bucket key | Contents and writer |
|---|---|
| `s/<scope>` | Immutable reservation containing the exact initial scope-bind entry bytes. A rebind appends to the release log; lookup folds from this initial set. |
| `l/<identity>/<version>` | Immutable reservation, lowercase hex P followed by the lowercase hex SHA-256 of the intent, without a separator or newline. A committed release leaf must match it. |
| `c/<P>.zst` | One package frame, indexed by its uncompressed library root. Fresh retrieval of taken-down content is disabled. |
| `e/<digest>` | Immutable public evidence or compiler facts. Expired tokens here are raw compact JWS, other evidence has the canonical encoding in §§1–3. |
| `log/pending/<N>`, `status/pending/<N>` | Private, immutable winning proposal at parent size N (ungrouped decimal). |
| `log/tile/…`, `status/tile/…` | Immutable C2SP hash tiles and entry bundles. |
| `log/checkpoint`, `status/checkpoint` | Current signed checkpoint, including required cosignatures. Initialize a signed empty head by conditional creation. |
| `log/heads/<size>`, `status/heads/<size>` | First quorum envelope for a batch ending at size, immutable. It becomes a publication-time receipt only after inclusion in the committed history. |

At the origin, expose the two C2SP prefixes, content and public evidence. Keep reservations
and pending private. The derived static version hint at `/versions/<name>` is a canonical list
of `[version,release_index,first_head_size]` rows. It may be rebuilt by scanning the release
log; lag may delay discovery. A publisher receipt supplies the same locator immediately.
Clients check hints against the logs. The history is sufficient to regenerate every hint.

The origin reserves `/`, `/search`, `/p/` and `/assets/` for a human-readable view of the
registry. These paths carry no protocol meaning, and clients must not depend on them.

0. **Admit before any write.** Verify the precise intent and current scope authority,
   capture the parent and authenticated child history, check the Zstd and C limits and P,
   and run §2. Check that header identity and version equal the requested label. Check all row
   sizes, authorized subject, generation, label conflicts and state transition before
   accepting any durable reservation. A refused admission writes nothing. Freeze the entry
   bytes, timestamp and public evidence. For a status change first read the status parent, then authenticate against the
   committed release and scope generation read during this admission. Retain that status
   parent through step 3 or restart admission. A rebind overlapping
   an already admitted status operation can follow that authorization read; a later request
   must use the new generation. A retry at a different status parent needs fresh admission.
1. **Reserve.** For first use, store the public evidence referenced by the initial bind, then
   conditionally create the scope reservation *before* the label. This lets another writer
   finish the reserved bind even if its creator never uploads a frame.
   A losing enrollment re-reads the reservation and refuses a different set. For publication
   `store_no_clobber(l/<identity>/<version>,P || intent_digest)`; on `Exists` fetch and compare. A difference in either field
   is a permanent label conflict. Identical fields permit authenticated retry. If already committed,
   return its original inclusion receipt. An existing reservation alone never reports
   success. To return
   an original receipt on an idempotent retry, look up and verify inclusion before any blob
   PUT. A status change or rebind needs no new label. Never mutate the initial reservation
   to implement a rebind.
2. **Store input.** With `store_no_clobber` install the verified frame(s) and public evidence
   required for this batch. On `Exists` verify the expanded root and frame limits (two valid
   compressions may differ); for a digest-addressed sidecar verify its bytes. Before step 3,
   a dead writer may leave only private reservations, unreferenced content or hints with no
   valid proof. The same-root publisher can resume with its inputs. No log slot is held and
   unrelated releases can proceed. No helper is required to invent missing upload bytes.
3. **Choose the next leaves.** Read the signed parent and strong ETag together from the
   destination log. Against that exact committed state recheck uniqueness, scope generation,
   status predecessor and admission validity. A first publish batches the saved scope-bind
   then release, in that order, in **one** CAS. If another authorized first publisher has the
   same reservation, it can commit that initial bind with its own release. Later operations
   cite the resulting generation. The proposal at `pending/<N>` has bytes
   `["hirsel-pending-v1",checkpoint_origin,N,parent_tree_hash,[base64(E),…]]`,
   where the hash is hex and the last list is nonempty. Every required input is durable
   before `store_no_clobber` chooses this slot. On `Exists` read the winner. If its
   (origin,N,hash) still equals the current parent, **finish those exact bytes** at steps
   4–6, even on behalf of another request. No re-encoding, clock reading, renewed bearer
   or lease is needed to help. If the parent has advanced, check whether one's operation
   is already included. Otherwise re-admit it at the new parent. A stale writer cannot reuse
   its earlier authorization decision at the next slot.
4. **Materialize.** From the committed prefix and the saved batch derive the unique new
   entry bundle(s), partial/full hash tiles and checkpoint text. Write each new immutable
   object with `store_no_clobber`; on `Exists` verify byte equality. A mismatch is a hard
   integrity failure. No mutable tile can point a client at another successor.
5. **Witness.** Sign the candidate checkpoint text with the log's deterministic Ed25519
   signature. Submit to each configured witness with its last known size and consistency
   proof. Verify every returned cosignature. On a protocol `409 text/x.tlog.size`, parse the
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
A heartbeat races on the current checkpoint's ETag by the same rules, so cannot roll it back.

**G14 fault matrix.** Use persisted bucket bytes and each witness's independent accepted
(size, root) as the oracle; the caller retains a list of received acknowledgements.

| Interrupt or race | Required result after recovery |
|---|---|
| Death after admission, either reservation or blob PUT (0–2) | No premature acknowledgement. Other labels can commit; authenticated retry completes the reserved root. |
| Death after pending, any tile/bundle or either witness reply (3–5) | Another writer finishes the winner byte-for-byte with no original request, including equal-size 409 resubmission. |
| Death immediately before/after checkpoint CAS or after commit before reply (6) | Zero or one committed operation, exactly one after retry, one consistent history containing every acknowledged operation. |
| Lose response on each conditional PUT with the write applied and with it absent | Readback distinguishes the outcomes or leaves the caller unacknowledged. |
| Two writers at one parent, one resuming a full publish late; concurrent heartbeat | No overwrite, duplicate leaf or stale acknowledgement. Both nonconflicting requests can finish. |
| 100 contenders with distinct roots for one label; concurrent enrollment/rebind | Exactly one winning root and immutable label, one valid scope history. A removed subject cannot win at a later release parent. |
| Terminal takedown versus delayed frame PUT; interruption before cleanup | The committed denial and deletion marker survive retries. A fresh fetch gets the logged reason. |
| Crash after terminal status commit, before CDN purge | The edge can still hold the frame. Reconciliation withdraws it and purges its URL before the takedown completes. |
| CDN refuses the purge or its reply is lost | Cleanup remains incomplete. Reconciliation repeats the purge until the CDN confirms removal. A fresh edge fetch then returns HTTP 410. |
| No CDN configured | Frame responses omit `s-maxage`. Cleanup completes at the origin. |

A takedown first commits its terminal status. From that commit the origin serves the logged
removal reason (HTTP 410) for the frame. Cleanup then withdraws the stored frame and, when
[`host.registry.purge`](../operator-settings.md#host-registry-purge) is set, purges the frame's
public URL `<origin>/c/<root>.zst` at the CDN. No other public URL serves the removed bytes:
the origin refuses a frame request that carries a query, so the frame has one cache key.
The takedown is complete only when the CDN confirms the purge. Reconciliation repeats cleanup
from committed status after a crash or a failed or unconfirmed purge, until it completes.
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
The public preview requires a configured route and pinned log keys. The built-in global
default is the public origin with shipped pins once witnessed selection is activated.
A manifest, remote index, redirect or fetched dependency cannot supply trust or reroute
a scope. Never fall back from a failing private route to the public one. Key caches and
verified checkpoints by origin, log and trust policy. Changing a URL for a pinned manifest
source requires an explicit source change; preview state cannot seed witnessed acceptance.

`hirsel registry publish [--workspace]`<!-- doc-ref: planned --> captures and checks the member.
Each released member's description comes from its own manifest, or is empty when the
manifest declares none; no command-line text replaces it.
Unless `--enroll` supplies the initial subject set, the client reads the scope's current
generation before signing: at a verified release-log checkpoint, the newest `scope-bind`
or `scope-rebind` entry for the scope. `scope-bind` starts generation 1; after a rebind
the current generation is its `old_generation` plus one. `--generation N` is a must-match
pin; a mismatch refuses before signing and names both values. A scope with no bind in the
log refuses as not enrolled. `--enroll` uses generation zero, reads no log and refuses
`--generation`. For a registry-derived tested dependency, encode a floor only after checking
a stable child release's inclusion and matching its C. Prerelease and unlogged Git/URL/archive
dependencies use exact pins. The publisher builds those C bytes *before* computing P, compressing and
obtaining root-bound authorization. Deliver the head and the exact-pin unlogged closure
frames needed at the receiving registry; logged children are fetched or verified through
their own trusted routes. A single publish cannot upload under another scope's release label.

`hirsel registry rebind SCOPE --subjects FILE [--generation N]` selects the route
for the scope. The file holds the complete next subject array as canonical JSON bytes with
distinct entries in canonical byte order. The client derives the current generation from the
verified release log as for publish, and `--generation` is the same must-match pin. Use the
same key or OIDC signer options as publish. A current subject may authorize its own removal.
The client verifies the matching rebind entry in the release log and prints the receipt.

The write endpoint is
`POST /v1/submit` over TLS. The body is a four-byte big-endian metadata length, canonical
JSON metadata `[intent,subject,proof,frame_roots,child_releases]`, then for each listed root a four-byte
big-endian frame length and one frame. Metadata is at most 1 MiB. The proof is the compact
JWS or base64 Ed25519 signature. Check the head first, then distinct tested child roots in
byte order. Each child release hint is `[identity,version,root,release_index]` in root order.
The registry routes by identity and verifies inclusion itself; the authenticated rows and
any missing logged frames become §2 inputs. Reject missing, duplicate or unrelated entries.
The worker checks that all floors have history. Non-publish actions have two empty lists. For advise, the canonical OSV
sidecar follows the metadata as a u32-length-prefixed value (at most 1 MiB); other actions
accept no trailer. Success returns `[checkpoint_origin,leaf_index,first_head_size,root]`
using a committed head, with null root for a rebind. An authenticated repeat returns the
same locator. Use 403 for authority, 409 for label or predecessor conflicts, 422 for invalid
input, 413 for size caps and 503 for a temporarily unavailable service or uncertain outcome.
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
writes nothing.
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
retired/taken-down roots and apply floors, exact pins, compatibility and the
[dependency authority ceilings](packages.md#11-dependency-authority).
Report advisories with OSV IDs. Audit checks the effective graph and reports current statuses
and advisories for affected roots, exiting nonzero on a retired, taken-down or affected
unwithdrawn advisory pin (exit 2). A frozen audit can use an already complete, fresh verified replay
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
served by its registry carrier without conferring release history on it. Frozen uses the
existing request-scoped transport permission, including resident requests. Reuse immutable
tiles, authenticated replay prefixes, unchanged frames and undamaged local entries. The G3
target is a cold 30-package fetch in ≤1.0 s and ≤2.2 MB transferred. G4 is a one-package
update in ≤300 ms and ≤100 KB. Both use 50 ms RTT and 50 Mbit/s, with verification enabled.
