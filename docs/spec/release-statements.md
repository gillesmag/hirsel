# Signed release statements

An exact toolchain release has one host-independent record. The tag and content addresses under
`https://hirsel.ai/releases/v2/tags/<tag>.json` and `/releases/v2/records/<digest>.json` serve its
signed envelope. The digest is SHA-256 of the original decoded payload bytes. Whitespace and JSON
member order affect that digest. Re-signing those bytes with an authorized replacement key preserves it.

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
fields are unsigned 64-bit JSON integers except the schema discriminator, which is the integer 2.
Numbers representing instants count seconds since 1970-01-01T00:00:00Z.

The signed message is the ASCII domain below, one zero byte, then the decoded payload bytes.
Verify the signature before interpreting payload fields.

| Payload | Domain before the zero byte |
| --- | --- |
| Record | `hirsel.release.record.v2` |
| Pointer | `hirsel.release.pointer.v2` |
| Key authorization | `hirsel.release.keys.v2` |

## Records

| Field | Value |
| --- | --- |
| `schema`, `tag`, `commit` | Version 2, canonical `v` plus exact SemVer, and the full 40-digit lowercase Git commit ID. |
| `class`, `published_at` | `stable` for a tag without prerelease identifiers, otherwise `pre`. The publication instant is positive. |
| `sums_sha256` | SHA-256 of the complete published `SHA256SUMS` bytes. |
| `hosts` | Nonempty array of host objects. Each host triple occurs once. |

A host has `host`, `name`, `size`, `sha256`, `targets` and `assets`. The archive basename is exactly
`hirsel-<tag>-<host>.tar.gz`. The positive size and SHA-256 describe its compressed bytes. A triple
has at least three hyphen-separated nonempty components containing lowercase ASCII letters,
digits or underscores. The unique target triples include the host and describe the runtime
registrations in this archive. An absent requested host or target cannot be supplied by a
different release.

Each helper asset has exactly `role`, `name`, `host` and `sha256`. Its host equals the enclosing
host. A host can have at most one `worker` named `hirsel-install-<host>` and one `launcher`
named `hirsel-launcher-<host>`. An empty array describes a historical archive without helpers.
Check a helper's SHA-256 against its role and host before execution, including on a cache hit.

Construct asset URLs from the fixed HTTPS base `https://github.com/hirsel-lang/hirsel/releases/download/`,
the canonical tag, and the bound basename, encoding each path segment. A signed URL, path,
user information or alternate authority cannot override that origin. Transport must bound
redirects and response sizes, require HTTPS throughout and withhold credentials from redirected
origins. Stream-check both compressed size and digest before archive admission. Refuse any
disagreement with the requested tag, pinned payload digest, trusted tag history or expected
source commit. A frozen exact lookup takes cached authorization and envelope bytes plus the pin.
It performs no transport or channel lookup.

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
| `stable` | Stable release. |
| `pre` | Prerelease. |
| `latest` | Either release class. |
| `major.minor` | Stable tag in the same series, with canonical decimal components. |
| `commit:<full-id>` | The verified record must carry precisely that commit. |

Refuse any other selector. A pointer's expiry bounds a first-time client's replay window.
Its expiry has no effect on a pinned record.

## Release authority

The offline release root is independent of package, witness and build-cache keys. Its raw public
key is in `tools/toolchain-dist/release-trust/root.pub`. Its SHA-256 fingerprint is
`d729020554d216a9dfe97c453f186219a44b92a70a1f55c1d982d44a95154a0f`. Replacing it requires
an authenticated launcher update or independent operator provisioning.

A root-signed key authorization contains `schema`, a positive `sequence`, and `keys`, an array
of grants. Each grant contains `public_key` (standard base64 of 32 raw bytes), `role` (either
`record` or `pointer`) and `scope`. A record scope is a canonical tag or `*`. A pointer scope
is an exact selector, `channel-and-series`, or `*`. The `channel-and-series` scope covers
`stable`, `pre`, `latest` and every canonical `major.minor` selector. The wildcard applies
only to the granted role. A public key may have one grant per role. Duplicate grants for
the same key and role and delegation to the root itself are invalid. A key ID, role, scope or
signature mismatch refuses the statement.

Every accepted authorization replaces the entire prior grant list. Persist its sequence and
payload digest with the verified bytes. A downloaded update must have a strictly greater
sequence. Reopen a local checkpoint only on exact sequence and digest agreement. Publish the
next key in an overlapping grant list before using it. Remove a revoked key in the next
authorization. Re-sign retained payloads under a surviving grant before planned retirement.
An offline reader applies its last known authorization until it obtains an authenticated update.
A publisher retaining grants across updates preserves the validity of historical records.

The shared decoder, signer and verifier are in `hirsel-distribution::statements`. The site
producer invokes `hirsel-release inspect-record ROOT_PUB KEYS TAG RECORD` to obtain the
verified record and its original payload digest. Use `verify-record` with an expected digest
for a pinned lookup. Use `inspect-pointer` with the caller's pointer checkpoint to discover the
exact record address, then `verify-pointer` to verify the pointer's binding to the downloaded
record. Callers applying downloaded key updates use `Trust::update` and
persist the verified checkpoint. This keeps the bootstrap and release tooling independent of
the compiler and uses the same ring Ed25519 verifier as `hirsel-core-net`.

## Qualification

For every release cut starting with `v0.4.3-pre`, run `tools/toolchain-dist/sign-release` on
the signing host after GitHub publishes and qualifies the tag and before promoting the catalog.
Use the run ID from the tag's Release workflow and the path to the built `hirsel-release` binary.

```sh
tools/toolchain-dist/sign-release --tag "$tag" --run "$release_run_id" \
  --tool "$hirsel_release_binary" --key "$HOME/.config/hirsel/hirsel-release-signer.der" \
  --output "$tag.json"
```

The command requires the exact-tag qualification artifact from the workflow attempt and both
successful host jobs. It downloads the published assets, checks them against GitHub's metadata
and the qualified checksums, and uses `gh attestation verify` for every asset with the expected
repository, release workflow, tag ref and source commit. It checks each archive's source identity
and bundled runtime inventory. Only then does it use the host-held signer to write the envelope
and print the payload digest. GitHub Actions publishes the assets, attestations and receipts.
The operator supplies the signed record to the catalog producer.

The trust directory retains the authorization and signed record for `v0.4.2-pre`. The active
authorization retains the historical tag grant, so the catalog can verify that record directly.
The shared fixture corpus
under `crates/hirsel-distribution/src/statements/fixtures/` contains original envelope strings
and an independent table of expected outcomes. Test Ed25519 seeds are SHA-256 of the UTF-8
string `Hirsel v2 public fixture ` followed by the label `root`, `record`, `next`, `pointer`,
`other` or `limited`.

## Promote `v0.4.3-pre` and later releases

1. Run the Release workflow for the exact tag. Wait for the host validation jobs and for
   GitHub Releases to publish the complete asset inventory and its attestations.
2. On the signing host, build `//:hirsel-distribution-bin-hirsel-release` and run
   `tools/toolchain-dist/sign-release` as shown above. Keep the key on that host and pass
   its path as `--key`. Keep the signed output for the next step.
3. In a clean, current `hirsel-site` checkout, stage the signed output with
   `python3 tools/release_channels.py --tool "$hirsel_release_binary" stage "$tag" "$tag.json"`.
   Commit the staged envelope and push it to site main. Wait for the deploy to pass its
   HTTPS verification. The stage publishes the exact tag and digest URLs before the
   floating channels can reference them.
4. From current site main, run
   `python3 tools/release_channels.py --tool "$hirsel_release_binary" promote "$tag" --sign-release "$hirsel_repo/tools/toolchain-dist/sign-release" --key "$HOME/.config/hirsel/hirsel-release-signer.der"`.
   The pointer mode of `sign-release` uses the same verifier to sign the new snapshot. The producer checks the
   published host inventory and both exact URLs before writing the snapshot. Commit it,
   push it to site main and wait for the deploy to verify the response bytes and headers.
   After a conflicting promotion, start again from current site main. Apply fixes forward
   after publication so a deployment cannot restore a retired sequence.
5. Renew the snapshot before its signed expiry with the same command and
   `promote --renew` in place of `promote "$tag"`. Renewals retain the selected releases and increase the
   sequence. The site producer documents the current expiry interval.

The site publishes the root-signed authorization at `/releases/v2/keys.json`. Use the
independently pinned root when verifying it. The `channels.json` object has `stable`,
`latest` and `pre` entries. Each entry is either a signed pointer envelope or JSON
`null` if no eligible release has been promoted. Eligibility and the record binding come
from the signed pointer. Series use `/releases/v2/series/<major.minor>.json`.
Commit pointers use `/releases/v2/commits/<first-two-hex>/<full-commit>.json` and
require an explicit commit-capable pointer grant.
