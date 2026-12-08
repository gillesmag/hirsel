# Signed release statements

An exact toolchain tag selects a host-independent signed record at
`https://hirsel.ai/releases/v2/tags/<tag>.json`. Its envelope is also available
at `/releases/v2/records/<digest>.json`. The tag can advance to an append-only
revision, and earlier envelopes remain available at their digest addresses. The
digest is SHA-256 of the original decoded payload bytes. Whitespace and JSON
member order affect that digest. Re-signing those bytes with an authorized
replacement key preserves it.

## Wire format

Each envelope is at most 131072 bytes of UTF-8 JSON. Bound the read before decoding. It is an object
with exactly the following required fields.

| Field | Value |
| --- | --- |
| `key_id` | SHA-256 of the 32 raw Ed25519 public-key bytes, written as 64 hexadecimal digits. |
| `payload` | Standard RFC 4648 base64 of the original UTF-8 JSON object bytes. |
| `signature` | Standard RFC 4648 base64 of the 64-byte Ed25519 signature. |

Base64 uses the standard alphabet, required padding, zero unused bits and no whitespace. SHA-256
writers use lowercase. Readers accept either case. Every object in this format requires all listed
fields and refuses unknown and duplicate fields, trailing non-whitespace, positional arrays in
place of objects, wrong types, malformed encodings and unsupported schema versions. All integer
fields are unsigned 64-bit JSON integers except the schema discriminator, which is 3 for
canary and pre records and 2 for all other statements.
Numbers representing instants count seconds since 1970-01-01T00:00:00Z.

The signed message is the ASCII domain below, one zero byte, then the decoded payload bytes.
Verify the signature before interpreting payload fields.

| Payload | Domain before the zero byte |
| --- | --- |
| Record | `hirsel.release.record.v2` |
| Pointer | `hirsel.release.pointer.v2` |
| Key authorization | `hirsel.release.keys.v2` |
| Docs manifest | `hirsel.docs.manifest.v1` |

## Records

| Field | Value |
| --- | --- |
| `schema`, `tag`, `commit` | Schema version, canonical `v` plus exact SemVer, and the full 40-digit lowercase Git commit ID. |
| `class`, `published_at` | The class the tag determines, and a positive publication instant. |
| `sums_sha256` | SHA-256 of the complete published `SHA256SUMS` bytes. |
| `hosts` | Nonempty array of host objects. Each host triple occurs once. |

The tag alone determines the class. A record whose `class` differs from its tag's class is refused.

| Class | Tag | Built by |
| --- | --- | --- |
| `stable` | No prerelease identifiers. | The Release workflow, from a Git tag. |
| `pre` | Prerelease identifiers that do not start with `canary` or `nightly`. | The signing host uses Kiln and builds the exact Git tag. |
| `canary` | `v<core>-canary.<instant>.g<commit7>` | The signing host, from a commit on main. |
| `nightly` | `v<core>-nightly.<instant>.g<commit7>` | The Nightly workflow, from a commit on main. |

New release records use schema 3 and attest the release identity and
artifact digests. Qualification outcomes and dated waivers belong to the
separate CI or GitHub qualification receipt. The record rejects additional
fields. A rolling record contains exactly one `x86_64-unknown-linux-gnu`
host and one `aarch64-unknown-linux-gnu` host. Each binds its installation
worker and launcher. Schema 2 predecessor envelopes remain readable at their
original addresses and retain their original digests.

No two distinct release tags have the same `MAJOR.MINOR.PATCH`. `sign-release`
and `catalog stage` enforce this rule against the trusted tag history. A package's
[minimum Hirsel](packages.md#minimum-hirsel) compares cores, so the core names one tagged
release.

`canary` and `nightly` are the rolling classes. `stable` and `pre` are the tagged classes. A rolling
tag has exactly three prerelease identifiers and no build metadata. `<instant>` is the 14 decimal
digits `YYYYMMDDHHMMSS` of `published_at` in UTC, and `<commit7>` is the first seven digits of
`commit`. A record that disagrees with either is refused, and so is any other tag whose first
prerelease identifier is `canary` or `nightly`. For a rolling record, `published_at` is the
instant the builder fixed the tag before building, because the tag is compiled into the
toolchain. A rolling tag is not a Git tag. A nightly takes the next patch after the newest
release tag reachable from the commit. A canary follows the rule in
[Publish rolling releases](#publish-rolling-releases).

A record has one commit for all its hosts. Canary, Nightly and the initial
tagged release contain both Linux hosts. A tagged release can add the macOS
host after its separate qualification. The new signed record retains its tag,
class, commit, publication instant and all existing host records byte for byte
at the field level. Its checksum digest binds the Linux inventory followed
by the macOS inventory. An append creates a new digest-addressed record and
advances the tag alias with a conditional write. Every existing digest still
resolves to its original envelope. Pointer renewals for the revised tag
advance their existing sequence.

A host has `host`, `name`, `size`, `sha256`, `targets` and `assets`. The archive basename is exactly
`hirsel-<tag>-<host>.tar.gz`. The positive size and SHA-256 describe its compressed bytes. A triple
has at least three hyphen-separated nonempty components containing lowercase ASCII letters,
digits or underscores. The unique target triples include the host and describe the runtime
registrations in this archive. An absent requested host or target cannot be supplied by a
different release.

The archive digest also authenticates `hirsel-host.json`. Its version 1 inventory names the
host triple, the Linux shared-library floor or null, and sorted file paths by role.
The version selects the minimum role memberships, their file kinds and the host ABI.
A v1 inventory may add regular files to roles other than serving pack. Its assembly
may name a different version of the host LLVM library and its own registered host resources.
A standalone certificate host needs no certificate packages. A v1 archive that carries
any of the bundled certificate packages lists the full set under the certificates role.
The roles cover the platform and catalog, ingress, the serving pack host, certificates, Fleet,
storage, and assembly. Assembly includes the compiler, linker and archive tools, the host
link recipe and its kit, the registered host runtime archives and the Exec helper. The serving
pack role contains only `libexec/hirsel/pack_host`, a dedicated executable. Its entry accepts
launcher orders on a private stream. Packed execution refuses Compiler, Exec, and Foreign
authority.

The GNU/Linux floor is glibc 2.28 with the system libraries `libc.so.6`, `libdl.so.2`,
`libgcc_s.so.1`, `libm.so.6`, `libpthread.so.0`, `librt.so.1`, `libstdc++.so.6` and
`libz.so.1`. The loader path is `/lib64/ld-linux-x86-64.so.2` on x86-64 and
`/lib/ld-linux-aarch64.so.1` on arm64. Qualification checks ELF dependencies and glibc
symbol versions against the floor. Before publishing a generation, the installer checks
the inventory and requires its files in the authenticated archive. Once installed, the
host reads those files from its versioned prefix and can start with an empty state directory
and no network downloads.

Each helper asset has exactly `role`, `name`, `host` and `sha256`. Its host equals the enclosing
host. A host can have at most one `worker` named `hirsel-install-<host>` and one `launcher`
named `hirsel-launcher-<host>`. An empty array describes a historical archive without helpers.
The installer and `hirsel upgrade` refuse a record that has no launcher for the host.
Check a helper's SHA-256 against its role and host before execution, including on a cache hit.

By default, construct asset URLs from the fixed HTTPS base of the record's class, the canonical tag, and
the bound basename, encoding each path segment. The base of a tagged record is
`https://github.com/hirsel-lang/hirsel/releases/download/`. The base of a rolling record is
`https://dl.hirsel.ai/assets/`. A rolling release publishes its host archives, their helpers
and `SHA256SUMS` there, and nothing else. Published transport bounds redirects and response
sizes, requires HTTPS throughout and withholds credentials from redirected origins.

The managed launcher accepts an operator-selected `HIRSEL_DOWNLOAD_BASE` for asset
bytes. The private install worker accepts an explicit `--asset-base`<!-- doc-ref: external --> with the same
syntax and precedence over the environment variable. Append the canonical tag and
bound basename to an HTTPS base and refuse all redirects. For a local
`file://` base, open the bound basename as a regular file beneath the pinned
physical directory. The mirror supplies no statements, grants, provenance, or
credentials. An explicit mirror failure ends the operation. The external
bootstrap script still requires an exact `HIRSEL_VERSION` when an install uses a mirror.

Stream-check both compressed size and digest before archive admission. Refuse any
disagreement with the requested tag, pinned payload digest, trusted tag history or expected
source commit. A frozen exact lookup takes cached authorization and envelope bytes plus the pin.
It performs no transport or channel lookup.

## Documentation sidecar manifest

A release prefix carries its offline documentation sidecar under `share/hirsel/docs/`:
`manifest.v1`, `index.zst`, and `sections/<id>.zst`. `manifest.v1` uses the same envelope
format as release statements with signing domain `hirsel.docs.manifest.v1` (followed by a
zero byte) and requires a `record` grant whose scope covers `tag`.

| Field | Value |
| --- | --- |
| `schema` | `1`. |
| `tag`, `commit` | Canonical release tag and full 40-digit lowercase Git commit ID. |
| `compiler_sha256` | SHA-256 of the stamped physical `hirsel` compiler executable in the same prefix. |
| `index` | Blob object `{ path, sha256, compressed_bytes, uncompressed_bytes }` at `index.zst`. |
| `sections` | Nonempty array (at most 32 entries) of `{ id, title, blob }` at `sections/<id>.zst`. |
| `max_entry_bytes`, `max_total_bytes` | Positive byte ceilings bounded by 16 MiB per blob and 64 MiB total uncompressed. |

Readers verify the envelope signature, `record` grant scope, schema bounds, `tag`, and
`compiler_sha256` against the running compiler before opening or decompressing any `.zst`
blob. A validly signed manifest whose `tag` or `compiler_sha256` disagrees with the running
compiler fails with `release_mismatch`; signature, trust, path-containment, size, digest,
symlink, or zstd errors fail with `integrity_failure`.

`hirsel-release sign-docs ROOT_PUB KEYS KEY_DER PAYLOAD` validates, signs, and self-verifies
a docs manifest payload. `hirsel-release verify-docs ROOT_PUB KEYS TAG COMPILER_SHA256 MANIFEST`
verifies `manifest.v1` against the release trust root and expected compiler identity.

## Pointers

The fields are `schema`, `sequence`, `valid_from`, `expires`, `selector`, `tag` and
`record_sha256`. The positive sequence must strictly exceed the previously accepted sequence
for this selector. First use starts at zero. Require `valid_from <= now < expires`, exact
agreement with the requested selector, and a separately verified record matching both tag and
digest. Refuse reuse of an equal sequence for a new observation. Commit its sequence durably
and atomically with the accepted decision, including a recheck under the writer lock.
Concurrent updates cannot lower the checkpoint.

| Selector | Eligible record |
| --- | --- |
| `stable` | Class `stable`. |
| `pre` | Class `pre`. |
| `latest` | Class `stable` or `pre`. |
| `major.minor` | Class `stable` in the same series, with canonical decimal components. |
| `canary` | Class `canary`. |
| `nightly` | Class `nightly`. |
| `commit:<full-id>` | Any class. The verified record must carry precisely that commit. |

Refuse any other selector. A channel or series selector never selects a rolling record, and
`canary` and `nightly` never select a tagged one. A pointer's expiry bounds a first-time
client's replay window. Its expiry has no effect on a pinned record.

`canary` and `nightly` select the newest qualified Linux build of main in their
respective classes. A client whose
host is absent from the selected record is refused. It is never given an older record or a
record of another class.

Several records can carry one commit. The producer points the commit selector at the first
that exists of `stable`, `pre`, `nightly` and `canary`, and a later pointer never moves down
that order. A commit selector therefore resolves to a rolling build until a tagged release
carries the commit. A reader that requires a tagged release selects its tag, a channel or a
series.

## Release authority

The offline release root is independent of package, witness and build-cache keys. Its raw public
key is in `tools/toolchain-dist/release-trust/root.pub`. Its SHA-256 fingerprint is
`d729020554d216a9dfe97c453f186219a44b92a70a1f55c1d982d44a95154a0f`. Replacing it requires
an authenticated launcher update or independent operator provisioning.

A root-signed key authorization contains `schema`, a positive `sequence`, and `keys`, an array
of grants. Each grant contains `public_key` (standard base64 of 32 raw bytes), `role` (either
`record` or `pointer`) and `scope`. A record scope is a canonical tag, a class name or `*`.
A class name covers every record of that class. A pointer scope is an exact selector,
`channel-and-series`, `commit` or `*`. The `channel-and-series` scope covers `stable`, `pre`,
`latest` and every canonical `major.minor` selector. The `commit` scope covers every
`commit:<full-id>` selector. The wildcard applies only to the granted role. A public key may
hold several grants, and a statement is authorized when any one of them covers it. Two grants
with the same key, role and scope and delegation to the root itself are invalid. A key ID,
role, scope or signature mismatch refuses the statement.

The root signer refuses a scope outside this grammar. A reader gives a scope it does not
recognize no authority and applies the other grants, so a later scope cannot stop an
installed reader from accepting the authorization that introduces it.

Rolling publication signs with the rolling key, which is separate from the operator-held
host signer. Its grants are the record scopes `canary` and `nightly` and the pointer scopes
`canary`, `nightly` and `commit`. It cannot sign a tagged record or a channel or series
pointer. It can point any commit selector at a rolling record, which is why a commit selector
does not imply a tagged release. The host signer holds the tagged authority and the `commit`
scope, and is used only by an operator.

Every accepted authorization replaces the entire prior grant list. Persist its sequence and
payload digest with the verified bytes. A downloaded update must have a strictly greater
sequence. Reopen a local checkpoint only on exact sequence and digest agreement. Publish the
next key in an overlapping grant list before using it. Remove a revoked key in the next
authorization. Re-sign retained payloads under a surviving grant before planned retirement.
An offline reader applies its last known authorization until it obtains an authenticated update.
A publisher retaining grants across updates preserves the validity of historical records.

The shared decoder, signer and verifier are in `hirsel-distribution::statements`. The catalog
producer invokes `hirsel-release inspect-record ROOT_PUB KEYS TAG RECORD` to obtain the
verified record and its original payload digest. Use `verify-record` with an expected digest
for a pinned lookup. Use `inspect-pointer` with the caller's pointer checkpoint to discover the
exact record address, then `verify-pointer` to verify the pointer's binding to the downloaded
record. Callers applying downloaded key updates use `Trust::update` and
persist the verified checkpoint. This keeps the bootstrap and release tooling independent of
the compiler and uses the same ring Ed25519 verifier as `hirsel-core-net`.

## Qualification

A prerelease allows zero waivers. On the exact tagged checkout, the signing host runs
the release gates, requires the main sentinel's finished test cycle at that commit to hold a
passing execution for every Linux test leaf of the whole universe (it does not run them again),
and runs the workspace law board to completion. A missing, skipped or failed result
blocks signing. The host then installs and smokes the sealed candidate on both Linux hosts.

Stable also allows zero waivers. It requires full PGO, reproducibility of the published
bytes, hosted provenance and independent validation. Run `tools/toolchain-dist/sign-release`
on the signing host after GitHub publishes and qualifies the tag and before catalog promotion.
Use the run ID from the tag's Release workflow and the path to the built `hirsel-release` binary.

```sh
tools/toolchain-dist/sign-release --tag "$tag" --run "$release_run_id" \
  --tool "$hirsel_release_binary" --key "$HOME/.config/hirsel/hirsel-release-signer.der" \
  --output "$tag.json"
```

Before anything is published, the Release workflow writes the record payload for the sealed
assets with `published_at` 1, signs it under a root made for that run, and each host installs
through the rendered `install.sh` and the launcher under that root
(`tools/toolchain-dist/candidate`). The qualification artifact carries that payload. The
production root never accepts it.

The command requires the exact-tag qualification artifact from the workflow attempt and both
successful host jobs. For a stable tag (no `-` suffix in its version) it also requires the
attempt's successful reproducibility job for each Linux host. Each job rebuilds the tag
in a fresh checkout from the published profiles and compares the bundle with that
host's published archive member by member (`tools/toolchain-dist/check-repro`). Validation fetches the source tag and
verifies the downloaded archive against the published checksum before rebuilding.
The host signs prereleases after local qualification. Hosted validation
checks the archive against the published inventory. The stable signer refuses unless the payload it is about to sign equals the qualified
payload in every field except `published_at`, and unless every host has a worker and a launcher. It downloads the published assets, checks them against GitHub's metadata
and the qualified checksums, and uses `gh attestation verify` for every asset with the expected
repository, release workflow, tag ref and source commit. It checks each archive's source identity
and compares its host payload inventory with the product declaration. Only then does it use the host-held signer to write the envelope
and print the payload digest. GitHub Actions publishes the assets, attestations and receipts.
The operator supplies the signed record to the catalog producer.

### Rolling qualification

A rolling record is signed by the rolling key on the signing host. The class states which
evidence the signer checked. Neither rolling class trains or applies PGO or BOLT profiles
or builds twice to compare the bytes.

The signing host attests a canary for one immutable commit of main. It checks the
licence texts and notices for the shipped files, builds both Linux archives from
that checkout and checks their embedded commit, version, runtime inventory and
glibc floor. For each host it installs the exact sealed candidate in a clean
container and runs a program with that installation. The signer compares the
candidate that passed both smokes with the inventory it will sign. For publication
it also compares the sizes and digests of the uploaded assets with that inventory.

Full law suites, compute size trends and platform matrices run asynchronously.
Their results are published separately from the signed canary record.

A `nightly` record is built by `.github/workflows/nightly.yml`, which builds both Linux hosts from
one commit of main, runs the installer and smoke jobs of the Release workflow on each, attests
every asset and uploads the inventory as workflow artifacts. The workflow holds no signing key
and no catalog credential. Its candidate record already carries the instant the tag binds.
`tools/toolchain-dist/sign-release nightly --run <run-id>` checks all of the following before
it signs; the run's artifacts stand in for a GitHub release.

1. The run is a scheduled or dispatched run of that workflow on main at the record's commit,
   and its plan job fixed the rolling tag.
2. Every host validation job of that attempt succeeded, and its qualification receipt names
   the tag, every host and the checksum inventory.
3. `gh attestation verify` accepts every asset for this repository, that workflow,
   `refs/heads/main` and the commit.
4. Each archive's source identity and runtime inventory, as for a tagged release.
5. Read-back of every uploaded asset against its size and SHA-256.

A failed qualification leaves the previous record selected. The host can still renew the
pointer to that record.

The trust directory retains the historical schema 2 record for `v0.4.2-pre`.
Readers verify and accept it under the original signature and exact pin.
The shared fixture corpus
under `crates/hirsel-distribution/src/statements/fixtures/` contains original envelope strings
and an independent table of expected outcomes. Test Ed25519 seeds are SHA-256 of the UTF-8
string `Hirsel v2 public fixture ` followed by the label `root`, `record`, `next`, `pointer`,
`other`, `limited` or `rolling`.

## Promote tagged releases

1. For each new `MAJOR.MINOR.PATCH`, create `release/<MAJOR.MINOR.PATCH>` at the selected commit on
   main and push the branch to origin. Land release fixes on that branch, then forward-port
   them to main. For a stable cut, run `tools/ci-dispatch release.yml "$tag" --push-tag`
   from a clean checkout of the pushed branch head. A prerelease cut runs
   `tools/toolchain-dist/cut pre "$tag" --commit "$head"` on the signing host instead, which
   pushes the tag through the same dispatcher only after the candidate qualifies. Use the
   same branch for prerelease and stable cuts with that version. Each pushed tag is final. If
   a cut needs fixes, land them on the release branch and choose the next unused version; a
   prerelease whose qualification fails pushed no tag, so its version stays unused. The
   dispatcher and Release plan refuse tags below the version in
   `docs/spec/package-minimum-base`.
2. A stable tag starts the hosted Release workflow, which runs the full Linux
   qualification and uses `_dist-pipeline.yml` to build and smoke both Linux
   bundles. A prerelease uses `tools/toolchain-dist/cut pre TAG --commit SHA --key KEY`
   on the signing host. Before any tag exists it runs the release gates and the full Linux
   tests and laws at SHA, builds both compilers on Kiln with the pinned glibc 2.28 sysroots
   and smokes both bundles. Only then does it push the annotated tag, before uploading,
   signing and promoting the qualified inventory. A prerelease
   red passes only with a ticketed `tools/ci/known-reds.toml` entry, and the release notes
   list each one; a stable release fails on any red. For a stable tag, wait for `validate / repro` to pass. `sign-release` requires the stable rebuild to match the
   published archive. Stable promotion rechecks the completed green Release workflow
   and its attested qualification receipt against the served Linux inventory.
3. For a stable tag, build `//:hirsel-distribution-bin-hirsel-release` and run
   `tools/toolchain-dist/sign-release` as shown above. Keep the key on that host and pass
   its path as `--key`. Keep the signed output for the next step.
4. On the signing host, make Python `botocore` available and provision the catalog's R2
   object credentials through `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`. Set
   `CLOUDFLARE_ACCOUNT_ID` and `HIRSEL_RELEASE_TOOL` to the account and verifier path.
   Stage the signed output with `tools/toolchain-dist/catalog stage "$tag" "$tag.json"`.
   The stage writes the exact tag and digest objects before any pointer can reference them.
5. Dispatch `release-validate.yml` with the tag and wait for both hosts. This installs the
   release under the production root through the published `install.sh` and launcher. Do not
   promote a tag whose run failed.
6. Run `tools/toolchain-dist/catalog promote "$tag" --key "$release_signing_key"`.
   Pass `--stable-run RUN`<!-- doc-ref: external --> for a stable cut.
   The producer checks the published hosts and both exact URLs, then signs the commit
   pointer and the affected series and channel pointers. It conditionally writes each
   object against the version read from the catalog origin. On a conflict, run `promote`
   again against the new state. Neither stage nor promote deploys the site.
7. Before expiry, run `tools/toolchain-dist/catalog renew tagged --key "$release_signing_key"`.
   Renewal keeps the selected records and increases the affected sequences. The default
   lifetime is 30 days; `--lifetime` and `--after` take seconds.

`tools/toolchain-dist/catalog publish-keys` publishes the verified root-signed authorization
at `/releases/v2/keys.json`; publish it before using its new grants, allowing the previous
object's cache lifetime to elapse. Readers verify it with the independently pinned root.
The `channels.json` object has `stable`, `latest` and `pre` entries. Each is a signed pointer
or JSON `null` if no eligible release has been promoted. Series use
`/releases/v2/series/<major.minor>.json`. The shared store serves keys, pointers and tags
with a 60-second TTL, and digest-addressed records as immutable. The site still serves
`/install.sh` and the v1 channel snapshot independently.

### Attach macOS to a tagged release

Dispatch `release-macos.yml` at the tag after the Linux release is signed.
The macOS qualification produces Darwin runtime archives at that commit.
The distribution build and installer smoke run on Apple Silicon. On the
signing host, run `sign-release attach-macos --tag TAG --run RUN --tool
TOOL --key KEY --output FILE`. It verifies the tag, workflow, full macOS test
result, attestations and original signed Linux inventory before adding the
macOS assets. The release includes a separate `install-macos.sh` bootstrap
and `SHA256SUMS-macos`. Stage the new envelope and promote it through the
same catalog commands used for the initial release.

## Publish rolling releases

Records, the `canary` and `nightly` pointers and every commit pointer are single objects in
the catalog store, served under `https://hirsel.ai/releases/v2/`. Publishing one replaces one
object and deploys nothing. The signing host uses `tools/toolchain-dist/catalog`: `upload TAG
DIRECTORY` uploads and verifies the rolling asset inventory before signing; `publish TAG
ENVELOPE --key KEY` publishes the signed record and its pointers. Use `renew canary` or
`renew nightly` with `--key KEY`, and `withdraw TAG` for unselected builds beyond retention.

| Path under `/releases/v2/` | Object |
| --- | --- |
| `tags/<tag>.json`, `records/<digest>.json` | A rolling record envelope, at both addresses. |
| `rolling/canary.json`, `rolling/nightly.json` | The pointer for that selector. |
| `commits/<full-commit>.json` | The pointer for `commit:<full-commit>`, for a record of any class. |

Each selector has one sequence, whichever key signs it. The producer reads the served
pointer, verifies it, and signs the next sequence. It writes the object only if the served
one is still the one it read. An absent object, including a withdrawn release, is an ordinary
absent release for the reader.

The signing host prepares a canary by its exact class, main commit and version.
The host can prepare new main ancestors in the background. A new head replaces
pending background work after the active build finishes. Explicit commit
requests retain their identity. The version core covers the package minimum
on that commit and the highest verified rolling channel. It advances at
least one patch beyond the highest verified tagged channel. Promotion
checks that the new canary sorts above the current signed prerelease.

An operator promotes a prepared candidate with `tools/toolchain-dist/cut`.
When selecting a ready canary, the controller considers unexpired candidates
in main's ancestry. A manual exact request refuses a different source.
The host uploads the assets, writes the record at both addresses, and advances
the commit pointer before the channel pointer. A reader that sees a pointer
can fetch everything it names. Promotion of a canary must advance or retain
the record's source ancestry. The controller measures the completion of both
public Linux installs against the original request and commit times.

Renew the `canary` pointer near expiry. Readers refuse expired rolling
pointers. To withdraw a canary past retention, delete the commit pointer,
then both record addresses, then the assets. The records the `canary` and
`nightly` pointers select remain available. A commit pointer to a rolling
record expires by withdrawal. A withdrawn rolling record is absent for an
exact pin.

Use the Nightly evidence checks above to publish a finished Nightly run. Retention, skip
thresholds and pointer lifetimes are operator settings. A tagged release is promoted
by the runbook above, and its commit
pointer is written to the catalog store by the host signer in that promotion.
