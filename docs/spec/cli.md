# Command-line interface

Run `hirsel help` for the command catalog. Use `hirsel help <command>` for
the options accepted by a command.

## Machine output

A finite command that supports JSON writes exactly one newline-terminated
`Envelope<R>` to stdout, on success or refusal. The envelope has `v: 2`,
`command`, `contract`, `exit`, `exit_class`, `outcome`, `result`, `diagnostics`,
`error`, and `next`; `target` and `operation` are optional. `contract` is `read`,
`plan`, `submit`, `execute`, or `wait`. `exit` matches the process status.
Read command-specific data under `result`. `next` contains typed follow-up
commands with their arguments. `config export --json` and `sdk json` wrap their
exported data too. `fleet sim --placement` selects the same JSON output as
`--json`. A guest argument after `--` cannot select the renderer.

`error` is null on exit 0. On a nonzero exit it has `code`, `exit_class`,
`message`, `retry`, and an optional `field`. `code` belongs to the closed
`snake_case` `RefusalCode` set. Read [diagnostics](diagnostics.md#cli-diagnostics)
from the envelope's top-level `diagnostics`, not from `result`, `error`, or
stderr. Unknown commands and argument refusals use the same machine format.

`dev --json`, `logs --json`, `dev trace --json`, and `tail --json` write newline-delimited
`StreamRecord` objects instead. Each record has `v: 2`, `kind`, `subject`,
and `payload`, with optional `operation`, `cursor`, and `observed_at`. The
kinds are `snapshot`, `event`, `gap`, `refusal`, and `end`. A `refusal` carries
a self-contained `StreamRefusal`, including its own diagnostics, and need not
end a live session. An orderly finish writes exactly one final `end` whose
`payload` is the finite envelope, including the final exit status.

Use `hirsel <command> --help --json` to discover its default contract, format,
mode-changing options and `result.exit_codes` (plus `result.exit_forwarded`
when the command can forward another program's exit). Per-command help has
shared JSON Schema definitions under `result.$defs`; catalog help returns the
live `result.commands` and those definitions once under `result.defs`. The
references describe the Draft 2020-12 `cli-envelope.v2.json` contract. There
is no v1 reader for saved plans or receipts.

## Install a host

`sudo hirsel up [--state DIR] [--units DIR] [--ports HTTP[,HTTPS[,QUIC]]] [--fleet-listen IP:PORT] [--invitation FILE]`
installs and starts the system service. The defaults are `--state /var/lib/hirsel`,
`--units /etc/systemd/system` and `--ports 80,443,443`. Passing a single port
(for example `--ports 8080`) installs only the HTTP socket unit for deployments
behind a TLS-terminating load balancer or ingress. Passing `--fleet-listen IP:PORT`
installs a managed founder controller unit (`hirsel-fleet-control.service`) running
`hirsel fleet dev start` accepts `--store-share-bytes N`, `--handler-bytes N`
and `--max-connections N` for its loopback bucket. Each takes a positive integer.
The defaults are 64 MiB for the Store, 16 connections, and the smaller of the
body limit and 4 MiB plus 1 MiB per handler. The daemon accepts the same values
as `store_share_bytes`, `handler_bytes` and `max_connections` on its startup pipe.
Startup fails if the resulting task grants overflow or cannot be funded. A
running daemon is reused only when its profile matches.

`hirsel fleet control --state DIR --listen IP:PORT --founder` and starts
`hirsel host run` with `--external-controller` so `hirsel.service` waits on its
`fleet.sock`. An external founder with `--fleet-listen` requires the bucket coordinates and
sealed credentials in [Fleet founding](fleet.md#flt-3-control-place-fleet1-and-controller-takeover).
Passing `--invitation FILE` creates a mode-0600 pairing invitation once
the service is ready. The invoking user owns the file (root under `sudo`). Use a
directory that other users cannot write. This requires `host.operator_listen` in
`/etc/hirsel/host.hcfg`. Repeating `hirsel up` preserves an unchanged running
service, updates Hirsel-managed unit files in place when options or the binary
path change, and refuses to overwrite foreign unit files. `hirsel host ready [--state DIR]`
runs as `ExecStartPost` and fails immediately if `$MAINPID` exits before readiness.
The external controller unit uses `hirsel host ready --fleet-only` to wait for its
Fleet status response before the host starts. If the controller refuses to start,
`hirsel up` reports the refusal from that invocation's journal when available.
The host reads `/etc/hirsel/host.hcfg` if present.
The service account owns the local operator socket in the state directory.

`hirsel host run [--state DIR] [--ports HTTP[,HTTPS[,QUIC]]]` adopts the
named systemd sockets when activation metadata is present. Otherwise it binds
the public ports directly on IPv4 and IPv6. It requires a delegated cgroup v2
subtree in either mode.

To stop an installed host and all its public sockets, run
`sudo systemctl stop hirsel-http.socket`. To start them again, run
`sudo systemctl start hirsel.service`.

`sudo hirsel up --role runner [--runner-profile FILE] [--units DIR]` installs
a dedicated HTTPS test runner. The optional HCFG profile sets the installation's
resource limits and attempt custody. Serving and joined hosts reject
`--runner-profile`. A changed installation refuses with `RunnerBusy` while a
slot holds custody. See [Runner installation and profiles](launch.md#runner-installation).

To join an existing Fleet, run `sudo hirsel up --join <hj1_…>` on a fresh host.
Use the single-use token printed by `hirsel fleet invite` on the controller. The
host generates its link key locally, pins the controller from the token, and
installs the assigned node identity before starting the service. The controller encrypts
the bucket worker credential to the joining host. Before it first contacts the controller,
the host makes its keys and listen address durable under `/var/lib/hirsel-credentials`, so
every attempt with the token presents the same binding. When the controller's answer does
not arrive, the command exits 75, and repeating it with the same token finishes the same
enrollment, including after a kill or a failure at any later step. Repeating the
command with the same token on the installed host preserves the running service
and its keys. An expired token, or one spent on another host, cannot install
another host; that refusal removes the pending state. See [Starting the host](launch.md#starting-the-host).

## Calling Place entries

`hirsel call [SERVER] --url URL -- ENTRY [--FLAG VALUE...]`
calls or reads an entry using the Place's codec schemas. With SERVER, the
command reads Describe from the built artifact. For a retained Packed module,
the launcher can provide the full Describe reported by Runner at the requested
allowance. The command checks that the Describe names the exact module digest.
Otherwise it fetches the
published SDK manifest from `http://HOST:PORT/PATH/manifest.json`, which a
serving Place's Front answers at `/hirsel/manifest.json` with the manifest of
its activated release. The command
checks the launch identity and entry fingerprints when opening the session.
Use `hirsel call [SERVER] --url URL --list` to list entries without opening a
session. Select an entry by its listed `MODULE/NAME` key, for example `a/b` or
`a.b/c`. The key escapes literal `%`, `.` and `/` in each component as `%25`,
`%2E` and `%2F`.

`--credential-env VAR` passes the hex-encoded credential in VAR to the
Place's existing credential binding. A query prints its complete image and
exits. With `--follow` before `--`, it keeps the subscription open and prints
one JSON line per Cut, Reset or terminal Fate. A lost reply prints
`LocallyUnknown`. Use [the SDK specification](sdk.md#calling-an-entry-from-the-terminal)
for flag types, JSON fields and exit status.

`hirsel call --url URL --stream ID --each FILE -- ENTRY` calls a recovered
transact entry once per line of FILE, in file order. Each line is a JSON object
of the entry's flags. Line i (from zero) goes to position i on the stream, so
rerunning the file resumes after the stream's latest position and applies no
line twice. The run stops at the first entry `Error` and prints its line. The
JSONL file is a convenience for calling an entry, not a platform format: it
carries no reserved tables, schema numbers or index state, and Hirsel has no
`store import`.

## Driving a Place from an agent

`hirsel mcp --url URL --credential-env VAR [--allow ENTRY...]`
serves one running Place to an agent as an MCP server on stdin and stdout.
It reads the published SDK manifest the way `hirsel call` does. The process
is one Drive session that holds only the credential in VAR. It never acts as
another caller, and the Place's credential binding decides which rows it sees.

Compute entries become tools. Transact and granted entries become tools only
when `--allow` names them, and an `--allow` naming no such entry is an error.
A tool name is the entry path with `/` replaced by `.`. Its input schema is
the entry's codec schema: record fields as properties, a unit argument as an
empty object, and any other argument as the property `arg`. Arguments are
checked against that schema before anything is sent.

A tool result carries the call's Fate JSON, the same as `hirsel call`, as
`structuredContent` and as text. `isError` is false only for `Returned`.
Arguments that fail the schema give `Invalid` and a call that could not be
sent gives `NotSent`. `InDoubt` and `LocallyUnknown` carry a `guidance` string
that says to read the Place before calling again. Drive never retries a call.

Query entries become resources at `hirsel://place/ENTRY`. A query that takes
arguments is a template, `hirsel://place/ENTRY{?args}`, whose `args` is the
URL-encoded JSON argument. A read returns the complete Cut JSON. A query that
ends without an image is a JSON-RPC error with the Fate as its data.
Subscribing holds the query open and sends `notifications/resources/updated`
for each later change, until unsubscribe. `notifications/cancelled` stops a
running tool call without a reply. Closing stdin ends every open session.

For both commands, a `ws://` URL fetches the Place manifest over HTTP. A
`wss://` URL fetches it over HTTPS and connects over TLS with the host's
trusted roots and server name verification.

## Toolchain selection

The [inline toolchain floor](inline-toolchain-floor) names the first compiler that accepts a project pin. A pinned compiler below this release exits 2 with `UnsupportedInlineToolchain`, naming the requested tag and the minimum before opening a catalog.

The public launcher at `$HIRSEL_HOME/bin/hirsel` selects a physical compiler
before contacting a resident. The managed home defaults to `~/.hirsel`.
Invoking a physical compiler directly runs that compiler. The launcher passes
compiler and guest arguments to exec with their original boundaries and
preserves the working directory, standard streams, signals and exit status.

Selection uses the first available source in this order.

1. A leading `+SPEC` in the first argument.
2. `HIRSEL_TOOLCHAIN`.
3. The nearest directory with a private override or an inline project pin.
   A private override wins at the same directory. A nearer pin wins over an
   ancestor's override.
4. The exact user default.

Discovery starts at the physical invocation directory. A leading `-C DIR`
after any `+SPEC` changes both discovery and the compiler's working directory.
The walk includes the nearest Git worktree root (including a linked worktree)
and stops there. Elsewhere it includes the filesystem root. Compiler operands
such as `check ../app` do not change discovery. Malformed or unavailable
winners fail with their source. Guest arguments following a command's `--`
are opaque.

| Published selector | Decision |
|---|---|
| Exact SemVer, optionally prefixed by `v` | Select the named tag including prerelease and build metadata. Exact lookup bypasses channels. |
| `MAJOR.MINOR` | Highest qualified stable patch in that series. Each numeric component has its canonical decimal spelling. An empty series fails. |
| `stable` | Highest qualified release without a prerelease suffix. An empty stable channel fails. |
| `pre` | Highest qualified prerelease, even after a newer stable release. |
| `latest` | Highest qualified tagged release, stable or prerelease. |
| `canary` | Newest qualified [rolling](release-statements.md) build of main for the hosts the signing host builds. |
| `nightly` | Newest qualified rolling build of main that has every published host. |
| `commit:<oid>` | One qualified release for that full lowercase Git commit ID. An unpublished or ambiguous commit requires an explicit local build or an exact tag, respectively. |

The publisher orders versions by SemVer precedence, breaking equal precedence
by bytewise canonical tag. Bootstrap chooses stable when available and latest
qualified before the first stable. `upgrade --channel latest` selects latest
including stable. A project's moving request advances only on an explicit
pin update. The committed tag and payload digest control each invocation.
The selectors in the table are exhaustive.

An explicit local path in the first argument or environment must be absolute.
A product directory supplies its physical `hirsel` and registration. A bare
executable runs in place and may lack registered products. A missing or
non-executable path, a recursive launcher or a mismatched expected commit
fails. An unpublished commit can use a private product override with
`--expect-commit OID`. The local build record binds the commit and executable
digest. A bare executable cannot attest a commit. Private overrides bind the
canonical checkout path and its opened directory identity. Replacing the
directory invalidates the binding. `HIRSEL_TOOLCHAIN=record:<64-lowercase-hex>`
selects an authenticated exact decision by payload digest.

The release record binds the canonical tag, full source commit and a table
of compiler hosts. Sam holds the offline release root. Authorization sequence
2 retains the grant for `v0.4.2-pre` and delegates signing to a host-held
key that stays outside CI. The manager verifies records against its accepted
[release grants](release-statements.md#release-authority).
A signed pointer binds a floating selector to an
exact tag and payload digest. The selected host row binds the archive size,
filename, SHA-256 and available compilation targets. Missing hosts and targets
fail on the selected release. Archive and compiler identity may differ by
host. The physical generation is
`$HIRSEL_HOME/toolchains/<canonical-tag>/<host>/<archive-sha256>/`.

A warm pin uses authenticated local bytes. A cold pin may fetch its exact
record and host archive, including under `--locked`. A compiler-owned `--offline` or
`--frozen` (which is `--locked --offline`, [packages §8](packages.md#8-hirsellock)), a manager
command's `--offline`, or `HIRSEL_OFFLINE=1` forbids all transport, including discovery, DNS,
freshness checks and self-update. An unknown argument boundary also forbids transport.
An offline miss names the requested release, host and preinstallation command. Manager
commands have no lock, so they take `--offline` and refuse `--locked` and `--frozen`.

Set `HIRSEL_DOWNLOAD_BASE` to choose where the managed launcher reads release
archives and launcher images. An HTTPS mirror serves
`BASE/<canonical-tag>/<asset-basename>` without redirects. A local mirror serves
`file:///absolute/physical/directory/<asset-basename>` from a flat directory.
The mirror supplies bytes checked against the published signed release record.
Release discovery, catalog, trust grants and provenance use their published sources.
Unset the variable to use the published asset source. An empty or invalid value
is an input error. A missing or corrupt mirror asset fails the operation without
a public download. Retained verified generations remain usable, and offline
commands only use admitted local state or the explicit offline archive import.

| Manager command | Effect |
|---|---|
| `hirsel toolchain install SPEC` | Verify and publish a generation alongside the default. |
| `hirsel toolchain default SPEC` | Set the user default to a verified exact decision. |
| `hirsel toolchain pin SPEC` | Resolve once and atomically write the inline pin on the owning manifest. |
| `hirsel toolchain pin --update` | Refresh the saved request, report the difference and refuse a concurrent edit. |
| `hirsel toolchain show [--json]` | Read the effective source, requested spec, tag, commit, record digest, host, archive digest, physical root, selection kind and launcher version locally. Unknown facts are null. Report a missing generation without a download. |
| `hirsel toolchain list` | List installed generations. |
| `hirsel toolchain override set PATH [--expect-commit OID]` and `override unset` | Bind or unbind the invocation directory in the user's manager state. |
| `hirsel toolchain keep` and `unkeep` | Retain or release the effective generation for physical-path consumers. |
| `hirsel toolchain gc [--dry-run]` | Report candidates and retention reasons or reclaim eligible generations. |
| `hirsel toolchain self-update` | Verify and replace a manager-owned launcher. Externally managed launchers remain under their installer's ownership. |
| `hirsel toolchain setup resolve` and `setup install` | Select and install one exact release for an [automation job](#automation-setup). |

Manager reads use the CLI finite JSON envelope. Invalid requests exit 2,
integrity and availability-of-release refusals exit 1, and retryable busy,
transport or filesystem failures exit 75. The standalone `hirsel upgrade`
operation targets the user default, including inside a pinned project.
Its check, dry-run and explicit downgrade semantics apply to that default.
A project update uses the pin command. [Inline pin](hcfg.md#project-toolchain)

### Automation setup

An automation job, such as the `hirsel-lang/setup-hirsel` Action, installs in two steps. Both
print one finite envelope under `--json`, with the command `toolchain setup resolve` or
`toolchain setup install`. An option value never starts with `-`, so a selector is never read
as an option.

```text
hirsel [-C WORKDIR] toolchain setup resolve [--version SELECTOR] [--checkout-root DIR]
       [--targets T1,T2] [--catalog DIR] [--offline] [--json]
hirsel toolchain setup install --record SHA256 [--targets T1,T2] [--checksum SHA256]
       [--verify signature|signature+attestation] [--archive FILE] [--export-archive FILE]
       [--offline] [--json]
```

`setup resolve` installs nothing. It selects from `--version` or from the checkout's inline
pin and from nothing else: `+SPEC`, `HIRSEL_TOOLCHAIN`, private overrides and the user default
do not apply. With `--checkout-root DIR` the pin walk starts at the invocation directory, which
must be inside `DIR`, and opens no manifest above `DIR`. Without `--version` the pin is
required, and a checkout without one exits 2. With both, `--version` wins and the pin is still
reported. The command verifies the release as any selection does and retains the signed
decision in `$HIRSEL_HOME`. `--catalog DIR` reads the signed statements from a directory laid
out as [the site publishes them](release-statements.md#promote-tagged-releases)
instead of the network: `keys.json`, `records/<digest>.json`, `tags/<tag>.json`,
`channels.json`, `series/<major.minor>.json`, `rolling/<class>.json` and `commits/<oid>.json`. Its bytes are
untrusted and pass the same verification, so it seeds an empty offline home.

`setup install` installs the retained decision that `--record` names by its payload digest,
and marks the generation kept. Each requested check refuses before any generation is published.

| Option | Check |
|---|---|
| `--targets` | Every named compilation target is in the selected host row. Exit 2, field `targets`. |
| `--checksum` | The signed host archive digest equals the value, also for an installed generation. Exit 1, field `checksum`. |
| `--archive FILE` | The supplied compressed archive has the signed size and SHA-256. It then passes the same extraction, smoke run and publication as a download. Exit 1, field `archive`, and nothing from the file is kept. |
| `--verify signature+attestation` | GitHub lists a build attestation for the archive digest, and `gh attestation verify` accepts its repository, workflow, ref and source commit. Stable Linux uses Release, tagged macOS uses Release macOS, and Nightly uses its workflow on `refs/heads/main`. Host-built Linux prereleases and canaries carry the release signature and have no GitHub attestation. Install with `--verify signature` for those builds. Attestation refusal exits 1 with field `verify`. |

The default `--verify signature` is the signed record alone and reads no input. With
`signature+attestation` the command reads standard input to its end: empty input asks GitHub
anonymously, and anything else is a bearer credential sent with that one request and to no
redirect. The mode needs the network and the GitHub CLI on `PATH`, and exits 2 without either.
`--export-archive FILE` writes the verified compressed archive to a new file after the install.

The result has `version`, `tag`, `commit`, `host`, `root`, `bin`, `record_sha256`,
`archive_sha256`, `archive_size`, `targets`, `installed`, `source` (`argument` or `project`),
`request` and `pin` (null, or the manifest `path`, `request`, `release` and `record_sha256`).
`setup install` adds `reused`: `installed`, `archive`, `store` for the manager's retained
archive, or `none` for a download. A job then selects the generation with
`HIRSEL_TOOLCHAIN=record:<record_sha256>`. A release without an archive for this host exits 1
with `UnsupportedHost` and a detail that starts `host absent`.

## Toolchain version and upgrade

`hirsel --version` prints the compiler version, compiler identity, documentation
URL and all registered runtime identities. It accepts no additional arguments.

`hirsel version [--json]` inspects the running executable before project
discovery. It makes no network requests and writes no files. The human output
starts with `hirsel <version>`, then prints one row each for `commit`,
`compiler`, `toolchain sha256`, `target`, `prefix`, `install` and `receipt`.
Unknown facts print `unknown`. An absent receipt prints `none`. The
release compiler contains its exact `MAJOR.MINOR.PATCH[-PRE][+BUILD]`
version. It reports that version when copied outside a toolchain
installation. Inside an installation, the embedded version must agree with
`hirsel-build.json`. An unstamped compiler reads the installation record
when present and otherwise reports `0.0.0-dev`. A malformed version is
refused. A version whose core is `0.0.0` is a local build.

With `--json`, the v2 envelope has command `version`, contract `read`,
no `target` or `operation`, and outcome `Observed` with effect `none`.
The result contains `version`, `commit`, `compiler`, `toolchain_sha256`,
`target`, `install_prefix`, `install_method` and `receipt`. The whole-archive
digest is available from a verified local receipt. Unavailable facts are null.
Non-UTF-8 paths are null in JSON and byte-escaped in terminal output.
Install methods are `standalone`, `homebrew`, `pacman`,
`nix`, `dev-checkout` and `unknown`. An inactive managed binary reports its own
receipt. Malformed or mismatched ownership records yield `unknown`.

`hirsel upgrade [--check | --dry-run] [--version <ver> | --channel <name>] [--json]`
checks the local owner before accessing release metadata. Each option may
appear once. The mode options are mutually exclusive, as are the release
options. A pin accepts an exact SemVer 2.0 version with an optional leading
`v`. Check and dry-run resolve the selected host asset and verify its checksum
row. They download no release assets and make no changes to the prefix.

By default Hirsel reads the published stable channel, falling back to the
latest release if stable is absent. `--channel latest` reads the latest channel
even when it points to a stable release. `--channel canary` and `--channel nightly` follow the
rolling pointers and need the signed catalog. A channel is named as its
[selector](#toolchain-selection) is. Automatic selection never downgrades
or switches between different tags of equal SemVer precedence. An exact pin
bypasses the channel file and may select an older version or another build of
the same version. A recorded tag with a different checksum is refused. Release
discovery uses static HTTPS metadata and does not list releases over the
GitHub API. An unavailable channel or manifest is a failure.

Check returns 1 with a result when a change is available. Dry-run returns 0
and prints the selected version, asset, expected SHA-256 and prefix. Both
return 0 for an equal or newer local installation. The finite JSON document
has command `upgrade`, contract `read` for check or `plan` for dry-run, the
host triple in `target` when known and null `operation`. The result contains
`status,current,selected,channel,prefix,asset,sha256`. Versions omit the
leading `v`. Channel is `default`, `latest`, `canary`, `nightly` or `exact`. Status is
`current`, `ahead`, `available` or `planned`. A plan with a change has
outcome `Planned`. Reads have outcome `Observed`. Both have effect `none`.

Failures carry a null result and a typed error. Ownership, host and integrity
refusals exit 1 with `Refused`. Invalid arguments and inactive installations
exit 2 with `Invalid`. Transient transport and filesystem failures exit 75
with `Blocked`. JSON output is one compact document and newline with no
progress messages. Recovery text is in `next`. Externally managed installations
are refused locally with the appropriate package-manager action when known.
A prefix written by an installer from before the launcher (`bin/hirsel` links
to `../current/hirsel`) is not upgraded in place. The installer and `hirsel
upgrade` refuse it with `UnownedPrefix` and leave it unchanged, and `next` is
the installer command for a new prefix.

The standalone launcher upgrades its user default. A signed release record
binds the tag, commit, host archive and launcher. Production uses the
embedded release root. The qualification harness takes its root explicitly.
An invalid signature or a record outside the delegated scope fails before
archive admission.

The worker extracts a verified archive under the private prefix lock, checks
the registered resources and runs the staged compiler's `--version` and
`env --json` in a clean environment. It syncs the files, receipt and member
inventory before renaming the generation into its physical directory.
Activation verifies the retained tree, compares the previous default under
the lock and atomically replaces the default decision. A concurrent writer
gets exit 75. A changed default invalidates an outstanding upgrade plan.
When an online upgrade needs a new generation and the selected launcher
digest differs from the active one, it verifies the selected launcher image
before activation. `hirsel toolchain self-update` replaces the public launcher.

The launcher holds a shared lease across exec. A managed compiler acquires
a lease on startup and passes it to its children. Collection needs an
exclusive lease. Historical compilers require explicit quiesced pruning,
which also retains the previous default. An explicit keep protects a
physical root. The tag and digest history survives collection.

The apply document has contract `submit` and outcome `Installed` with effect
`committed`. Its result adds `status`, one of `installed`, `upgraded`,
`downgraded` or `recovered`, and `notes` to the read fields. A failure before
the commit has effect `none` and leaves the prefix's visible files unchanged,
except that a generation published before a failed commit stays for reuse. A
failure after the commit, such as a failed sync, reports effect `committed`.
Full disks, interrupted downloads, contention and other filesystem failures
exit 75.

## Operator reads

`hirsel op get host/CATALOG/REQUEST [--wait[=DURATION]] [--context NAME|/ABSOLUTE/FILE] [--json]`
reads the host's committed Status row. CATALOG is the 32 hex digits of the
catalog Directory StoreId (high word first). REQUEST is the 16-byte caller ID
in hex. Both survive a host restart. The row names the group and incarnation
of the original request, including after a name is reused. Its `principal`
identifies the first submitter as `{"uid":1001}` or `{"key":"<64 hex digits>"}`.
An authorized operator reading or replaying the same request on another transport
sees that same attribution.

Set `host.operator_listen` to `IP:PORT` in the host settings. On the host, `hirsel login STATE --local` checks the
owner, permissions and peer UID of the local operator socket and records the
catalog identity. `hirsel host pair FILE [--context local]` creates a new,
operator-owned mode-0600 file. Transfer it privately over an authenticated
out-of-band channel. On the workstation, `hirsel login HOST:PORT --invitation FILE`
uses the founder's pinned ML-DSA-65 key and proves possession of the invitation
secret and the workstation's pairing key. After the catalog enrolls the
workstation's transport key, login saves the host address, transport pin and
catalog identity. The CLI never prints the secret or takes it as an argument.
The founder expires the invitation after 120 seconds. Anyone with a copy can
claim it first. Login deletes its file after saving the context. A refusal
after the hello directs the user to the founder's operator inventory.

`hirsel host operators [--context local] [--json]` lists each enrolled Ed25519
operator key by the lowercase hex SHA-256 digest of its 32 public bytes.
`hirsel host operators revoke FINGERPRINT [--context local] [--json]` revokes
that key. Both commands require the local operator socket. A revoked key loses
access at its next request, including requests on an open connection.

`hirsel host quota get TENANT` reads a tenant's limits and current usage.
`hirsel host quota set TENANT --groups N --live N [--template-bytes N]
[--deploy-calls N --window-ms N]` replaces its entire quota.
`hirsel host quota clear TENANT` removes the limits and preserves usage. All three
accept `--context NAME|/FILE` and `--json` and require an authenticated local
operator or an enrolled operator key. Mutations pin the selected catalog.

Use unsigned decimal 64-bit counts. Pass both rate flags together with a positive
window in milliseconds. Zero is a limit. Omitting template bytes or a deploy
rate leaves that resource without a tenant limit. Set refuses a groups, live or
template-bytes limit below current usage. Host capacity still applies after clear.

The finite JSON result is `{tenant,limits,usage}`. The `get` contract is `read`
and the `set` and `clear` contracts are `submit`. Counts and times are decimal
strings. `limits` is null for an absent quota. Within a quota, absent
`template_bytes` and `deploy_rate` are null. A present `deploy_rate` contains
`calls` and `window_ms`. Usage contains `groups`, `live`, `template_bytes`,
`deploy_until_ms` and `deploy_calls`. If a mutation's reply is lost, use
`host quota get` to observe the current committed state.

Login saves contexts and the active name in the private
`$XDG_CONFIG_HOME/hirsel/contexts.json` or `~/.config/hirsel/contexts.json`.
The local context is named `local` and each remote context is named by its
address. `--context NAME` selects a saved context for one invocation. An
absolute `--context` file selects its saved active context. `--group` selects
an explicit workload and can pin its incarnation. `user_v1.Config` configures
package and compiler settings. It refuses the former operator context fields.

The client checks the bound peer before sending `Identify` on the exchange.
After reading and checking the StoreId, it sends
`Pinned(high, low, encoded request)`. The host checks the StoreId against its
open catalog before dispatch. A missing pin, an invalid locator or a changed
identity stops the exchange.

Operator reads use the [v2 machine output](#machine-output). IDs use hex and
u64 counters use decimal strings. The declared exit classes are `ok` (0),
`negative` (1), `invalid` (2), `refused` (3), `needs_flag` (4), `transient` (5),
`trust` (6), `pending` (7), `rejected` (65), `missing` (66), `no_platform_host`
(74), `blocked` (75), `not_a_place` (104), and `interrupted` (130). A finite
command declares 0, 1, 2 and 75 and a registry command 0 to 7, each with its
own additions. A command may also forward the status of a program it runs.
The CLI treats an undeclared exit as an internal error.

Reading a known failed operation succeeds. Its phase and effect describe the
observed operation. Pending and reconciling installations report possible
effects, and Installed reports committed even when the first start failed.

`hirsel help --json` lists the declared grammar. `hirsel help op get --json`
returns that command's declaration, including its read contract, target,
authority, completion, receipt and output properties. Both work offline.

### Binding stack recipes

`hirsel stack bind FILE --recipe MEMBER=HASH... [-o FILE]` reads a
`pkg_v1.Stack` manifest. Repeat `--recipe` once for each Root, Job or Template
with a declared `recipe: Some(...)`. Each hash must contain exactly 64 lowercase
hexadecimal digits. The command lists missing bindings and refuses duplicate
bindings, unknown members and bindings for templates with an omitted recipe
or `recipe: None`.

The command validates the input, replaces the selected string literals,
formats the manifest with `hirsel fmt` and validates the result before writing.
It prints the manifest to stdout by default. Use `-o FILE` or `--output FILE`
to replace a file atomically, including the input file.

```sh
hirsel stack bind stack.hcfg --recipe api="$API_HASH" --recipe jobs="$JOBS_HASH" -o bound.hcfg
hirsel deploy bound.hcfg --plan --offline
```

Binding does not look up the recipes or contact a host. Deploy reads the bound
manifest directly. Its single `--recipe R` must agree with any declared recipe
it applies to.

### Submitting a release

`hirsel deploy [DIR|FILE] [--source ROOT | --recipe R] [--plan [--offline]] [--plan-out FILE] [--approve held|all|@FILE] [--wait[=DURATION]] [--request-id D]`
reads the deployment from `DIR/hirsel.hcfg` (the current directory by default) or a direct `*.hcfg` manifest file.
Pass `--plan --offline` (optionally with `--code-store DIR` and `--plan-out FILE`) to lower and validate a declaration locally with no host context or network calls. An offline plan fails, as the host would refuse it, when a root with `pitr_days` declares `places` classes or `recordings_days`. It also fails when any root, with or without `pitr_days`, declares a spread over more than one region, because the host seats each Place on its one host; the host refuses that spread as `InvalidRetention` only for a root with `pitr_days`.
Pass `--plan-out FILE` to write the rendered JSON envelope to `FILE`, and `--approve held|all|@FILE` to approve held trigger decisions (`held`), every decision stage (`all`), or a saved plan/decision file (`@FILE`).
The command uses the selected host context. A source deployment publishes that package. Supply `--source ROOT` to resolve the manifest and source packages relative to a larger tree. Stack members with a declared recipe keep their recipe when you supply `--source ROOT`.
For an attested recipe, `--code-store DIR` selects its local object store. Without it, deploy looks in the user's compiler store for loose or packed recipes. An offline plan reports `recipe_resolved: true` when it reads and checks the recipe locally. If the default stores lack the recipe, the plan reports `recipe_resolved: false` and gives the hash and store paths in `recipe_unresolved`. The Program declares its grants.
The operator admits an attested publisher with `--set deploy.trusted=true`, `--set deploy.trusted.MEMBER=true`, or `trusted: Some(true)` on a `Deploy`/`StackMember` declaration. The default author class admits source only.
A Stack deploy uses a whole-host context. It saves the complete revision, then submits
the roots and jobs whose dependencies the catalog has satisfied. The reply includes
each child operation ID and the names of any dependencies still blocking submission.
Resume with the same arguments and `--request-id` after a dependency becomes ready.
Use `deploy.stack.name` for a stable stack name. The default is its first root in
member-name order. A replacement supplies the last revision digest as
`deploy.stack.previous`. Decisions use the individual child operation IDs.
The desired catalog digest in `desired_digest` covers the checked rows of the whole declaration.
The host's `plan_digest` also binds the decision to its catalog, request and observed predecessor.

Before exporting the Store, the running release sends its catalog snapshot to the
candidate's planner. A refusal ends the deploy while the running release continues
serving. A prepared deploy plan includes the evolution digest under
`facts.migration.plan_digest`.

Begin or Register includes the encoded recipe with its root. The host hashes the
recipe and answers with the exact missing object keys. The CLI sends those objects,
then ends the input. For source it sends only the manifest blobs the host requests.
The host checks the received bytes against their declared hashes before a release
can reach confirmation. A mismatch or incomplete closure leaves the installed
release in place and the request records an Invalid failure. When `deploy.assets`
declares `[LocalAssets(from: "...", to: "...")]`, the CLI hashes those local trees
(preserving dotfiles such as `.svelte-kit/`, decoupled from `source_bytes`, and
refusing symlinks). For [`LibraryAssets`](hcfg.md) the CLI reads the explicitly
selected files from verified content in the operator's package store offline.
It includes the combined asset manifest in the registration and streams any
blobs the host requests on demand. Before release admission the launcher
builds them into an immutable, read-only generation on the host named by the
manifest's SHA-256. Each start of that release receives that generation's tree, and
its read-only grants over `<to>` open there, so a failed staging leaves the served
assets untouched. An authorized Wire
exchange uses the same frames, request ID and receipt as the Unix socket.
An ordinary deployment can proceed as soon as policy clears its effects. A hold returns 75. An explicit plan returns 0 at the hold with effect `none`.
If the target group is already active at the exact submitted recipe and desired release state (bindings, classes, approvals and desired row), the host answers `AlreadyAt { recipe, desired_digest }` immediately without opening an admission or creating a new operation; `hirsel deploy` (including `--wait`, `--json`, `--approve`, and unchanged members of a Stack deploy) exits `0` with outcome `AlreadyAt` and effect `none`. Submitting an already-recorded `--request-id` still replays that request's recorded outcome.

For `hirsel deploy --wait`, the observer defaults to a ten-minute idle deadline. Use `--wait=DURATION` to set the idle window. Matching progress replies renew the window. An idle deadline detaches the observer and leaves the operation on the host.

The host binds a loopback listener on an available port. The launcher derives
`STATE/groups/LEAF` from the group's name and keeps local runtime files and recordings there
([launch.md "Group directories"](launch.md#group-directories)). A Fleet Place opens its Store
through its seated bucket and journal. Operator settings `deploy.listen` and
`deploy.arguments` select these local bindings globally or per member
(`deploy.<field>.MEMBER`). No setting chooses a group's directory, moves its local store out
of it or sends its tapes elsewhere.
Use `--set deploy.memory_bytes.MEMBER=BYTES` to set the release allowance for a stack member or a
standalone package's full name. Dev uses the same setting and checked declaration. `deploy.target` selects an explicit
target triple. `deploy.arguments` takes a JSON array of additional host-local arguments.

The host reports either an existing predecessor or an absent group at its last observed incarnation.
A new group requires a decision on its proposed name, listener, store and policy.
The first release shows its grants against empty authority. A hold returns 75.
An explicit plan returns 0 at the hold with effect `none`.

A Stack binds a Hub's `Places` parameters to template members. The template's Program supplies the child's grants.
The deploy preview includes these grants, the child bound, memory allowance and removal disposition.
See the [deployment schema](hcfg.md#deployment-declarations) and [Place classes](launch.md#place-classes).

The plan of a deploy that adds or changes a class shows its class line, with the child's whole grant set and its executor, and holds for a decision. The plan's text form prints the grant diff line by line, `+` for a line added and `-` for one dropped, so a class line shows the multi-line preview of [The class line](launch.md#the-class-line). A deploy that drops a class, and a retirement of a group that holds one, hold for a decision that states the class and its count of registered children.

Before submission the client saves the request identity, original precondition, input digest and local input coordinates in a private file under `$XDG_STATE_HOME/hirsel/operations` (default `~/.local/state/hirsel/operations`). It flushes the qualified operation ID on stderr. Resubmission takes the original bytes and request ID.

`hirsel op decide OP [--decision FILE] [--wait[=DURATION]]` reads a `host_v1.Decision`. Use `--decision -` for standard input. Without a decision option the command reads an explicit verdict and any held fates from the controlling terminal. The digest identifies the exact plan returned by the host. For example, a decision with no held entries supplies `verdict: Approve, entries: []` and the plan's `plan_digest`. A refusal has no fates. An approval covers every held path or supplies a single `all: Some(Release)` or `all: Some(Cancel)`.

Both `hirsel op get` and `hirsel op decide` accept `@PLAN.json` in place of a host or Store operation ID. The file must be a v2 plan reply with exit 0, effect `none`, an operation ID and a plan digest. Invalid input identifies the field in error. `hirsel op inspect @PLAN.json [--json]` reads the saved reply offline. It shows the operation ID, plan kind and digest, and the review facts for that kind, including the destination, parent, release binding and selected version or boundary for recovery.

`hirsel op decide @PLAN.json --approve FILE` writes a new `host_v1.Decision` with the saved digest, an explicit approval and every held trigger path from the saved plan set to `Release` (or `entries: []` when none are held), then submits it. `hirsel op decide OP --approve @PLAN.json` submits the same approval directly without writing a file. The command refuses an existing output file. Every decision made using a saved plan requires that plan to match the held plan. For custom per-entry fates, use `--decision FILE`. Each later stage requires its own review and decision.

A wait ends on install, failure, decision, ambiguity, deadline or local interruption. Duration suffixes are `ms`, `s`, `m` and `h`. Interruption leaves the host operation running.

### Stack operator requests

A stack client submits `StackSave` to the same pinned Operator socket as a single-group
deploy. The server returns the desired revision digest. The client keeps each root's
ordinary deploy receipt and original input. It can submit independent roots concurrently
and use `StackStatus` to discover which roots are waiting, held, installed or failed.
It resumes each root in its ordinary Begin or Register exchange.

Operators review a held root with `hirsel op get OP` and can still decide it with
`hirsel op decide OP`. A stack client can send one `StackDecide` request containing
the revision digest and the reviewed `(request ID, plan digest, fates)` for each
approved child. All entries must match. A later hold requires another review. The
stack status keeps the child's request ID alongside its old, candidate and selected
release so the operator can tell what took effect after a partial failure.

See [Stack reconciliation](launch.md#stack-reconciliation) for dependency predicates,
the job result receipt and catalog persistence.

## Output paths

Build, pack, vendor, and SDK generation accept `-o` or `--output`. Use a file
path for `build` and `pack`, and a directory for `vendor` and `sdk ts`.

For native Place bindings, `sdk ts`, `sdk json`, `sdk swift-remote`, and
`sdk rust-remote` accept a library package directory. The manifest's
`program.module` and `program.function` can name the public Runner registration.
With no executable entry, the command discovers a sole public registration.
Use `--entry DEFINITION` to choose among several registrations. See
[Library Places](sdk.md#library-places) for Store schema selection.
`vendor --archive FILE` writes one file in place of the directory.

## Output kinds

A native build emits an executable or a static library, chosen by `--emit exe` <!-- doc-ref: planned -->
or `--emit staticlib` <!-- doc-ref: planned --> ([EMB-1](embed.md#emb-1-output-kinds)). Each target
admits the kinds its row in EMB-1's table names. `hirsel build` takes either kind; a
native command that runs what it builds (`run`, `test`, `sdk ts`, `sdk json`) takes only `exe`;
`sdk swift` <!-- doc-ref: planned --> builds static libraries itself and refuses `--emit` <!-- doc-ref: planned -->.
Any other pair is refused at request validation, before installation lookup or work.

Source executable builds, runs and native tests accept `--opt-goal speed|size`.
An explicit goal selects LLVM unless the caller selects Cranelift. LLVM size
uses size-aware inlining and a matching release std. Cranelift uses its
`speed_and_size` optimization level. Release root requirements apply with
`--release`. Recipes, libraries, modules, evaluator tests and instrumentation
that selects its own code generation mode refuse an explicit goal.

For `wasm32` (the `wasm32-unknown-unknown` target), `build` emits a freestanding
module by default. It accepts `--emit wasm` and uses LLVM O2 for the default speed goal.
For `--opt-goal size`, LLVM 23 runs O2 with `optsize` and `minsize` on definitions. Both build and SDK generation refuse `--release` on this target. Select at least one
public definition with the package manifest field `compute_exports`, for
example `compute_exports: Some(["ledger.read", "ledger.write"])`. Each name is
the dotted module and function path within the package. Repeated `--entry`
options with full definition paths select a different set for that invocation.
`--state DEFINITION` names the artifact's
[state type](#compute-export-roles) for that invocation.
Repeated definitions and colliding JavaScript paths fail validation. Native
output kinds, Cranelift, native runtime and linker overrides, recording and
launch grants are refused. With the same target and entries, `sdk ts` writes
the module and its typed companion to the output directory. Both commands
derive entry IDs from sorted qualified definition identities and give each
entry the same [role](#compute-export-roles).
The package manifest's [`compute`](hcfg.md#compute) field declares the
module's memory, stack and cleanup extents.
The compiler lowers the module with its own LLVM engine and links it with the
installation's `ld.lld`. The installed compute kit, `compute/`, holds the
freestanding runtime archive `compute-rt.a`, the runtime surface
`compute-rt.json` it was built for, and their licenses; it holds no compiler.
The build reads those files by installation-relative paths. It refuses a
missing kit, a kit file that resolves outside the kit, and a kit whose surface
differs from the compiler's.

With a Wasm32 build, `--json` writes a size report to standard output. It
lists the selected exports and state, the artifact digest, and the raw and
Zstandard level 9 byte counts for the complete module. It also lists retained
code and data symbols from the final link. Code symbols for generated entry
and step functions carry their Hirsel definition paths. Symbol ranges can
overlap and exclude bytes with no symbol, such as section headers and the
compute descriptor. Data without file storage has a memory address and no
file offset. A measurement relinks to obtain the symbol ranges and writes
the same stripped module as a regular build.

## Compute export roles

A Wasm32 compute artifact may name one **state type** `S`: a value of `S`
stays in the instance between calls
([compute call ABI v2](sdk.md#compute-call-abi-v2)). The package manifest
field `compute_state` names it, for example `compute_state: Some("doc.Doc")`,
as the dotted module and type path within the package. `--state DEFINITION`
with a full definition path names a different type for that invocation of
`build`, `sdk ts` or `compute parity`, beside `--entry`. With neither, the
artifact has no state type and every export is a call. Such an artifact, and
the call exports of an artifact that names a state type, are a full surface
and not a reduced mode: a pure function over values that cross the boundary
on every call needs no state type.

The role of each selected export follows from its signature and from nothing
else. No keyword or annotation marks a role.

| Signature | Role | Example |
| --- | --- | --- |
| No parameter of type `S`, result `S` or `Result[S, E]` | **open** | `pub fn open(peer: u64) -> Doc`, `pub fn restore(image: Bytes) -> Result[Doc, Corrupt]` |
| First parameter `mut s: S` | **step** | `pub fn apply(mut d: Doc, op: Edit) -> Result[Receipt, Refusal]` |
| First parameter `s: S`, unmarked | **view** | `pub fn window(d: Doc, range: Range) -> Window`, `pub fn snapshot(d: Doc) -> Bytes` |
| `S` nowhere in the signature | **call** | `pub fn digest(b: Bytes) -> Hash` |

An open makes the state. A step holds it through its `mut` parameter and may
change it. A view reads it and cannot write through it
([OWN-7](ownership.md#own-7-parameter-modes)). A call never sees it. There is
no export that ends a state: a machine ends when its host closes it, which
runs no guest code. A snapshot is any view that returns bytes, and a restore
is any open that takes them.

Admission checks the state type's shape and each export's signature here, and the code the
exports reach under [compute admission](#compute-admission). Each refusal names the
manifest field or the export's definition path, then the reason.

| Refused | Reason text |
| --- | --- |
| `compute_state` or `--state` names no type of the selected package, or a generic, resource, scoped or region type | `compute_state: expected a closed owned type` |
| The type is not `pub`, so the generated boundary cannot name it | `compute_state: expected a public type` |
| `S` holds a callable | `compute_state: state carries a callable in NAME` |
| `S` in a position other than the whole result of an open, the success type of an open's `Result[S, E]`, or the first parameter of a step or view. This covers `S` as a later parameter, inside another parameter or result type, as the error type of a result, and as both a parameter and the result | `state type outside the state position` |
| `take s: S` | `take state parameter` |
| A `mut` parameter that is not the first parameter of type `S` | `mutable export parameter` |
| A state type with no open among the selected exports | `compute_state: no open export` |

`S` never crosses the boundary, so it does not have to be `codec`, and it may name handles
compute lacks ([compute admission](#compute-admission)). Every
other parameter and every result follows the rules of a call: codec, owned,
synchronous, closed and free of generics, with one exception. A Wasm32 open
may take two leading owned `Secret` parameters, send first and receive second.
The [trusted SDK host](sdk.md#browser-packet-grants) supplies them as directional
traffic grants. The remaining arguments use the ordinary codec frame.
In an open's `Result[S, E]`, `E`
is such a result type. A nominal type that is not declared `codec` never
crosses with a guessed encoding: the export is refused with
`TYPE is not declared codec`, naming the parameter's or result's type.

## Compute admission

A compute artifact is admitted by the code its exports reach, not by the types that code names.

The **reached set** is the least set of function instances that holds each selected export, its
frame adapter and the codec functions of its boundary types, and, for each member, every instance
its retained code ([PROG-6](programs.md#prog-6-one-meaning)) calls, takes as a function value or
names in a codec descriptor, the initialiser of every constant it reads, and the finalizer and
clone function of every type its layouts use. A generic function is reached once per instance. The
set is the same at any job count.

A reached instance is refused when it is declared `waits`, when it is a foreign function, when its
retained code reaches `target.unsupported`, or when its retained code holds a
[runtime operation compute does not provide](core.md), a dynamic pack export call, a host file
buffer allocation, or an indirect call whose targets are not all reached functions.

A Wasm32 artifact with a directional grant open admits `schedule.import_traffic`,
`schedule.sealer`, `schedule.opener`, `schedule.retire`, `packet.seal_into` and
`packet.open_into`. The available traffic profile is TLS 1.3 AES-128-GCM/SHA-256.
Packet operations authenticate the seven-byte wire header and require empty
extra AAD. Secrets, schedules and packet handles stay inside the instance.
`compute parity` requires entries that can run with encoded arguments alone.

Outside the [boundary](#compute-export-roles) a type is never a reason for refusal. A record, a
variant, a parameter of a function that is not an export, a local and the state type may name
`Clock`, `UdpSocket`, a task, a channel end or any other handle compute lacks. No operation that
makes such a handle is admitted and none crosses the boundary, so an admitted artifact holds no
value of one: an `Option` of one is `None`, a `List` of one is empty, and a function that takes
one outright is never entered. Dropping a value whose type names such a handle releases nothing
for it.

Reach is not narrowed by that. A `match` arm that binds such a handle is retained and its calls
are reached:

```hirsel
fn phase_ns(timing: Option[Clock], prev: u64) -> u64 {
    match timing {
        Some(clk) => host.mono_ns(clk),
        None => prev,
    }
}
```

An export that reaches `phase_ns` is refused for `host.mono_ns`.

A refusal names the export, the reason, and the functions from the export to the one whose
retained code holds the refused instruction, each the function through which the next was first
reached:

```text
hirsel: local/app@1/main/tick: compute reaches unavailable runtime operation Host(MonoNs)
  local/app@1/main/tick -> local/app@1/main/hot_tick -> local/app@1/main/phase_ns at byte 412
```

The [authority ceiling of a dependency](packages.md#11-dependency-authority) is judged over the
dependency's checked definitions and does not depend on what a compute export reaches.

## Checking compute parity

`hirsel compute parity DIR --export DEFINITION --input HEX` builds the selected
compute exports from one source snapshot for the host native target and
Wasm32. The installed toolchain must supply the native runtime, link kit and
Wasm32 compute kit. `--export` takes the same full definition path as `--entry`.
Repeat `--export` or `--input` to run each supplied input against each selected
export. An empty hex string encodes an empty argument frame.

`hirsel compute parity DIR --inputs FILE` reads a JSON array of objects with
`export` and `input` string fields. Each object names a full definition path
and a hex-encoded input for that export. If `--export` is also present, each
selected export must have at least one input and every row must name a
selected export. The current directory is the default for `DIR`.

An object of the `--inputs` array may be a **trace** in place of a single
pair. A trace has a `frames` array and, for a machine, an `open` object. `open` and each
element of `frames` hold the same `export` and `input` string fields as a
pair. `open` names an open export. Each frame names a step, a view or a call,
and its input is the argument frame without the state. A trace with an open
in `frames`, or with a step or view of an artifact that has no state type, is
an invalid request, and so is a step or view in a trace with no `open`.

```json
[{"open": {"export": "app.doc.restore", "input": "00"},
  "frames": [{"export": "app.doc.apply", "input": "0a01"},
             {"export": "app.doc.window", "input": "0000"}]}]
```

A trace may leave out `open`. Its frames are then calls only, and each
target runs them in order on one instance that holds no state. Such a trace
is valid for an artifact with or without a state type.

Each target runs a trace against one machine, in order, and the command
compares the open and every frame as it compares a pair. The Wasm32 side runs
each trace twice, under two distinct map keys, and both runs must agree with
the native run. If the open gives no machine on a target, every frame has the
outcome `NoMachine` on that target. After a failed step, every later frame
has the outcome `Retired` on that target. Frame zero is the open, and frame
numbers after it start at one.

Each pair, open and frame gets the same SEM-10 argument frame, 32 MiB of logical byte credit
and 20 million steps. On both targets the credit of a frame covers the state
its machine holds. The command accepts at most `compute.wire_bytes` per frame
(1 MiB by default). It reports
the first differing byte or the differing outcome for each pair and each
trace frame on stderr.
Input numbers start at one and byte offsets start at zero. It exits 0 when
all pairs and traces agree and 1 when any diverges. See
[freestanding compute parity](compute.md#freestanding-compute-parity) for the
outcome comparison.

## Checking packages

`hirsel check [package-dir]` checks a package and its tests and prints its
diagnostics ([PROG-7](diagnostics.md#prog-7-one-rule-one-site)). It exits 0
when the package is accepted, 1 when it has diagnostics, and 2 when the request
is invalid or the compiler could not finish the check. See the
[first-day test grant example](../FIRST-DAY.md#grant-a-capability-to-a-test) for
suite grants and per-test overrides.

At a workspace root, `hirsel check` checks every member in one session, including
the root package if present. `hirsel check --workspace [DIR]` requires a workspace
manifest in `DIR`, which defaults to the current directory. Name a member to
check it alone. Workspace requests follow the member order and exit rules under
[Workspace commands](#workspace-commands).

With `--json` it writes the [v2 envelope](#machine-output), with contract `read`. A refused
package sets `error.code` to `check_refused`. A request that cannot be made, or
a check the compiler could not finish for another reason, sets `error.code` to
`invalid_input`. A compiler resource refusal sets it to `compiler_resource_refused`,
with exit 2. `result` is null when the request could not be made. Otherwise it has these
fields:

| Field | Value |
| --- | --- |
| `accepted` | Whether every checked definition is accepted. The checked definitions are all those in the sources the request read; none is left out for being unreached from an entry. |
| `root` | The content root of the checked program. |
| `files` | The number of source files the request read. |
| `checked_definitions` | The number of definitions checked in the sources, including checks answered from cache. |
| `rechecked` | The number of bodies recomputed on this request. |
| `source_bytes` | The total size of the source files in bytes. |
| `image` | The identity of the library image the request loaded with `--image`, or null. |
| `native` | Null. `check` builds nothing. |
| `reachable` | Null. `check` does not walk a program from an entry. |

Refusals, compiler gaps and resource limits appear in top-level `diagnostics`.
The envelope's `next` lists deduplicated `explain` actions for catalogued rules
and a `fix` action when a single safe fix applies.

`hirsel check [package-dir] --against REV|live[:GROUP]` also plans the
package's schema against a [catalog snapshot](#store-commands) of a Store, as
`hirsel store rehearse --snapshot` does: the release built from the working
tree runs the planner `Migrate` runs on the snapshot and writes no store. The
package must be a Place. `--against` refuses `--metrics`, `--profile-front`,
`--inputs` and `--image`.

- **`REV`**: a Store written by the package at the Git revision REV of the
  repository that holds it; the package must be a Place there too. The command
  builds the release at REV from a copy of that revision's tree and has it
  declare its schema on an empty store and write that store's snapshot. It
  prints `schema: against a Store written at REV (OBJECT); exact only for a
  Store whose rows were all written there`, where OBJECT is the first 12
  characters of the object name REV resolved to. That snapshot has no rows, so
  a Store that holds rows written by earlier releases can be refused where
  this plan is accepted, and the plan reports no SE301 and reads and writes 0.
  A revision whose name is `live` or starts with `live:` is written by its
  full ref or object name.
- **`live[:GROUP]`**: the Store a served group writes, and the authority. The
  command asks the host of the workstation's default context (as `hirsel
  deploy` picks it) over its operator socket for the group's snapshot, which
  its serving place takes at its Store's head while it serves (`hirsel store
  snapshot --state DIR --group NAME`), before it builds anything. GROUP is a
  name, or `NAME@INCARNATION` to require the serving incarnation; with no
  GROUP, the group the context pins. It prints `schema: against the live
  Store of GROUP (incarnation N), taken at its head while it serves; this is
  the authority`. The snapshot holds each collection's row count, not its
  rows, so the plan still reports no SE301 and reads and writes 0. A host
  that does not answer the snapshot ends the check with the operator refusal
  (a cold group is `Conflict`, exit 2, naming its store directory; a deploy
  or backup in flight is `Busy`, exit 75; no listening host is
  `Unavailable`, exit 75).

It then prints the plan as `store rehearse --snapshot` prints it. It exits 0
when the plan has no refusal and as the release does when it has one
(nonzero). A Store of another platform (its format word or Describe version is
not this release's) has no plan: the check prints no report and refuses with
the release's `new store: ` text, which ends `no upgrade exists; this release
needs a new Store`, never as a schema difference (nonzero). It exits 1 when
a build has diagnostics, which are printed; 104 when the package is not a
Place; and 2 when REV cannot be read, or when no context is
configured or GROUP contradicts it.

With `--json` and `--against` the document's `result` has `against`, with the
`revision` as given and the `object` name it resolved to, or, for `live`, the
`group` and the `incarnation` the host answered for; and `report`, the plan's
text. `error.code` is `schema_refused` when the plan has a refusal,
`new_store` when the Store is of another platform,
`check_refused` when the working tree's package has diagnostics,
`reference_refused` when the package at REV has diagnostics or its release
writes no snapshot, `not_a_place` when the package is not a Place, and the
operator refusal's class when the host does not answer the snapshot.

`hirsel fix [package-dir] [--maybe] [--placeholder]` applies the fixes of a
package's diagnostics to its files and checks it again, as
[Applying fixes](diagnostics.md#prog-7-one-rule-one-site) specifies. It applies
`safe` fixes only. `--maybe` also admits `maybe` fixes and `--placeholder` also
admits `placeholder` fixes. It writes only source files of the workspace's own
packages. Each round is a whole `check` request that reads the files again.
The command exits as `check` does for the files it leaves.

With `--json` it writes the v2 envelope with contract `execute`. The outcome
effect is `committed` when a file was written and `none` otherwise. `result`
is `{ check, fix }`: `check` is the `check` result of the last round, and `fix`
is the applier's report.

## Building packages

`hirsel build [package-dir]` checks a package, walks it from its entry and
builds the output its options select. It checks every definition in the
package's sources and in the sources of the packages the request supplies,
whether or not the entry reaches it, and a refusal of any of them refuses the
build: the build accepts exactly the sources `check` accepts, apart from the
package's tests, which only `check` and `test` read. `run`, `dev` and every
other command that builds follow the same rule. It exits as `check` does, and
2 when the build stopped after an accepted check.

To build a target-specific C archive, generate the header with `hirsel inspect . --foreign-header MODULE`.
See [One program, several platforms](../building.md#one-program-several-platforms) for the recipe.

With `--json` it writes the [v2 envelope](#machine-output), with contract `execute`. The outcome kind is
`Built`, with effect `committed` when the build delivered its output and `none`
otherwise. A refused package sets `error.code` to `build_refused`. A request
that cannot be made, a check the compiler could not finish, or a build that
stopped for another reason sets `error.code` to `invalid_input`. A compiler resource
refusal sets it to `compiler_resource_refused`, with exit 2. `result` is null when the request
could not be made. Otherwise it has the fields of the `check` result, with
these differences:

| Field | Value |
| --- | --- |
| `native` | The delivered output: its `executable` path, `identity`, `address`, `revision`, link counters and placement. Null when the package was refused or the build stopped. |
| `reachable` | The walk from the entry: `bodies`, `declarations`, and the first stop of each refused definition as `first_stops`, counted by construct in `census`. The walk decides what is built, never what is accepted. |

A source executable build writes its [debug bundle](../debug-bundle.md) to the
output path with `.hirsel-debug` added. Use `--no-debug-bundle` to request the
executable alone, including for each executable selected by `--workspace`.
The code revision identifies the same executable in either mode.

`hirsel build --recipe HASH --json` builds from a published recipe without
checking source. Its `result` is `{ accepted, native }`.
`hirsel build --emit recipe --json` publishes the recipe and does not build.
Its outcome kind is `Published` with effect `committed`, and its `result` is
`{ recipe }`, the recipe's hash.

### Workspace commands

`hirsel check --workspace [DIR]`, `hirsel build --workspace [DIR]` and
`hirsel test --workspace [DIR]` run the
request across the workspace whose root manifest is in DIR, the
current directory by default, in one compiler session. A DIR without a
workspace record is refused. The members are the root's `members` in the
order listed, after the root itself when its manifest also has a package
record ([packages](packages.md#4-workspaces)).

Each member is checked, built or tested with the same options as a direct
request on `DIR/MEMBER`. A
build delivers its executable to `program` in the member's directory. A
member's outputs are the same bytes as that member's request alone, on any
number of jobs. The members share the session's exact derivations, so the
parse, resolution and materialized instances of a package that several
members supply are made once, and their check, instance walk, code generation
and link run on the `HIRSEL_JOBS` threads at once.

`hirsel test --workspace --exact DEFINITION` routes each fully qualified definition to
its workspace member by package name and major version. Repeat `--exact` to select tests
in one or several members. Repeating a definition selects it once. Members with no
requested definition are skipped. The command refuses malformed paths, unknown definitions,
and definitions outside the workspace. With or without `--workspace`, an `--exact`
definition that exists but is not a test of its package is refused with status 2, naming
the selector. `--locked` checks the same workspace lock as a package-directory invocation.
`--filter TEXT` selects the tests whose definition path contains `TEXT`. Repeated `--filter`
options select the union: a test is selected when its path contains any of them, and a test
that several match is selected once. `--filter` applies to each member and intersects with
`--exact`. A member with no matching test instances is skipped and shown as `skipped: no
matching test instances`; if no member runs a test or refusal case under `--failed`, execution
exits 2. Each filter must match a checked test allowed by the exact selectors, before failure
history is considered. A filter that matches no such test in any
member, or in the one package of a direct invocation, is refused with status 2 naming that
filter, whether or not the other filters match. A direct invocation refuses before it runs
any test. A workspace refuses after its members have run and reported. To select one
package, pass its directory to `hirsel test`.

The command prints each member's standard output after a line `== MEMBER`,
and its standard error, in member order. `test` runs each member's tests
after printing its output, one member at a time. A member that fails, or
whose request panics (status 101), leaves the others to finish. A last line
on standard error, `hirsel: members that failed: MEMBER (exit CODE), ...`,
names each member that exited nonzero, and the command exits with the first
such member's code, or 0.

`hirsel test --workspace --list` lists every member in manifest order and gives a
reason for each skip. `--json` writes one document with `mode: "list"` and a
`members` array. Each row has a directory path in `member`, a `status`, and
a `tests` array. Skipped rows give a `reason` of `no_test_suite`, `not_selected`
or `no_matching_tests`. A member whose listing fails has status `failed` and an
`exit_code`. Diagnostics go to standard error. Listed members have status `listed`.

`hirsel test --workspace --json` writes one document with `mode: "run"`,
an overall `passed` boolean, and a `members` array in manifest order.
Completed members include the same `tests`, `summary` and optional coverage or
reach report as a package run. A passing test row with `source: "executed"`
records a fresh pass. A row with `source: "cached"` records a reused pass.
Each member has a `member` path and a `status` of `passed`, `failed` or `skipped`. Passed
and failed members give an `exit_code`. Skipped members give a `reason` of
`no_test_suite` or `not_selected`. Skipped members and members that fail
before reporting any verdicts have an empty `tests` array. The exit code
and standard error follow the workspace rules above.

Workspace JSON is available for tests. It cannot be combined with
`--explain` or `--link-only`. `--workspace` refuses
`-o`, `--entry`, `--recipe`, `--inputs`, `--against`, `--emit`,
`--metrics`, `--manifest`,
`--logical-charge-report` and `--coverage-out`, which
name one package or one output.

### Library sources

`--libraries ROOT` names a library root: `ROOT/core`, `ROOT/std` and, under
`ROOT/programs`, toolchain package sources. `--source-core` and `--source-std` check core
and std from those sources, from `./core` when `--libraries` is absent. Every command that
resolves a package (`check`, `build`, `run`, `test`, `inspect`, `lock`, `update`, `remove`,
`pack`, `vendor`, `publish` and the others that take `--libraries`) binds toolchain packages by one rule:

- A toolchain package the closure binds, whether a member's `Toolchain` dependency or a
  published library's toolchain binding, resolves to `ROOT/programs/NAME` when that
  directory exists, with its path dependencies there. Only a package the root does not
  hold resolves to the installed copy. `ROOT/programs/hirsel.hcfg` names its source
  workspace; without one, the packages `ROOT/programs` holds form it.
- A held package that cannot stand in for the binding is refused, naming the package and
  the reason, and the request exits 2: a directory without a readable package manifest,
  a manifest of another package or another major, or a path dependency on a package the
  toolchain does not supply. The installed copy never answers in its place.

A package supplied this way keeps its toolchain lock row and is not a workspace member.

### Request settings

`hirsel check`, `hirsel build`, `hirsel test` and `hirsel run` take
`--show-settings`. The command prints its decoded settings and exits before
reading package sources, resolving dependencies, or opening the stores. The
preview includes the target, engines, profile, explicit grants, lock mode,
paths and launch settings selected by the command line and user configuration.
Settings determined by the package or the selected entry are resolved when the
command runs. `--json` puts the same settings in the CLI envelope's `result`.
The build preview accepts native targets.

## Native build options

`hirsel run` uses a temporary executable in the request's store by default.
Pass `-o PATH` to keep the executable at a specific path. Linked executables
never enter the content store. `hirsel build` and `hirsel run` keep the
executable and detached debug file in a link slot, `links/<link key>` inside the
content store directory, and deliver a reflink of it, or a copy where the
filesystem has none. A build keeps its 8 most recently used link slots and
removes the rest. A slot that fails its check is linked again. `hirsel test` links
each test into the request's temporary directory and keeps no image. The content store is `hirsel/store` under an
absolute `$XDG_CACHE_HOME`, or `$HOME/.cache/hirsel/store` if only `$HOME` supplies
an absolute path. A build that needs the user cache refuses if neither path is
available. An absolute `HIRSEL_CACHE_DIR` replaces that path. Every command
that reads `HIRSEL_CACHE_DIR` refuses a relative value with
`HIRSEL_CACHE_DIR must be absolute`; it never resolves it against the working
directory, so `cache clean` and `cache gc` act on the same tree wherever they
run. An explicit
`--store DIR` selects a request store. A build keeps checked code objects in
packs that a MAC under the user's store key vouches for. The key is
`hirsel/store.key` under an absolute `$XDG_STATE_HOME`, or
`$HOME/.local/state/hirsel/store.key`, created on first use. A cache directory
copied from elsewhere fails its MAC and is a miss.

A module build (`--emit module`) also keeps each unit's native object in the
content store, with the cleanup objects it requires, so any later build takes
the unit without compiling it. The key is the unit's CoreIR body, its emission
shape, its builtins, its static values, the view contracts it imports, and the
emission environment: compiler identity, runtime ABI, engine library, target,
backend, optimization and the other codegen options. A unit whose record,
object or any cleanup object is missing or fails its check is compiled again.
The units a build compiles run on `HIRSEL_JOBS` threads, or one per available
CPU when it is unset. The module is the same bytes on any number of threads and
with any of its units taken from the store. These records take no size bound
or eviction rule of their own: they stay as long as the content store keeps
them, and one it has removed is a miss, never an error.

### Structured execution

The entry runs in the same process group as `hirsel run`. A foreground SIGINT or
SIGQUIT reaches the entry directly. The CLI waits for the entry to finish handling it.
A SIGHUP or SIGTERM directed at the CLI is forwarded to the entry. If the CLI dies,
Linux kills the entry through its parent-death signal. On macOS the native entry watches
the CLI's exit before acquiring its grants.

The CLI reaps the entry and returns its exit code, or 128 plus the signal number if a
signal killed it. The plain command also reports a nonzero outcome on stderr.

With `hirsel run --json`, redirect guest stdout to file descriptor 3 and guest
stderr to file descriptor 4. Standard output carries one JSON document with
the guest exit code or signal.

### Rebinding a local directory

`hirsel run DIR --rebind-dir PARAM=ABS_PATH` replaces the root of an existing
manifest `Dir`, `ReadOnlyDir` or `InstalledDir` grant for the named parameter of the checked
entry. `hirsel test DIR --exact DEFINITION --rebind-dir PARAM=ABS_PATH` does the
same for one checked test, using that test's effective manifest grants.
Repeat the flag for distinct parameters. The first `=` separates the parameter
from an absolute path to an existing directory.

Rebinding preserves slot order and read/write rights. It cannot add a grant,
replace a scoped or simulated slot, or replace a directory supplied by a
`--fixture`. Fixtures for other parameters and separate Exec and Foreign
approvals keep their usual rules. Omitting the flag uses the manifest unchanged;
rebinding does not write the manifest or lock.

The CLI reports `definition`, `parameter`, `old_root`, `new_root` and `rights`
(`read_only` or `read_write`) on stderr, or under `result.rebindings` in local
JSON. Test repro commands retain the explicit flag. `test --explain` reports
the rebound plan as live, with no pass key. Its snapshot ID identifies the
local plan and is not saved for `--since`.

Rebinding requires local execution (or a local test explanation); it is not a
workspace, remote, replay or export option. The launcher opens the new root for
each execution. Rebound runs do not reuse a request record or executable image,
and rebound tests neither reuse nor publish a cached pass. The replacement
path is not embedded in the executable or sent to a shared cache.

### Remote cache

A build or test request can also read a remote cache, configured in
`$XDG_CONFIG_HOME/hirsel/config.hcfg` (default `~/.config/hirsel`):

```hcfg
user_v1.Config(
    routes: [],
    cache: Some(Remote(url: "https://cache.example.test", trusted: ["<64 hex digits>"],
        trusted_checkers: ["<checker public key, 64 hex digits>"],
        trusted_testers: [Tester(key: "<tester public key, 64 hex digits>", tier: Sentinel)],
        signing_key: Some("/path/to/builder.pk8"),
        verdict_epochs: [],
        settings: Some(RemoteSettings(record_bytes: Some(268435456),
            blob_bytes: Some(1073741824), work_bytes: Some(2147483648))))),
)
```

Every configured remote requires a transfer policy. [`host.remote.record_bytes`](../launch-settings.md#host-remote-record-bytes) bounds each
record. [`host.remote.blob_bytes`](../launch-settings.md#host-remote-blob-bytes) bounds each blob and the entries of each pack a
request writes, so a whole std side. [`host.remote.work_bytes`](../launch-settings.md#host-remote-work-bytes) bounds the entries one
lookup receives (a record and its blobs, or a whole std side) and each catalog
and pack index. All three are positive and `work_bytes` is at least
`blob_bytes`. The same limits apply to reads and uploads. A size refusal does
not mark the endpoint down.

An unknown field in the `Remote` record is an error. The remote is a depot of
`.hpack` packs in their signed form, in namespaces: `m/`, the main one, and
`e/<namespace>/`, a pull request's. A remote without `namespace` reads and
writes `m/`; with `namespace: Some("<repo>/<pr>")` it writes
`e/<repo>/<pr>/` and reads it and `m/`. A namespace is one or more segments
of letters, digits, `.`, `_` and `-` separated by `/`. Each namespace holds
`p/<sha256>`, a pack named by the SHA-256 of its bytes, and
`c/<key id>/<scope>`, a builder's catalog of its packs, where a key id is
`hirsel.builder-key.v1` over the public key and the scope binds the store
version, the verify domain `host:<triple>:<compiler>` and the namespace. A
pack's `AUTH` section holds one Ed25519 signature per signing key over
`hirsel.pack.v2\0` and the root of the pack's head and index, which carries
every entry's SHA-256; a reader requires exactly the keys it lists, so a pack
is refused when any signature fails. The ML-DSA-87 algorithm tag is reserved
and refused. A pack of an older format is refused. An HTTP depot answers `GET` with `Range` (206), tags a catalog
with an `ETag` and answers `If-None-Match` (304), and refuses with 412 a `PUT`
whose `If-None-Match: *` or `If-Match` does not hold. The trust rules:

- A catalog or pack index is used only when a key in `trusted` (or, for
  package images, `trusted_checkers`, or for test passes, `trusted_testers`) signed it.
  A pack is used only when its every entry is a record, or a blob named by its own SHA-256. `trusted` is
  empty by default, so a remote with no listed key is never read. Every entry
  is checked against its signed SHA-256 before it is kept. A received record is
  kept in the local store under the builder's key id and checked again on every
  read; removing a key from `trusted` withdraws every record it signed.
- On its first local miss a request reads every listed builder's catalog at
  once, asking with the tag of the copy it kept, then the index of each pack it
  has not kept, by a ranged `GET`. A name no catalog lists then costs no
  request, and a request whose catalogs are unchanged asks only for them. A hit
  fetches its entries by ranged `GET`s, those of one pack close together in one
  range.
- The Depot carries release std sides (the side's records and blobs, in
  one pack), object records (release program parts and the unit objects of a
  development build), Cranelift development instances, package images and signed test
  passes. No kind exists for an executable, coverage or a `.hirsel-mod`
  ([PACK-1](packing.md#pack-1-trust));
  a coverage build and a program with foreign grants (FFI-8) neither read nor
  write the remote.
- A key may appear in only one of `trusted` (builders), `trusted_checkers` and
  `trusted_testers`. To publish test passes, list the public key for `signing_key`
  in `trusted_testers`. Its catalog scope hashes the store version, verify
  domain and namespace under `hirsel.depot-verdict-scope.v2`.
- Each tester is listed at a trust tier: `Ephemeral` (T1, pull-request
  runners), `Sentinel` (T2, main CI and Sentinel) or `Release` (T3, the
  offline release root). A pass a host records for itself is `Local` (T0)
  and never travels as such: an upload seals it by the signing key at the
  tier of the namespace it is written to, `Ephemeral` in `e/` and `Sentinel`
  in `m/`, resting on that tester alone. A reader counts a received pass only
  when its tester is still listed at the pass's tier or above, and the tier
  is at least its own session's (`Ephemeral` with a namespace, else
  `Sentinel`). Demoting a tester withdraws every pass it sealed above its new
  tier. The depot server maps each credential to the namespaces it may
  write; the client's claim is checked against the reader's list, never
  trusted.
- `verdict_epochs: [VerdictEpoch(domain: "host", epoch: N)]` raises the
  verdict epoch of a verify domain (`host` for every native test, or a
  tool's `tool:<name>-v<N>`). Every pass key folds its domain's epoch, so a
  raised epoch misses every verdict recorded before, at once, with nothing
  deleted. An epoch only rises.
- An installed native recipe may share a determined test pass or a complete
  `--laws` observation. The reader derives the execution key from its own plan.
  It checks the original tester, every contributing builder and checker in its
  original role, and each evidence blob's SHA-256, byte length and decoded
  observation mode. It can try another listed tester if one pass is inadmissible.
  A received pass stays under its tester's key ID. Reusing it publishes nothing.
  Driver links use host-local pass records. Coverage, diagnostic recording,
  sweeps, corpus runs and replay do not share passes through the Depot.
- A package image record ([packages §10](packages.md#package-images)) is keyed
  by the image key. Its payload is the image root and the list of
  **contributors**: the builder of every received image the signer's own check
  rested on. Its blobs are the image's pages. The signature says that the
  signer's checker accepted the package in the environment the key names. A
  checker that lies can make refused source build, so this is a separate
  trust: the record is used only when its signer and every contributor are in
  `trusted_checkers`, which is empty by default. A key in `trusted` alone
  grants nothing for images, and a key in `trusted_checkers` alone grants
  nothing for the other kinds. Every page is checked against its digest and
  the root against the format before the image is opened. The local store keeps
  the received record and its page blobs under the signing checker's origin. Removing a key from
  `trusted_checkers` withdraws every image it signed or contributed to and
  every local result derived from one.
- A builder signs only images its own checker produced. An image checked over
  a received image names that image's builder and contributors among its own.
- For a private HTTP depot, set `read_auth` for catalog and range GETs and
  `write_auth` for pack and catalog PUTs. Each takes
  `Some(Bearer(Environment("VARIABLE")))` or `Some(Bearer(File("/path/to/token")))`.
  An omitted field sends that method without credentials. Bearer credentials
  require HTTPS or loopback HTTP. Authenticated requests do not follow redirects.
- The client verifies the catalog's signature and every listing before replacing
  its cached copy. A failed refresh preserves the verified copy for reads.
  Only a verified catalog with an ETag, or an explicit 404, allows a conditional
  catalog write.
- Without `signing_key` the remote is read-only. With it, the request writes
  what it built itself when it ends, in the background: the entries its own
  catalog does not list yet, as new packs, then the catalog extended by a
  conditional write, read again and retried when another writer moved it
  first. A request that exits waits for its writes up to [`host.remote.drain_s`](../launch-settings.md#host-remote-drain-s)
  and drops the rest; a request `hirsel serve` answers never waits for them. A
  401 or 403 on a write stops the request's writes and none of its reads. A
  received record is never signed again.
- Received records never enter `keys/`. The launcher and the runner host open no
  remote, so they reuse only mappings this host produced, and an executable
  linked over received content is stored under a link key apart from one
  linked over none. A recorded request answer names the builders and checkers
  whose records it rests on and is reused only while the request trusts every
  one of them. Withdrawing a key, or an `--offline` or `--frozen` request that
  skips the HTTP endpoint, makes the request build again.
- A transport failure or a 5xx answer pauses requests to that remote for [`host.remote.down_s`](../launch-settings.md#host-remote-down-s);
  no other answer does.
  [`host.remote.requests`](../launch-settings.md#host-remote-requests) bounds the requests in flight to the remote:
  the listed builders' catalogs, and the ranges of one lookup, are asked for at once.
  [`host.remote.connect_s`](../launch-settings.md#host-remote-connect-s) bounds connection setup and
  [`host.remote.read_s`](../launch-settings.md#host-remote-read-s) bounds each read. The request binds these settings
  before connecting. A scoped `--set KEY=VALUE` supplies a field omitted in the file.

#### Portable compilation cache

A CI job can set the private user configuration's `cache.url` to
`file:///absolute/path` under a job-private parent directory. The build reads
and writes the same packs and catalogs there as at an HTTP endpoint, reading
ranges by `pread`; a write holds the directory's `.lock`. A file endpoint
makes no connection, so an `--offline` or `--frozen` request still reads and
writes there; such a request skips an HTTP endpoint.

To carry a cache between jobs, run `hirsel cache export DIR` and save DIR
(for example with the Actions cache). A runner whose configuration lists the
builder in `trusted` reads it like any depot: every catalog, index and entry
is checked against the builder's signature again, so a damaged or foreign
directory only misses.

`hirsel cache info --json` reports in `result` the depot form (`hpack`), the `file://`
depot directory, the store version, compiler identity and host that scope its
catalogs, the trusted builder IDs, trusted checker IDs, the signer ID and the
transfer limits. It includes the compiler store path, capacity, and an
`export_key` and `restore_prefix` for CI.

The user cache keeps three directories, and `cache stats`, `gc` and `clean`
cover each: the compiler store with its package images (`store`, or
`HIRSEL_CACHE_DIR`), fetched packages and each registry's verified state
(`packages`), and guest archives assembled from package sources
(`guest-archives`). Nothing else under the cache is Hirsel's.

`hirsel cache stats [--json]` reports, under `store`, the capacity and the
allocated bytes of the whole store; the packs' allocated bytes, counts, and
stored bytes and entries by kind and origin per generation; and the count
and allocated bytes of the package images (`images`), library products
(`products`) and slab hosts (`slab`). Under `packages` and
`guest-archives` it reports each directory's files and bytes.
`hirsel cache gc [--max-bytes N | --capacity N]` rotates the pack generations
synchronously, evicts package images until they fit their own capacity,
then evicts package images, library products and slab hosts together until
the whole store fits its capacity, and evicts guest archives until they fit
theirs, each least recently used first, and prints bytes freed. First it
sweeps the test pass cache: a key's run lock (`locks/<key>`) that no run
has taken for 90 minutes and none holds is unlinked, and a dispute expires
after 30 days, the oldest first past 4096. An expired local dispute takes
this host's record of its key with it, so the contradicted pass is never
served again, while received records of the key are; an expired remote
dispute serves that tester's record of the key again. It prints how many
locks it swept, disputes it expired and disputes still held, when any. Every use
of an image, product or slab host marks it used, at most once a minute,
since a read alone sets no time a `relatime` or `noatime` filesystem keeps.
It never evicts an entry a running Hirsel process has open; an evicted
image or product is checked, and an evicted slab host or archive linked or
assembled, again when next used. It collects no fetched package, which a
lockfile may pin.
The store's capacity bounds the whole store, packs, link slots and running
processes' scratch included, which `gc` does not evict; the packs'
generations also rotate within it. The store root records its capacity in
its `FORMAT`, and every process opening the store, commits' trim-on-write
included, obeys that record whatever its own configuration says. A new
store records `store_capacity_bytes` from the user configuration of the
process that creates it (20 GiB unless set); `hirsel cache gc --capacity N`
records `N` and then collects to it, and is the only way to resize a store.
A store root whose `FORMAT` names an older store format is rebuilt empty by
its next open, keeping a Buck2 bootstrap cache; `gc` and `clean` refuse one
naming a newer format.
`image_capacity_bytes` is a tighter bound on the images alone, applied
first, and separately bounds the guest archives (10 GiB unless set).
`--max-bytes` overrides all of them for this invocation. `gc` collects only
a compiler store and refuses any other directory. In a store root whose
`FORMAT` holds the current store format, `gc` removes dead names first (a
symlink itself, never its target) and prints how many and their bytes. A
Buck2 bootstrap cache placed in the root (`v1/`) is left alone and still
counts against the capacity. Debug test reports also count against the
capacity but are not evicted; `gc` reports their protected bytes and any
remaining excess.
`hirsel cache gc --test-reports [--test-cache DIR]` releases finished or
abandoned debug reports in the selected test cache (the default compiler
store if no directory is given). It reports the count and bytes removed and
the count and bytes skipped because their invocations are active. It does
not run the ordinary sweep and cannot be combined with `--max-bytes`.
`hirsel cache clean` checks every directory before it removes anything,
and refuses, naming the first offending path and changing nothing, unless
each is Hirsel's. It renames the compiler store aside and removes it unless
it holds test reports, in which case it removes the other store entries in
place so the report paths remain valid. It cleans only a directory that is
a compiler store: the root is a directory,
not a symlink, and either `FORMAT` in it is a regular file, not a symlink,
holding exactly `hirsel store 1` and a newline, or `FORMAT` is absent or
empty and every entry in the root is one the store writes (`bytes`,
`packs`, `tmp`, `links`, `slab`,
`support`, `code-store`, `products`, `images`, `locks`, `disputes`,
`tapes`, `test-reports`). A directory that holds anything else without the current `FORMAT`,
or any non-empty `FORMAT` other than `hirsel store 1` and a newline, is
therefore never removed. It refuses if a Buck2 bootstrap cache is inside
the compiler store, or while another Hirsel process has the store open.
It removes every fetched package and guest archive, and keeps each
registry's verified state: the checkpoints the package store trusts.
`cache export DIR [--max-bytes N] [--older-than D]` selects signed packs in
most-recently-used order from the configured file depot. The byte limit
includes catalogs. D takes a duration in seconds, minutes, hours or days
(`s`, `m`, `h`, `d`). The destination must be absent or empty. The exporter
can merge and re-sign small packs belonging to its signing key. It preserves
other builders' signed catalogs and immutable pack bytes.

`cache verdict get --domain DOMAIN --key HEX [--config HEX] [--tier TIER] [--stdout FILE] [--stderr FILE] [--test-cache DIR] [--offline] [--no-cache-write] [--json]`
looks up a verified positive `VerdictRecord` for `DOMAIN` (`host:<triple>:<compiler>`
or `tool:<name>-v<N>`), 64-hex-digit `KEY`, and the current configured
`verdict_epochs` value for `DOMAIN`. It exits 0 on a verified hit (writing
standard output/error evidence to `--stdout`/`--stderr` when given) and 1 on a
miss (`error.code: verdict_missing` and `result.hit: false` in JSON). On a JSON hit,
`result.hit` is true and `result.outcome` contains the verdict. When `--tier` is above `local`, only signed remote verdicts from testers
still listed at that tier or above are eligible; `--no-cache-write` verifies
remote verdicts in memory without writing to disk.
`cache verdict put --domain DOMAIN --key HEX --outcome JSON [--config HEX] [--wall-ms MS] [--stdout FILE] [--stderr FILE] [--tier TIER] [--test-cache DIR] [--offline] [--json]`
records a strictly positive verdict (`Passed`, `Exhaustive`, `Proved`,
`RefutedExpected` with non-empty label, or `Sampled` with `seeds_lo <= seeds_hi`)
in `--test-cache` (or the user store) and publishes a signed `.hpack` verdict to
the configured tester depot when `--tier` is not `local`. Negative or unclosed
outcomes and tier claims unsupported by the active tester signing session are
refused. Its JSON reply reports `result.stored` on success.

Use the `result.cache_key` returned by `hirsel -C DIR cache info --json` verbatim
as the Actions cache key. The command discovers the workspace containing DIR.
It returns null when the workspace, its lock, or builder identity is absent.
The lowercase SHA-256 digest binds the depot form, store version,
sorted builder IDs (trusted keys plus the signer), sorted trusted checker IDs, compiler identity,
host triple, installed receipt's archive SHA-256 (null for a local compiler),
sorted target set, build-settings fingerprint, and SHA-256 of the exact
workspace lock bytes. The default target is the host. Pass repeatable
`--target TRIPLE`, `--backend ENGINE`, `--opt-goal speed|size`, `--release` and build `--set KEY=VALUE`
choices to describe the job. Settings cover the backend, release mode,
root limit, native instance limit, stack reservation, Place allowance and recording, including
the workspace members' declared launch settings. An ordinary source edit
with unchanged lock and settings preserves the lookup key. Each record's
compilation key still decides each hit.

Transfer package
dependencies separately as a closure archive: `hirsel vendor info --json`
gives `result.key`, `hirsel vendor --archive FILE` saves the locked closure and
`hirsel vendor import --archive FILE --package-store STORE` restores it
into a new store ([Packages §7](packages.md#7-package-archives-fetching-and-the-store)).
Skip dependency caching when `vendor info` reports a `result.skip` reason.

Native binaries from both backends include `.eh_frame` unwind
information. Native executable builds write detached DWARF. On ELF,
`--debug-lines on` also embeds DWARF in the executable. On macOS, keep the
UUID-matched `.dSYM`. Failure positions are available in either mode.
The native unwind records mark where a stack walk ends at a fiber boundary.

Native commands default to the compiler host's target. Use `--target` for a
different target.

Installation discovery uses the running compiler's filesystem path. If the
image is anonymous or its path has been deleted, Hirsel refuses with
`compiler was launched from an anonymous file with no install prefix`.

Register the host runtime with `core-product --install` or
`std-product --install` by passing `--link-kit DIRECTORY` alongside
`--runtime ARCHIVE`. The installed compiler links user programs with the
copied kit and a bundle-relative recipe. Installing the std product for a
target also compiles its release std to machine code, so release builds over
the installed std compile only the program. `std-product --store
CACHE --target TRIPLE` (or `--image IMAGE --target TRIPLE`) does the same for
that product's image and target.

`--logical-charge-report FILE` selects the installed charge observation
runtime for the build's target and recording mode. Product installations
register these archives with `--observed-runtime ARCHIVE` and
`--observed-recording-runtime ARCHIVE`. An explicit `--runtime` must name a
charge observation archive.

An `--offline` or `--frozen` request reads, offers and uploads nothing over the network: its
transport permission ([packages §8](packages.md#8-hirsellock)) is absent, so an HTTP remote cache
is skipped for that request as if none were configured, with no connection attempt, no name
lookup and no endpoint marked down. A `file://` remote cache needs no transport and is used as
in any other request.

## Resident compiler

`hirsel serve` keeps one compiler process per user and toolchain. That
process answers `check`, `build`, `run` and `test` requests from every directory and
store, and keeps in memory the state those requests derive from unchanged
inputs, shared between working copies of the same sources. A toolchain is
named by the linker identity and physical path of its compiler executable.
Separate installations of the same compiler build have independent servers. The process listens on `<toolchain>.sock`
in a directory private to the user and holds `<toolchain>.lock` there while
it runs. It uses `hirsel/` under an absolute `XDG_RUNTIME_DIR`, or under
the host's private per-user runtime directory when available. Linux uses
`/run/user/<uid>` and macOS uses the system's per-user temporary directory.
If neither root is available, it uses `/tmp/hirsel-<uid>`.

`hirsel check`, `hirsel build`, `hirsel run` and `hirsel test` send their
request to their toolchain's resident compiler by default, starting one when
none runs. `--workspace` runs its members in its own workspace session,
`test --remote` dispatches to a remote runner without local compilation, and
structured `run --json` runs in the client process for its guest descriptors;
`test --fixture` routes through the resident as an ordinary `test` session.
Routing `check` through the resident does not change the received-image rule:
`check` reads no received package images. A resident compiler runs the request
on the same path a one-shot compiler takes, with the client's arguments,
working directory, environment, umask and standard streams, and then restores
its own. Its output is byte-identical to a one-shot build. A `run` request's
program runs in the client process, under the client's terminal and signals.

After an accepted upload, `test --remote` uses the Runner's
`Hirsel-Custody-Remaining-Ms` response header to bound polling and artifact
downloads. A peer that omits the header gets the historical 30-minute client
wait. An invalid header fails the protocol and triggers best-effort authenticated
cancellation.

Set `HIRSEL_NO_RESIDENT=1` to compile in-process without contacting or
starting a resident compiler, or `HIRSEL_NO_RESIDENT=0` to require the
resident compiler (starting one if needed) even in detected automation or
sandbox environments; any other value fails the request with status 2. When
`HIRSEL_NO_RESIDENT` is unset, Buck2 actions (`BUCK_SCRATCH_PATH` or
`HIRSEL_TEST_CWD`), CI environments (`CI`) and ephemeral sandboxes without a
private per-user runtime root do not auto-start a daemon.

A `test` request is a session on its connection. The compiler checks and plans the
request under [PROG-4](programs.md#prog-4-tests), reads recorded passes, and hands
the client the launches to execute. The client runs those tests under its environment
and execution deadlines. It returns their output and observations.
The compiler publishes complete passes under the execution lock, reports rows in request order and folds the observations when the session
ends. A one-shot `test` uses the same planner and runner. Closing the connection drops
the session.

Add `--watch` to a local `check` or `test` to run it once and then repeat
it when a source or manifest it reads changes. File discovery follows the
request's package and source inputs. A save that leaves every source token
and its location unchanged skips the next run. A newer edit cancels the
outstanding request. Checks and tests reuse their usual caches. With
`--json`, each completed request writes its own envelope. Ctrl-C ends the
watch session with status 130.

If the connection ends before the compiler answers, or if the server restarts
in place or exits because its executable was replaced on disk, a retryable
routed request (`check`, `build`, or `run` without `--code-store`, `--cc`, or
`--grant Foreign=...`) reconnects to the resident compiler, starting one if
needed, and retries compilation once without falling back to one-shot. A `test`
request or a request that can publish to a durable code store or invoke a
custom linker reports the lost answer. The client starts a `run` program after
receiving the complete launch answer.

A compiler reads a few variables once, when it starts:
`HIRSEL_MEMORY_LIMIT`, `HIRSEL_GUARD_ORACLE`, and `HIRSEL_LLVM_EXPERIMENT_BUILD_ID`, and the
dynamic loader's own: every `LD_*` and `DYLD_*` variable and `GLIBC_TUNABLES`, such as
`LD_LIBRARY_PATH` or `LD_DEBUG`. Builds with developer diagnostics enabled also
read `HIRSEL_LLVM_NO_FACTS`, `HIRSEL_LLVM_PARTITION_INSTRUCTIONS`, and
`HIRSEL_DEBUG_FORCE_ICE` at startup.
A resident compiler refuses a request
whose digest of those variables differs from its own, and a request from
another toolchain. The client then compiles in its own process, and the
server keeps serving. A server re-reads its executable's identity for each
request, refuses the request and exits once the file holds another
toolchain or is gone.

A tool a compiler starts for the user (`ld.lld` for compute, the link editor, `llvm-ar` and `llvm-objcopy`) runs under a limit the compiler
sets in it, never one it inherits by accident. On Linux that is the
compiler's own memory limit (`HIRSEL_MEMORY_LIMIT`, 4G when unset), set as
the tool's soft `RLIMIT_DATA` when it starts. On macOS the compiler's limit
is its own allocator's arena, which a tool does not share, so a tool runs
with no memory limit. A tool writes no core file. A tool the limit stops
fails the build with the memory-limit refusal in place of its own output,
such as `memory limit 4G reached (HIRSEL_MEMORY_LIMIT); ld.lld ran out of
memory`, or `... ld.lld could not start a thread` when the limit refused a
thread's stack. The compiler itself stayed within its limit, so the build
fails with its usual status, not 71. Any other tool failure reports the
tool's exit status or signal and its standard error.

If the compiler reaches its own limit during `test --workspace`, it exits 71
and prints the workspace member and phase in progress to standard error, if
known. It does not emit a completed JSON test verdict.

A request that panics fails alone: its client is answered with status 101,
and the server drops every remembered derivation, since the request may
have left one half made, and serves the next request. After each request,
the server releases the derivations its working set last used before its
previous request. Its memory budget derives from the memory limit
(`HIRSEL_MEMORY_LIMIT`, or the lower limit the server inherited): before and
after each request it evicts least recently used working sets until its
resident memory fits [`host.compiler.resident.budget`](../launch-settings.md#host-compiler-resident-budget),
sparing the working set being served or just served. During a request,
[`host.compiler.resident.pressure`](../launch-settings.md#host-compiler-resident-pressure)
triggers eviction of the other sets. Both thresholds bind at server startup
and must fit the inherited limit. An exact memo entry shared by several sets
stays cached while any retained set owns it. After a request, the server
drops least recently used links until the saved object and image bytes fit
[`host.compiler.resident.remembered_links`](../launch-settings.md#host-compiler-resident-remembered-links).
An evicted link rebuilds from its inputs. The server returns free allocator
pages after [`host.compiler.resident.collect_after`](../launch-settings.md#host-compiler-resident-collect-after)
without a request. It exits after [`host.compiler.resident.idle_exit`](../launch-settings.md#host-compiler-resident-idle-exit)
without a request once all launched clients disconnect. `hirsel serve --stop`
stops the toolchain's server.

The server serves one request at a time and queues concurrent clients in
arrival order until the running request ends; queued clients are not refused
for waiting and do not fall back silently to one-shot. Clients that disconnect
while waiting are dropped from the queue. `hirsel serve --stop` is answered at
once and stops the server once the running request ends.

Neither a one-shot compile nor a resident compile imposes a default CPU-time
kill, so long `test` and `build --release` runs complete identically under
`HIRSEL_MEMORY_LIMIT` and `--test-timeout`. A client may set
`HIRSEL_RESIDENT_CPU_SECONDS` to a positive whole number of seconds to bound
one request's process CPU time, every thread's (any other value fails the
request with status 2). Time a request spends waiting, on its client, a test
launch or a linker, does not count. A request that passes its explicit budget
before it is answered is stopped: its client reports the budget on its standard
error and exits with status 71, the memory limit's status, and is not retried.
The server also drops a newly accepted connection that sends no request within
one second, drops a `test` session if its client disconnects, and recycles in
place if a non-test client disconnects before its request is answered. When
recycling in place, the server notifies queued clients to reconnect and
executes its own compiler again in the same process, keeping its socket, its
lock and its launched clients and dropping every remembered derivation, as
after a panic. Clients waiting to reconnect or be accepted are served by the
restarted server.

A resident compiler takes each request's transport permission from that request
([packages §8](packages.md#8-hirsellock)). While it serves an `--offline` or `--frozen` request it makes no
connection and no name lookup on that request's behalf, even while it serves an ordinary
request at the same time; there is no process-wide offline switch.

## Creating packages

| Form | Does |
|---|---|
| `hirsel new DIR\|SCOPED_NAME [--lib \| --place]` | Creates an application, a library with a runnable main (`--lib`), or a Runner Place with live notes, a local issuer, a browser client, and tests (`--place`). The flags are mutually exclusive. |

A directory argument such as `app` or `examples/app` creates `local/app` at
version `1.0.0`. A relative argument with a dotted first component followed
by `/` is read as a [scoped package name](packages.md#1-canonical-library-content).
For example, `hirsel new github.com/sam/json` creates `json/` with package
name `github.com/sam/json` at version `0.1.0`. An invalid scoped name is refused
before any files are written. Prefix a relative directory with `./` to use it
as a directory when its first component contains a dot.

In a fresh Place directory, run `hirsel dev` and open the loopback sign-in link
it prints. Dev generates the starter's web SDK and admits its own public
address as the browser Origin. The link's
fragment carries a ten-minute local credential. The browser removes the fragment
and presents the credential to the Place's normal binding flow.
The `main.note_edits` event feed publishes each committed edit's note ID and text.

## Dev loop

`hirsel dev` rebuilds a local Place as its sources change and keeps its store across
sessions. A failed compile leaves the last activated edit serving.

| Form | Does |
|---|---|
| `hirsel dev [DIR] [--member NAME] [--port PORT] [--store DIR] [--fresh] [--link] [--set place.n_place=BYTES] [--json] [-- ARGS...]` | Runs the package or the workspace's declared dev Places. Repeat `--member` to select members. JSON edit receipts name the Place and its attempted, active and superseded identities. |
| `hirsel dev [DIR] --record` | Refuses the request before starting a session. Use `hirsel run --record PATH` for a local recording. [Where a tape comes from](../recording.md#where-a-tape-comes-from) |
| `hirsel dev token [DIR] [--subject ID] [--lifetime SECONDS]` | Prints a signed local Place starter token. |
| `hirsel dev link hold in\|out\|both [DIR] [--json]` | Holds relayed bytes travelling toward the client, toward the Place, or both. |
| `hirsel dev link open [DIR] [--json]` | Releases every held byte in order. |
| `hirsel dev link cut [DIR] [--json]` | Closes every relayed connection and clears both holds. |
| `hirsel dev checkpoint NAME [DIR] [--json]` | Stops the serving Place so its Store closes at a clean cut, copies the Store into `.hirsel-dev/checkpoints/NAME` (a reflink where the file system has one, else a byte copy), and reopens the same release. An earlier checkpoint of that name is replaced only once the copy is whole. |
| `hirsel dev restore NAME [DIR] [--json]` | Stops the serving Place, replaces the Store's files with checkpoint `NAME`'s, and reopens the release, which then serves the checkpoint's rows. An unknown `NAME` is refused with `unknown_checkpoint` and leaves the Place serving. |
| `hirsel dev trace [DIR] [--follow] [--json]` | Prints the recent spans and events for a dev Place. Follow continues until the session ends or the reader detaches. |
| `hirsel dev calls [DIR] [--json]` | Lists recent wire calls captured in the dev session's owner-only bounded call ring (`.hirsel-dev/calls.ring`). |
| `hirsel dev replay <SEQ\|last> [DIR] [--latest] [--watch] [--json]` | Speculatively replays a captured Query, Transact or Compute call at its pre-call Store snapshot on an in-memory copy-on-write overlay without mutating the live Store; with `--watch`, pins the resolved sequence number and re-evaluates automatically on source edits. When the dev timeline no longer holds the pre-call head, refuses with a non-zero exit instead of falling back; the timeline lives in the serving Place, so the restart that activates a source edit drops every earlier head; `--latest` replays against the latest head instead. Every reply names the `mode` (`exact` or `latest`), the `requested_head` (the call's pre-call head) and the `effective_head` (the head the replay read). Writes stay in the discarded overlay. Refuses Granted entries in favor of tape replay. |
| `hirsel dev wait [DIR] [--json]` | Waits for the edit selected at invocation. Exits 0 when it activates, 1 on a failed edit and 75 if the outcome cannot be observed. |
| `hirsel status [DIR] --context dev [--ready] [--json]` | Reads the live session's current serving state. |
| `hirsel dev stop [DIR] [--json]` | Stops the session for the selected package. |
| `hirsel eval (EXPR \| FILE.hirsel \| -) [--dev] [--in-package DIR] [--store SOURCE [--at SELECTOR]] [--what-if] [--step-limit N] [--byte-limit BYTES] [--row-limit N] [--read-limit BYTES] [--trace] [--json]` | Checks and runs a Hirsel expression or module on the pure evaluator. With `--dev` or `--store dev[:DIR]`, forwards to the live dev session's warm dev compiler worker and exposes read-only `desk` and generated `schema` bindings against the live Store. Adding `--what-if` enables an in-memory copy-on-write write overlay on `db` that never mutates the live Store and prints the resulting row diff. Exits 0 on value, 1 on diagnostics, 2 on failure, 3 on cap. |

Dev prints a summary when the Runner finishes a wake, call or trigger and when
it reports a failure. A wake shows the time spent opening the store, preparing
registration and reaching serving. With `--json`, these summaries are `event` records with
`payload.event: "telemetry"` on the dev stream. Dev reads the Place's ring without a collector.

`hirsel dev trace` defaults to the current package directory. Pass a member
package directory for a workspace Place. It shows a bounded window from the current
or most recent session and reports when earlier records expired. Text output
indents child spans and events under their parent when the parent is present.
`--json` emits one record per line with monotonic stamps and span and parent IDs.

`--link` is off by default. When present it binds a second loopback listener on an OS-assigned port, which dev reports like its other addresses ([dev addresses](launch.md#the-dev-loop)), and runs a protocol-blind byte relay between that listener and the Place's ordinary listener. The relay copies bytes only; it never parses, rewrites, injects or drops an individual frame. `--link` is accepted only on `hirsel dev`. Clients under test connect to the link address; tools that must stay healthy keep using the ordinary public address. A session started without `--link` refuses the `link` verbs as unavailable. With `--json`, each verb returns only after the relay has applied the requested state. Because the relay never parses the wire, client outcomes such as `InDoubt`, `Gap` and `Reset` remain Runner-produced states rather than test doubles.

`hirsel dev token` reads the owner-only `.dev-issuer.jwk` in `DIR`, which
defaults to the current directory. The key must belong to the effective user and have
no group or other permissions. Use `chmod 600 .dev-issuer.jwk`. To rotate the key,
generate a fresh key with `hirsel new DIR --place` in a scratch directory. Replace
the project's `.dev-issuer.jwk` and the `x` public key in `auth.hirsel`'s `LOCAL_KEYS`
together. Run the Place with the new verifier, which rejects tokens signed by the
previous key. The command works without a running dev session. Paste
the token into the starter's sign-in form. The token expires after 600 seconds
by default. Use `--lifetime` to set a whole number from 1 to 3600 seconds.
`--subject` selects a nonempty UTF-8 subject of at most 64 bytes. It defaults
to `local`. The starter's `auth.hirsel` still allows edits only from `local`
unless the application policy explicitly admits another subject.

A registration that declares a view no session could serve fails the edit before it serves (RUNNER-SPEC §1.1 "Unservable bounds"). Describe reports `UnservableView(D, Room { requested: 16, available: A })`, where `D` is the view's definition identity, and `hirsel serve` prints `Place registration: view D cannot be served: its reply_max leaves A B for a 16 B Complete in the largest frame`.

A view whose declared `bytes` allowance A exceeds the publisher's staging bound S (derived from [`place.publisher_bytes`](../operator-settings.md#place-publisher-bytes) after slot binding and the outcome reserve, optionally capped by [`place.publisher_staging_bytes`](../operator-settings.md#place-publisher-staging-bytes)) fails the start when the Place opens (RUNNER-SPEC §1.1 "Unfunded views"). `hirsel serve` prints `Place publisher grant: view D declares a A B allowance but place.publisher_bytes leaves its queries S B of staging; raise place.publisher_bytes by at least (A - S) B or lower the view's bytes`.

The [`place.n_place`](../launch-settings.md#place-n-place) setting binds at session start. The session uses this allowance for describe, install and
serve. The local Catalog assigns the Place a streamed Store on `local_bucket`, with
`objects-cache=0`. `--fresh` starts a new dev-owned store generation. `--store DIR`
keeps the local Fleet state under `DIR/fleet` and takes exclusive ownership of `DIR`
for the session. A Directory Store from an earlier toolchain is refused. A Place that
can run both locally and under a Catalog uses `runner.group_store_target` to open
the Store selected by its launch. The build
options remain fixed for each session. Dev reads its timing settings from
`--settings FILE` (a `host_v1.DevSession` document) and `--set host.dev.FIELD=MILLISECONDS`
when the session starts.

## Workloads

`hirsel ps [--context NAME|/FILE] [--after NAME] [--json]` lists groups in the selected
authority. A page includes the current activation, health and observation age. The host
computes that age from its monotonic clock when it writes the answer. The `observed_at`
field records the observation's wall-clock timestamp. `ps` and `status` read the host catalog
and sample the resident memory of each selected live, dedicated serving process. The optional
`rss` record contains bytes and its own Unix millisecond `sampled_at`. A packed Place shares
a process and has no attributable RSS. The optional `mailbox_depth` record contains the
latest reported count of messages queued for the selected Place's Head and the Unix millisecond
`sampled_at` of that reading. A zero depth records an empty mailbox. While the host retains an observed serving exit,
`last_exit` identifies its generation and leader status. On managed Linux hosts,
`last_exit.oom_kills` counts processes killed by the kernel OOM killer in that workload's
cgroup from launch through leader exit.
Zero is a measured count. A missing counter or shared process yields null.
A parked group stays `Cold` and takes no lease.
Each `ps` row and the `status` snapshot also list `owed`: the background work the group's serving Store owes
([STORE-SPEC §1.16](../../core/programs/store/STORE-SPEC.md)), one entry per duty with its
cause and `for_ms`, the time since the host first saw that duty owed on its monotonic clock,
aged at answer time as the observation age is. Each entry is
`{"duty", "cause", "for_ms"}`, with `projector` naming a `projector` duty's projector and
`store_id` a `stream_settle` duty's Store. `--json` carries the list, empty when nothing is
owed; plain `status` prints a row per entry and plain `ps` counts them per group. A group with owed work keeps its `health`, and `--ready` reads only
`health`: such a group is serving and ready. Automation alerts on a non-empty list and its
`for_ms`.

`hirsel host show [--context NAME|/FILE] [--json]` reads the selected host's Fleet node
ledger (RUNNER-SPEC §14.12): its enrolled node ID, pinned Fleet key and bucket
coordinates, its incarnation,
`max_places`, the slots running places hold, the slots reserved for incoming moves and the
free remainder, each reservation, and each group's last assignment. An assignment is
`current` when this
incarnation took it. On a Fleet-streamed host it also lists `stream_owed`, the
host stream's owed work as its journal helper last reported it (fleet.md "Owed work"),
in the same entries.
The catalog pins the public seed and controller-allocated node
at enrollment. The host accepts assignments and reservations only under the pinned
Fleet assignment key.

`hirsel fleet control --state DIR --listen IP:PORT [--founder]` runs the Fleet controller
([FLT-4](fleet.md#flt-4-scoped-takeover-barrier-membership-routing-and-drain)). With `--founder`,
it initializes the founder controller identity on first start and serves founder enrollment.
`hirsel fleet status --state DIR [--json]` prints the controller and one record per roster
node: incarnation, `serving`, `draining` or `drained`, Places held, incoming permits,
owed releases and, per reason, the Places that stayed awake past their idle deadline
(`awake`, RUNNER-SPEC §14.4), as the node last reported them. `hirsel fleet drain NODE --state DIR [--wait[=DURATION]] [--json]` closes
admission to NODE and prints `drain accepted` with the receipt. `--wait` returns once the
record is completed, and exits 75 if the receipt went stale, the controller stopped
answering or DURATION passed.

`hirsel fleet remove --place P --state DIR [--wait[=DURATION]] [--json]` requests
[Place removal](fleet.md#removing-a-place). With `--json`, the command prints one
envelope with the last removal record it received under `result`. With `--wait`,
it writes the envelope when the wait ends. A wait that times out exits 75.

`hirsel fleet restore-source --place P --state DIR [--json]` prints Place P as a restore
source ([FLT-6](fleet.md#flt-6-code-trust-revocation-clearance-transport-and-bucket-boundaries)):
the Place's prefix `PREFIX/place/P/`, the code prefix `PREFIX/code/`, and the IAM policy to
grant the restore principal, which reads those two prefixes and nothing else. For a Place
whose removal is `Retained`, it adds the tombstone pair and the receipt's name, digest and
length, taken from the removal row. With `--json`, `result.source` is the Place
configuration a restore reads, without the checkpoint key. A Place with no row, a removal
not yet pinned, an erased Place and a Place retired with no receipt exit 1.

`hirsel fleet invite --state DIR [--failure-domain LABEL] [--expires-at UNIX_MS] [--json]`
prints a single-use `hj1_` bearer or a JSON envelope with `result.token`. Expiry
defaults to 15 minutes from minting. An optional failure domain must match
`[a-z0-9][a-z0-9._-]{0,62}`. The domain is fixed for that enrollment. Omission
appears as `null` in the member's status row. The JSON mint reply also supplies the public
`invitation_id` for `hirsel fleet revoke INVITATION_ID --state DIR` before redemption. The controller allocates the node when a
host redeems the token. Placement plans use the controlling catalog's
`PlacementAsk` with a 16-byte request ID, a group, a Place number, an optional set of
eligible nodes and the assignment or move action. The returned verdict identifies
the original request and the chosen node and incarnation, or the cause of refusal.

`hirsel status --group NAME[@INCARNATION] [--ready] [--json]` reads one host snapshot.
Plain status exits 0 for a readable group. Readiness exits 0 for serving evidence whose
monotonic age is fresh, 1 for a known unready state and 75 when evidence is missing or
indeterminate. The result identifies archive data outside the host's observation coverage.

`hirsel logs --group NAME[@INCARNATION] [--follow] [--after CURSOR] [--json]` emits
bounded NDJSON pages of lifecycle metadata with a cursor scoped to the host and
incarnation. Use the cursor to resume. A `gap` record requires a fresh snapshot.
The final `end` record carries the finite envelope in `payload`. Diagnostic
text, guest bytes and tape frames are excluded.

`hirsel tail --group NAME[@INCARNATION] [--context NAME|/FILE] [--follow] [--after CURSOR] [--json]`
reads bounded, non-consuming pages of live telemetry ring records (at most 64 KiB of
records per poll, with an opaque hexadecimal cursor of at most 4 KiB) from a serving
workload through the pinned operator socket. It reads only what is in the live ring,
stores nothing, and does not wake a parked group. Without `--json`, it prints each
trace's span tree with child spans and events indented beneath their parent; with
`--json`, it emits v2 NDJSON `StreamRecord` lines (`event`, `gap`, `refusal`, `end`).
When records were overwritten before the cursor caught up, `tail` reports a gap and
continues from the host's resynced cursor. A serving group whose host does not have
telemetry enabled is refused with `invalid_input`.

`hirsel rollback ACTIVATION --group NAME[@INCARNATION] [--wait] [--json]` resolves a
retained release in this incarnation and submits it through the deploy path against
the current predecessor and store. A retained release that cannot read what the
current release stored is refused as any deploy is: `migration refused: ` and the
refusal's line, with its code, collection, field path, stored schema number, row count
and remedy ([STORE-SPEC §1.2](../../core/programs/store/STORE-SPEC.md) "The evolution
plan"). Its headline, `SE101 accounts Account.bonus`, is the one the deploying release's
rehearsal printed in its `rollback:` line.

`hirsel rollback --revision REV [--plan] [--plan-out FILE] [--approve held|all|@FILE] [--wait[=DURATION]] [--context NAME|/FILE] [--request-id D] [--json]`
rolls back an entire saved stack revision identified by its 64-character hexadecimal
digest `REV`, without requiring `hirsel.hcfg` on disk. If `REV` is the stack's current
head revision, each non-job root reverts to the predecessor release it held before `REV`
(or proposes retiring a genesis root with its store kept); if `REV` is an earlier
revision, each non-job root targets the candidate release `REV` installed. Roots are
ordered in reverse dependency order, saved as a successor stack revision linked to the
current head, and executed through the standard deploy and migration-refusal gates.
Roots already at the target activation and release jobs are reported as unchanged; if
every root is already at its target, the command exits 0 with `AlreadyAt`.

## Debug commands

| Command | Result |
|---|---|
| `hirsel debug bundle [package-dir] --out FILE [--entry DEFINITION] [--target TRIPLE]` | Checks the package and writes the [debug bundle](../debug-bundle.md) of its entry to `FILE`. Prints the entry's code revision and `FILE` on one line. Builds nothing. |

## Tape commands

| Command | Result |
|---|---|
| `hirsel tape capture GROUP --for DURATION [--context NAME] [--json]` | Requests one recorded serving start on the pinned host. `GROUP` may include an incarnation. The duration is positive and begins at Ready. On success the CLI saves the complete sealed tape to a new owner-only file and reports its path, including in JSON. A refusal or interrupted transfer publishes no file. See [Targeted capture](launch.md#targeted-capture). |
| `hirsel tape export TAPE --out FILE [--state DIR]` | Creates a [sealed tape](../recording.md#credentials). |
| `hirsel tape inspect TAPE --include-credentials --out FILE` | Writes credential-bearing frame details to a private file. |
| `hirsel tape prune TAPE --out FILE [--drop-unit UNIT]... [--keep-last-epochs N] [--json]` | Prunes finished child streams into 40-byte `PRUNED` tombstones with transitive `BLOB_STREAM` garbage collection on raw or sealed (`.htseal`) recordings, publishing atomically without clobbering `FILE` ([bounded epoch-unit recordings](../recording.md#bounded-epoch-unit-recordings)). Refuses to drop `root`, opaque units, or unfinished/truncated streams (exit `2`). |
| `hirsel tape replay FILE [--candidate DIR\|IMAGE] [--entry NAME] [--json]` | Returns the [desk replay verdict](../recording.md#desk-replay). A run left idle before an undeliverable frame ends `Different` with kind `Idle` at that frame ([replay verdicts](../recording.md#replay-verdicts)). |
| `hirsel tape verify TAPE [--json]` | Verifies block, `BLOB_STREAM` SHA-256, and cross-unit history consistency (`C1`–`C7`) offline on raw or sealed (`.htseal`) recordings without executing guest code or printing payload bytes ([offline verification](../recording.md#offline-verification)). Exits `0` if consistent, `1` on consistency/integrity violations with minimal redacted witnesses, and `2` on refusal (missing file or unsupported format). |

## Debug commands

Specified; not built. `hirsel debug`<!-- doc-ref: planned --> replays a tape on the reference evaluator and shows the
recorded run ([Debugging a tape](../recording.md#debugging-a-tape)). No form attaches to a process,
assigns a value or issues a provider operation. `TAPE` is a raw or sealed run tape; a sealed
tape needs `HIRSEL_TAPE_KEY_FILE`. `MOMENT` is `UNIT@N+K` or `TAPE-ID:UNIT@N+K`
([moments](../recording.md#moments)).

| Form | Does |
|---|---|
| `hirsel debug TAPE [--unit NAME] [--at MOMENT] [--state DIR] [--bundle PATH] [--anchors DIR]`<!-- doc-ref: planned --> | Opens an interactive session at the last failure before the [exactness bound](../recording.md#what-a-session-shows), or at the earlier of the bound and the verdict position when there is none. `--at`<!-- doc-ref: planned --> opens at a moment. `--state DIR` names the release store desk replay uses and `--bundle PATH`<!-- doc-ref: planned --> a [debug bundle](../recording.md#the-debug-bundle). `--anchors DIR`<!-- doc-ref: planned --> reads anchors written earlier. |
| `hirsel debug dap`<!-- doc-ref: planned --> | Serves the Debug Adapter Protocol on standard input and output. `launch` is the only start request. |
| `hirsel debug show TAPE [MOMENT] --json`<!-- doc-ref: planned --> | Prints the moment, its stack, the bindings in scope and the Store head as `version:BRANCH,V`. Without `MOMENT` it shows the moment a session would open at. |
| `hirsel debug step TAPE MOMENT in|over|out|continue [--back] [--break LOC]... --json`<!-- doc-ref: planned --> | Moves one step from `MOMENT` and prints the resulting moment. `--back`<!-- doc-ref: planned --> moves backwards. `continue` stops at a `--break`<!-- doc-ref: planned --> location `FILE:LINE`, a failure, the exactness bound or the verdict position. |
| `hirsel debug find TAPE QUESTION [--from MOMENT] [--to MOMENT] [--probe EXPR] --json`<!-- doc-ref: planned --> | Prints every moment that answers `QUESTION`, in unit order. `--probe EXPR`<!-- doc-ref: planned --> adds the value of a pure expression at each. |
| `hirsel debug diff TAPE (--candidate DIR|BUNDLE | TAPE-B) [--json]`<!-- doc-ref: planned --> | Replays the tape on a candidate revision beside the recorded one, or aligns two tapes frame by frame. Prints the first moment either run enters changed code and the diverging frame of each. The kind and position agree with `hirsel tape replay --candidate`. `--candidate IMAGE` is refused and names that command. |
| `hirsel debug note TAPE MOMENT TEXT`<!-- doc-ref: planned --> | Appends the moment and one line of text to the tape's notes file. |
| `hirsel debug anchors TAPE [--unit NAME] [--out DIR]`<!-- doc-ref: planned --> | Replays the unit on a capture build and writes its [anchors](../recording.md#native-fast-forward) to `DIR`. |
| `hirsel test --debug` | Runs the selected tests on a recording build and keeps the tape of each failing determined run ([test debugging](#test-debugging)). |

`QUESTION` is one of:

| Question | Answers |
|---|---|
| `--failure`<!-- doc-ref: planned --> | The moment each failure was raised, last first. |
| `--line FILE:LINE`<!-- doc-ref: planned --> | Every moment the statement started. |
| `--call FN`<!-- doc-ref: planned --> | Every entry of the function with its arguments, and the moment and value of its return. |
| `--write PLACE --before MOMENT`<!-- doc-ref: planned --> | The last write to the place before the moment. |
| `--frame OP`<!-- doc-ref: planned --> | Every frame of one operation kind. |
| `--row COLLECTION KEY`<!-- doc-ref: planned --> | Each commit that changed the row, with the source line that made the change. |

Each `--json` form is one call that holds no state between calls. Its result has `moment`,
`exact` and `bound`: the resulting moment, whether it lies before the exactness bound, and the
bound or null. With output piped, each value is printed as its type, shape and xxh3-64 digest
unless `--include-credentials` is given ([credentials](../recording.md#credentials-in-a-session)).

An interactive session takes `continue`, `step`, `next` and `finish`, each with a `reverse-`
form, and `break`, `watch`, `print`, `where`, `seek MOMENT` and `who PLACE`.

`hirsel debug dap`<!-- doc-ref: planned --> advertises conditional and hit-count breakpoints, logpoints, step back,
data breakpoints, restart frame, stepping granularity, evaluation for hovers, one exception
filter for each failure kind with exception details, sources served from the bundle, cancel
and terminate. It does not advertise set-variable, set-expression or attach. A DAP thread is
a task, named `UNIT:TASK`, and a step moves that task's unit only. The launch arguments are
`tape` (a path), `stopAt` (`failure`, `entry` or a moment) and an optional `keyFile` path; a
key is never an argument. The custom requests `hirsel/reverseStepOut`, `hirsel/seek`,
`hirsel/timeline`, `hirsel/lastWrite` and `hirsel/storeAt`, and the event `hirsel/moment` on
every stop, extend it. The debug-console commands `/rfin`, `/seek`, `/who` and `/store` make
the same requests.

| Exit status | Meaning |
|---|---|
| 0 | Done. A `Diverged`, `Truncated`, `Damaged` or `Corrupt` replay is still a result: its verdict and bound are in the output. |
| 1 | No tape for `--last`<!-- doc-ref: planned -->, no moment answers the question, or a `debug diff`<!-- doc-ref: planned --> whose runs differ. |
| 2 | Usage, or a [refused request](../recording.md#what-a-session-refuses) with its reason on stderr. |

## Store commands

Directory Store commands grant the installed `store_tool` the source and destination directories. `inspect`, `stats` and `rows` grant the installed `store_desk` the source directory read-only and read through the desk's frames ([STORE-SPEC §15.9](../../core/programs/store/STORE-SPEC.md#159-store-desk)). [STORE-SPEC §15](../../core/programs/store/STORE-SPEC.md) has the full contract.

| Form | Does |
|---|---|
| `hirsel store custody-init (--custody DIR \| --state DIR) --deployment ID --tenant ID [--recipient HEX]... [--json]` | creates the host-sealed checkpoint key and epoch 1 ML-KEM-1024 opener key inside `DIR/sealed/` and writes `DIR/backup/custody.json` with the public signer and recipients; never prints private bytes |
| `hirsel store custody-recipient (--custody DIR \| --state DIR) [--epoch N] [--recipient HEX]... [--json]` | creates a new epoch ML-KEM-1024 opener key inside `DIR/sealed/` and advances `DIR/backup/custody.json` to that epoch and recipient list; never prints private bytes |
| `hirsel store backup DIR TARGET --custody C` | locks the offline store at `DIR`, captures and checks its recovered head into private scratch, seals it into the empty directory `TARGET` under `C`'s checkpoint key and recipients, advances `C`'s anchor, deletes the scratch capture, and prints `backup <store id> head <H> pointer <sequence>:<digest>` (or repeats only the anchor step when `TARGET` already holds a backup that verifies under `C`) |
| `hirsel store backup --state DIR --group NAME TARGET [--custody C]` | backs up a served group through its running host without stopping the serving place (or offline when the group is cold), seals the capture into `TARGET` using `C` (defaulting to `DIR`), advances the anchor, deletes the capture, and prints `backup <store id> head <H> pointer <sequence>:<digest>` |
| `hirsel store restore --from SOURCE --target SELECTOR --to DEST [--custody C] [--pointer POINTER] [--plan] [--context NAME\|/FILE] [--json]` | verifies a sealed backup under `C`'s restore grant (requiring `C`'s anchor for its Store unless `--pointer SEQUENCE:DIGEST` names that exact backup) or a Bucket Place profile (`@place.json`), resolves the selector, and records the plan outside the store. With `--plan` it exits 0. Submit the exact digest with `op decide` to publish a fresh child at the reviewed destination. |
| `hirsel store inspect SOURCE [--at SELECTOR] [--schema]` | opens the store read-only beside a live writer and prints its identity and head, then each table and index with its state, revision and exact row count. `--schema` prints every retained value schema as generated declarations |
| `hirsel store stats SOURCE [--at SELECTOR] [--memory BYTES] [--values]` | the `inspect` lines with each collection's charged bytes, plus the journal's segments and bytes, the last complete scrub round, the account at the cut, pins and pack rows. A directory at `latest` opens with the least share its read-only capture admits (`store.read_only_opening`); `--memory BYTES` opens with BYTES instead, and below that least share it is refused `Memory(requested: BYTES, minimum: M)` before the open. `--values` (a directory at `latest` only) walks each table's row tree and adds `values table NAME: K of N out of line`, the rows whose value encoding is longer than `store.INLINE_VALUE_MAX` (1,022 bytes), and a `note:` line for a Tiered table where most are, since each such value is its own pager frame |
| `hirsel store rows SOURCE COLLECTION [--at SELECTOR] [--key KEY] [--lo KEY] [--hi KEY] [--limit N] [--json]` | prints the collection's rows in key order from `--lo` (inclusive) to `--hi` (exclusive), or the one row at `--key`, as `KEY VALUE` lines. An integer, `bool` or `String` key is written as its value, any other as `0x` hex. With `--limit N` it stops after N rows and prints `next KEY` to continue from. `--json` prints one object per row |
| `hirsel store diff SOURCE (--from SELECTOR --to SELECTOR \| --last) [COLLECTION] [--kind added\|removed\|changed] [--explain] [--json]` | prints the rows that differ between two boundaries, in COLLECTION or in every collection, as `added KEY VALUE`, `removed KEY VALUE`, `changed KEY FROM TO` and `schema KEY FROM_NUMBER TO_NUMBER VALUE` lines. `--explain` first prints `plan changes` (shared replay, O(k log n)) or `plan merge` (two key-ordered scans). `--kind` keeps one kind; `changed` includes `schema`. A reversed pair prints the reverse diff |
| `hirsel store export SOURCE [COLLECTION…] [--state DIR \| --context NAME] [--at SELECTOR] --format jsonl\|csv\|parquet --out DIR [--since MANIFEST] [--json]` | exports all selected collections at one read-only boundary into the new directory `DIR` with `manifest.json`. Reserved `hirsel.*` collections are exported only when named. JSONL writes lossless `{"key":..,"value":..}` lines where sums are `{"Variant":[fields]}`, `u64` and `i64` are decimal strings, and bytes are base64. CSV and Parquet flatten nested records into dotted columns, optional fields into nullable columns, sums into a `$tag` column plus nullable payload columns, and `List`/`Map` values into JSON text columns. `--json` prints `manifest.json` on stdout |
| `hirsel store horizon SOURCE [--state DIR]` | read-only inspection of every holder that keeps bytes for `SOURCE` (a store directory, `group:NAME[@INCARNATION]` with `--state DIR`, or `@PROFILE.json` for a Bucket Place) and the earliest instant (in milliseconds since the epoch) at which all of them have let go: the HORIZON policy and its live residuals, retirement receipts, live pins and forks, recording tapes and host recording pins (when `--state DIR` is supplied), CAC-4 incident and publication holds in `hirsel.publications`, and the bucket-versioning check. Never writes, never deletes, and issues zero LISTs. Prints `horizon: <ms>`, `horizon: none`, `horizon: unbounded (<holders>)`, or `horizon: refused (<reason>)` with exit 1 (or 75 on an unanswered bucket inspection) when a versioned bucket has no covering noncurrent-version expiry rule or cannot be inspected |
| `hirsel store rehearse DIR --release EXE [--json]` | Runs the candidate migration on a private copy of the offline store and prints its evolution plan: each step, a `refuse` line for each refusal, and the `rollback:` line. |
| `hirsel store rehearse --snapshot FILE --release EXE [--json]` | Prints the candidate's evolution plan against a catalog snapshot instead of a store, with no `store sizes` line. A Unique conflict and a backfill's counts are decided by rows, so it reports no SE301 and reads and writes 0. |
| `hirsel store snapshot [DIR] --release EXE -o FILE` | Writes the catalog snapshot (catalog rows and row counts, no row) of a private copy of the offline store at DIR, or with no DIR of the release's own schema on an empty store, to FILE. |
| `hirsel store snapshot --state DIR --group NAME -o FILE` | Writes the catalog snapshot of a served group's store, taken by its running serving place at its Store's head while it serves, to FILE. A cold group is refused with its store directory; a deploy or backup in flight is refused Busy. |
| `hirsel store verify DIR` | scrubs a copy of the store and prints each fault |
| `hirsel store verify DIR --release EXE` | on a copy, declares the release's schema, scrubs, and checks every Public index against its table under the release's extractors; prints each changed revision, fault and wrong entry; changes nothing |
| `hirsel store scrub DIR` | checks the stopped Directory in place under LOCK. Prints the pack bytes, reachable pages and journal bytes examined on success. A corrupt file gives its name and offset and exit 1. A held writer gives exit 75. |
| `hirsel store repair DIR --release EXE` | on DIR itself: demotes each index with a wrong entry and builds every index to the end; refuses while a deploy's export lease is held |
| `hirsel store repair DIR --from SRC --custody C [--pointer POINTER]` | on DIR itself: a repairing open with the sealed backup `SRC` read under `C`'s restore grant (and optional `--pointer`) as its source, then close; prints `repair N packs`, and exits nonzero with the fault when `SRC` holds no verifying copy of a damaged pack (STORE-SPEC §15.6) |

For an explicit host-wide context, the pinned operator session takes the same restore
source, selector and destination. The source and destination are absolute paths on
the selected host. A path prefixed with `@` names an archive descriptor or Bucket
destination profile. Use the same context for `op get` and `op decide`.

`hirsel host adopt @RESTORE.json --as MANIFEST.hcfg --assembly HEX --context NAME`
proposes a restored child as a new group. A Directory child must have been restored into the
new group's directory `STATE/groups/LEAF`; adoption refuses a receipt whose Directory is
anywhere else. A standalone Bucket child names its profile with
`--set deploy.store=@/absolute/bucket.json`. The profile must match the receipt and HEX
must identify the assembly. If the host has collected the assembly, supply
`--code-source /absolute/place.json` with the source Place profile on that host. The
launcher uses the restore reader credential and the receipt's recipe digest to fetch code.
The rebuilt artifact must match the assembly pin, when supplied, and the saved image
digest for a Directory child. Use `--plan` to review the proposal before approving it. See the
[Store recovery runbook](../ops/store-recovery-runbook.md).

For offline replay of served calls, see
[Recording a serving Place](../recording.md#recording-a-serving-place).

SOURCE is a store directory, a Bucket Place (`@place.json`, serving or retired, read through the §15.3 Replay mount with the Place's read-only credential and never written), `group:NAME[@INCARNATION]` for the store of a group a host serves, or `dev[:DIR]` for the live Place served by a local `hirsel dev` session (defaulting to `.`). A hosted `group:` source takes `--state DIR` on the host or `--context NAME`, the selectors `status` and `logs` take, and reads through the host's operator socket ([RUNNER-SPEC §14.13](../../core/programs/runner/RUNNER-SPEC.md#1413-the-host-desk-service)): only the host's operator can, every command reads one pinned snapshot of the serving Place's head, and a pin unused for `place.desk.lease_ms`, or older than `place.desk.pin_ms`, is refused with `SnapshotExpired`. Each read is a `DeskRead` event in `hirsel logs`, with counts and no row. A cold group is refused with its store directory, which is then the SOURCE. A `dev[:DIR]` source reads through the `hirsel dev` UID-checked control socket over the same six read-only frames and credential/reserved-table redaction, and supports `--at version:BRANCH,V` and `--at at:BRANCH,MS` against the Place's bounded in-memory session timeline ([`host.dev.desk.timeline_bytes`](../launch-settings.md#host-dev-desk-timeline-bytes)). `store diff dev[:DIR]` compares two boundaries of that timeline (`version:V` is short for `version:0,V`), and `--last`, which only a `dev` source takes, compares the commit before the head with the head. Both boundaries are pinned before any row is read, and a boundary older than the timeline holds is refused with `BelowFloor` naming the oldest version it still holds, so no partial diff is printed. No form writes a row.

SELECTOR is `latest`, `version:BRANCH,V`, `at:BRANCH,MS` or
`boundary:TOKEN`; `MS` is milliseconds since the epoch or
an RFC 3339 instant no finer than a millisecond. On a Bucket Place source (`@place.json`), only a selector that resolves `Present` is read through the Replay mount; any other outcome exits 1 with `hirsel store: refused: OUTCOME` (`Past`, `Future`, `BelowFloor`, `NoData`, `VersionAbsent` or `InGap`) and nearest valid boundaries (`before`/`after`) without reading rows, and `diff` and `export --since` work across retained boundaries. A Directory source and a hosted `group:` source have no history window: they answer `latest` only and refuse any historical selector or `--since` with `hirsel store: refused: NoWindow` ([STORE-SPEC §15.9](../../core/programs/store/STORE-SPEC.md#159-store-desk)). On a `dev` source, `version:` and `at:` resolve against the in-memory session timeline, while `boundary:` and `--since` refuse `NoWindow`; no verb rounds a time or falls back to `latest`.

`stats` takes its sizes from a prepared Describe capture, bounded by its computed need inside the
helper's [build-time root allowance](../operator-settings.md#build-store-tool-root-bytes); a
refusal prints `hirsel store: refused: NAME`.

`hirsel store horizon SOURCE [--state DIR]` inspects one Store lineage read-only and prints every holder keeping bytes and the earliest instant at which all of them have let go ([STORE-SPEC §15.6](../../core/programs/store/STORE-SPEC.md#156-hirsel-store-inspect-stats-verify-and-repair-store-14-v2127)). For a Bucket Place (`@PROFILE.json`, using `HIRSEL_BUCKET_*` or `HIRSEL_RESTORE_BUCKET_*` credentials), it checks bucket versioning and noncurrent-version lifecycle rules and reads `head`, the CHECKPOINT entry, the MANIFEST, and any retirement receipt strictly by name with zero `LIST` calls. Pass `--state DIR` to include host recording pins (`STATE/catalog`'s `platform.pins`) and on-disk `STATE/tapes/*.tape` files; recording pins, Fleet's `retired_at_ms` / uninstalled policy revisions, and in-memory process-local leases cannot be read from `SOURCE` alone. On a versioned bucket without a covering noncurrent-version expiry rule (or an uninspectable bucket), it prints the refusal and no instant, exiting 1 (or 75 if the bucket inspection did not answer).

A backup opens an offline store as its writer, so a store another process holds exits 75 and is
not changed; a store a place serves is backed up through its host via `--state DIR --group NAME`,
and the CLI seals the place's capture into `TARGET` under the custody's checkpoint key. A
restore publishes a child with a fresh StoreId, even at `latest`, and records its parent and
boundary as provenance; the parent's handles and Positions are foreign to it ([STORE-SPEC §15.3](../../core/programs/store/STORE-SPEC.md#153-backup-api-and-writable-restore)).
An interrupted restore leaves a directory that no `open` accepts; remove it and run the restore
again. The `--release` forms exit as the release does when it refuses to start (nonzero,
`store verify found N problems` on stderr).

A successful rehearsal against rows prints `plan DIGEST`. To authorize that same
plan on a stopped Store, start the candidate with `--hirsel-install`<!-- doc-ref: external --> and `--plan DIGEST`.
The Store compares the candidate image and the recovered catalog version before
rotation or claim. The report lists any validation scan and the largest fan-in
observed for each lookup handle. `--snapshot` checks the catalog without reading rows.

`store rehearse` refuses a Store format or Describe layout mismatch before planning and reports the stored and supported numbers.

`store rehearse` prints one line for each step of the plan: `resolve T: value schema N
appended, R rows keep their stored schemas`, `add table T`, `backfill T.IX (CAUSE): read
N, wrote M` (`backfill T (evolve)` or `(compact)` for a table rewritten as a new incarnation, `backfill T (seed NAME)` for a table the seed NAME built), `drop table T: R rows deleted` and `rename table T to U`. Each refusal is
`refuse CODE COLLECTION PATH: CAUSE (stored schema N, R rows, stored T, declared U);
remedy: REMEDY`. The codes are SE101 (a stored field is not declared), SE102 (a declared
field is not stored and has no default), SE103 (a stored variant is not declared), SE104
(a variant moved), SE105 (a type changed), SE106 (the key changed), SE107 (a stored field is an earlier
name of a field that is also stored), SE201 (a stored collection is not declared), SE202 (a collection changed kind), SE203 (a collection
stated as former or renamed away is also declared), SE204 (the old and the new name of a
renamed collection are both stored), SE205 (a collection is declared above the
`store.renamed` line that names it), SE206 (a table is declared above the `store.evolve` or
`store.compact` line that names it), SE207 (two hops of a table read its stored shape), SE208
(a hop's output is neither the declared type nor another hop's input), SE209 (a `store.evolve`
or `store.compact` line names a table that is not declared), SE210 (a table is declared above the
`store.former_table` or `store.seed_target` line that names it), SE211 (the store holds some of a
seed's targets and not the others), SE212 (no seed owns a `store.seed_target`), SE213 (a hop
or seed lists a collection its reads cannot name, with the rule), SE301 (two rows give one Unique
key), SE303 (two source rows of a seed emit one target key with different values) and SE304 (a
source row makes more reads than its statement allows, with the row's key). A `drop
table` or `rename table` line comes only from a `store.former` or `store.renamed` line in
`schema` that found its collection in this store; one that finds nothing prints nothing. An
`incarnation NAME: table id OLD becomes NEW, a provenance break: …` line comes from a
`store.evolve`, `store.compact` or seed that rewrites a stored table under a new id: handles,
pins, forks and restores from before it read the old rows only under the old id. The last line is the rollback verdict: `rollback: the previous release
opens this store after activation`, the same with `only if it declares a default for
each of: …`, or `rollback: the previous release is refused this store after activation:
…`. A plan with a refusal exits 1, and stderr carries `migration refused: ` and the first
refusal.

| Exit status | Meaning |
|---|---|
| 0 | Done |
| 1 | Refused with a reason on stderr, or `verify DIR` found a scrub fault |
| 2 | Usage |
| 75 | A writer holds the store |
| 104 | `store rehearse` or a `--release` form refused the named executable because it is not a place |

## Coverage

*[Coverage](../coverage.md) is the full text.* A coverage build adds reached flags at
function entries and source control-flow arms. It is the same build
([CAP-9](capabilities.md#cap-9-recording-is-outside-the-program)), and no program reads a
flag (R28).

| Form | Does |
|---|---|
| `hirsel test [package-dir] --coverage [--json]` | builds the coverage build, runs the selected tests and reports reached entries and arms; with `--laws`, also each test's law rows |
| `--coverage-out FILE` | also writes the merged profile |
| `--coverage-base FILE` | adds a diff against an earlier profile |
| `--coverage-targets FILE` | restricts the uncovered list to the source ranges in FILE |
| `--coverage-runs` | keeps one row per run in the profile |
| `hirsel coverage merge FILE|DIR|@LIST... [--map FILE]... [--base FILE] [--targets FILE] [--json] [-o FILE]` | merges profiles, and raw files read against their site maps, and reports; runs nothing |
| `hirsel coverage diff BASE NEW [--json]` | lists the sites reached in one profile and not the other |
| `hirsel coverage diff PROFILE --test DEFINITION [--json]` | lists the sites only the profile's other tests reached, and only that test reached |

Each coverage option implies `--coverage`. A narrowed run is allowed. Each coverage test
build writes its site map beside its executable as `HEX.covmap`. Coverage never changes an
exit code: `hirsel test` exits as it does without it, and `hirsel coverage` exits 0 when it
reports, 1 when it refuses an input (another format version, or inputs from builds of
different sources) and 2 on usage errors.

Coverage never enters a law row.

## Test rounds and explanation

| Form | Runs |
|---|---|
| `hirsel test PKG` | One round with no seed. |
| `hirsel test PKG --doc` | Run the fenced Hirsel examples in the package's module documentation. |
| `--sim` | One round with seed zero. |
| `--seed S` | One round with seed S. |
| `--sim --seeds N [--seed-base K]` | N rounds beginning at K, or zero if omitted. A zero round count or a range past the last u64 is refused. |

`--doc` runs each `hirsel` fence in a leading `//!` comment as statements in
a test function. Reaching the end of the example passes the test. Refer to the
documented package's public API as `package.member` for the root module and
`package.module.member` for other modules. Failures identify the original
source file and line.
An empty set of module examples passes. Publication runs these examples before signing.

`--explain` checks the selected package and prints the plan digest and each selected
test and seed's bindings, eligibility, action and reason. It runs no tests and publishes
no pass. When the `--test-cache` pass store exists, it stores the plan's snapshot there
under the printed digest, so a later `--since DIGEST` compares against it; a snapshot of an earlier format
is refused. `--since BASE` compares that plan to a stored snapshot digest or
a checked Git revision. Snapshot v3 stores ordered `(definition, optional seed, plan reference)`
rows and shares plans and closure leaves. The comparison reports added and removed test
instances and changes to their reached instances and launch inputs. A revision comparison
uses the current selection intersected with the revision's checked inventory; it never
reads failure history from the temporary checkout. Comparison is independent of whether
the current pass is in the store.

A seeded determined run also derives a closed single-unit dispatch schedule
from its seed. The schedule stream is independent of the world seed supplied
to the program. Runs that use host readiness or request live interleavings
keep their configured dispatcher.

`--test-cache DIR` selects the trusted host pass store, a `0700` directory of one
user on one host whose passes are `Local` (T0) and never shared across trust
tiers. By default it is `hirsel/store` under the user's cache directory.
`--no-cache-write` reads recorded and received passes but writes none: no pass
record, no dispute and no upload, as an untrusted runner should.
`--rerun` executes the selected tests. `--test-timeout` bounds each test's
execution, excluding build time, on both native engines and `eval`.

The terminal report ends with one summary of the test run rows. Each row counts
once as passed, failed, timed out, cached or not run. A stopped run counts as failed,
and a reused pass counts as cached. The summary then repeats the repro line of each
unsuccessful run ([test failures](#test-failures)). `--json` includes the same counts
under `summary`, with keys `passed`, `failed`, `timed_out`, `cached` and `not_run`.

### Test selection and scheduling

- **`--list`** prints the selected test instances. It honors every selection, seed
  and round option, runs no test or refusal case, and reads and writes no pass.
  The terminal prints one `DEFINITION` or `DEFINITION (seed S)` line per instance.
  For one package, `--json` prints a document with `mode: "list"` and a `tests`
  array. Each instance has a `definition` and a `seed`. The seed is null for an
  unseeded instance.
- **`--failed`** selects the recorded failed, timed out or stopped instances of the
  checked tests allowed by `--filter` and `--exact`. It keeps the history's order and
  selects each `(definition, optional seed)` once; an unseeded instance is not seed zero.
  A test that no longer exists is ignored. History lives in `--test-cache`, keyed by the
  canonical package directory. Executing any instance of a test replaces that test's
  entire failure set, leaving other definitions alone. `--list` and `--explain` never
  change failure history and show an empty selection if nothing matches it. Execution
  with no selected instances exits 2 unless there are refusal cases, which still run.
  `--failed` conflicts with `--sim`, `--seed`, `--seeds` and `--seed-base`. Remote tests
  select from client history, including an explicitly empty history, never the worker's.
- **`-j N`** runs up to N test instances at once. Each instance reaches, looks up,
  builds and runs its test on its own worker. Test builds share the compiler process's
  memory grant. Each admitted build uses one thread and releases its seat before
  launching the test. A test instance is admitted concurrently only while the sum
  of running instances' memory budgets fits the process memory cap; when none are
  running, the next instance is always admitted so a single test at or above the
  cap never deadlocks. A test that needs an exclusive run starts once the others have
  ended and runs alone. Rows, repro lines and the summary
  are the same at every N and print in selection order. A refusal sweep uses the
  jobs for ordinals of one test instance at a time.
- **`--fail-fast`** starts no test after the first unsuccessful run. Tests already
  running finish. Each test left unstarted prints `not run DEFINITION: --fail-fast after
  an earlier failure` and, under `--json`, is a row `{"definition", "engine",
  "passed": false, "not_run": true[, "seed"]}`. It cannot be combined with `--explain`.

### Test engines

`--backend ENGINE[,ENGINE…]` runs each selected instance on each named engine, in the
order given: `eval` (the CoreIR evaluator, inside the `hirsel test` process), `cranelift`
and `llvm`. Without it a test runs on Cranelift, or on LLVM with `--release` or an explicit optimization goal. An unknown
or repeated engine is a usage error. The package is checked once; each engine lowers the
checked product and runs it: each run is its own unit on the request's `-j` workers, a
native one through the executor's launches and an evaluated one on its worker. A test
passes only when its run passes on every engine, so a run on one engine that fails fails
the request.

Each JSON test result carries `engine` (the engine's name). With more than one engine,
the terminal label is
`DEFINITION (ENGINE)` or `DEFINITION (seed S, ENGINE)`, and `--test-outputs DIR` writes
each engine's streams under `DIR/ENGINE`. An evaluated run reports as a native run does,
by [PROG-3](programs.md)'s status table and cause lines, so its `failure` row has the
same fields. Its world is a model, and the evaluator runs a test only when the model
provides every parameter: `Clock`, which reads 1 first and advances by one per read;
`Random`, SplitMix64 seeded with the first eight bytes, little-endian, of
`H("hirsel.eval-random.v1", D)` ([PROG-10](programs.md#prog-10-code-addresses)), where `D` is the test's definition
path, so a test draws the same bytes on every evaluated run; and `Tasks`. A test that
takes any other capability (`Net`, `Dir`, `Secret`, `Telemetry` and the rest) stops on the
evaluator before it starts, and its failure names the parameter; a harness that sorts tests
by engine leaves such a test off the evaluator. The seed is not the runner's: a native
`Random` draws from the host, and `--seed` changes neither. Recorded passes are keyed by
engine; an evaluated run records none.

Modes that record, replay or report one engine's run are refused with several engines
or with `eval`: `--replay`, `--debug`, `--laws`, the coverage options,
`--property-corpus`, `--explain` and `--emulator`. `eval` also refuses `--sim`, `--seed` and
`--seeds`, and `--link-only` takes one native engine. `--test-timeout` bounds each
evaluated run's wall-clock execution time, excluding checking and lowering, and
reports the same `timed_out` verdict as native engines.

### Test failures

Every unsuccessful run carries the same two facts on both outputs:

- **Repro line.** One POSIX shell command, `hirsel test DIR --exact DEFINITION [--seed S]
  [--backend ENGINE] SETTINGS…`, that run from the same directory selects only that test
  at that seed and reproduces its run. `--backend ENGINE` names the run's one engine when
  the command named several. DIR is the package operand as typed (`.` when omitted).
  SETTINGS are every option of the original command as typed, in order, except selection
  (`--filter`, `--exact`, `--entry`, `--failed`, `--list`), rounds (`--sim`, `--seed`,
  `--seeds`, `--seed-base`), several engines (`--backend A,B`), scheduling (`-j`, `--fail-fast`) and
  report options (`--json`, `--laws`, `--test-outputs`), which change what is reported but not
  what runs. A word with a shell
  metacharacter is single-quoted. The terminal prints it as `  repro: LINE` under the
  failure row. The terminal summary prints one repro for each failure group.
- **`failure`.** Under `--json` the row has `failure: {kind, site, detail}` and
  `repro`. `kind` is the [FAIL-2](failure.md) primary cause (`Overflow`, `Bounds`,
  `Division`, `Unwrap`, `Fail`, `Cancelled`, `Capacity`, `OutOfTime`, `Stack`) with its
  `site` and `detail` (the `fail` text, the unwrap detail or the capacity request), and
  `causes` lists any further causes in the same shape. Otherwise `kind` is `error`
  (the program's `error: TEXT`, TEXT in `detail`), `exit` (another status, `status N`),
  `run_stop` (the stop's name), `not_started` (the reason), `signal` (the signal
  number and its name when known, such as `signal: 11 (SIGSEGV)`, in `detail`;
  the numeric `signal` is also a field of `failure`),
  `timed_out`, `stopped` (the runner stopped the run; `site` names a recording refusal
  site), `unobserved` (the run ended successfully but the law rows `--laws` asked for
  could not be observed; the cause in `detail`) or `failure` (a failure with no cause
  line; its last stderr line). `site` and
  `detail` are null when absent.
- **Nondeterminism.** An executed determined run whose status, stdout, stderr or
  requested observations contradict the recorded pass under its key
  ([PROG-4](programs.md#prog-4-tests)) fails with `kind` `nondeterministic`, whether or
  not the run itself passed. The runner never retries it: in Hirsel a determined run
  that changes is a runtime or runner fault, not a property of the test. `detail` is
  `differs from the recorded pass in PARTS`, PARTS the differing ones of `status`,
  `stdout` and `stderr`, or `observations` when only those differ. The failure adds
  `recorded: {status, stdout, stderr}` and `run: {status, stdout, stderr[, failure]}`,
  `failure` being the run's own failure in the shape above. For a received pass,
  `recorded.tester` gives the original signer’s key ID and `detail` includes it. The terminal row prints
  `nondeterministic, DETAIL` and both runs' outputs. A contradiction of this host's
  own pass (`disputes/<key>` in the pass store) makes the key ineligible for reuse
  until `hirsel cache gc` expires it, so a later run of it reports its own result. A contradiction of a received pass
  (`disputes/remote/<tester id>/<key>`) quarantines only that tester's pass of the
  key: this host's passes and other testers' still serve. A timed-out run is
  reported as `timed_out`, since a deadline is no evidence that the result changed.

A test's stderr never enters the JSON report outside a `nondeterministic` failure; the
terminal row still shows it. For a run that ends with `signal` or `exit`,
`--test-outputs DIR` also names the saved stderr file on the terminal and in the
JSON row's `stderr_path` (including when that run contradicts a recorded pass).

The terminal summary groups failures of the same test and engine by the kind
and full site of the first cause with a site. When the cause chain has no site,
the runner groups by the primary failure kind and detail. Groups print in
order of first occurrence with their run count and a repro for the lowest
seed in the group. The runner reports per-run rows, output files and kept
tapes individually.

### Admission sweeps

`hirsel test --fail-each admission` uses the diagnostic runtime to count the
test's positive byte admissions that fit ([MEM-21](budgets.md#mem-21-admission)). After the
baseline passes, the runner starts one fresh process per admission
and refuses that admission once with `Capacity`. Each process uses the same
test seed, starts in a fresh private working directory and writes a private
report. Launch charges
before the test runs and charges from an already admitted byte bound or
finalizer grant are outside the sweep. The admission of the bound or grant
itself can be refused.

A rerun may pass or let the injected `Capacity` escape as its only failure.
A different outcome, a changed admission prefix before the refusal, or retained
charges or host handles fails the sweep at that ordinal. The report names the
lowest failing ordinal, adds it as `failure.admission` under `--json`, and prints
the command to reproduce the sweep for that test, seed and engine. Sweep runs
do not read or write ordinary cached passes.

The sweep uses non-recording Cranelift and LLVM development builds.

Both refusal sweeps assign ordinals in increasing order and run up to `-j`
at once within one test instance. When set, `HIRSEL_JOBS` caps that width.
Without `-j` the width is the available CPU count capped by `HIRSEL_JOBS`.
Instances requiring exclusive host access and emulated instances sweep
serially. When the runner observes a failed ordinal, it assigns no further
ordinals. In-flight runs finish so the runner can report the lowest failure
with its own output.

### I/O sweeps

`hirsel test --fail-each io` runs each selected test once to record the guest
I/O operations it issues, in order, and then runs it in a fresh process for
each recorded operation. Each pass uses the same seed, a fresh private
working directory and its own report. The operation at the selected one-based
ordinal returns
its typed I/O failure with zero bytes committed. For file and stream I/O
this is `Other(EIO)`. Cancellation and authority refusals take precedence.
The ordinal counts the original guest operation once, including when it
parks before issue. Resumption, internal retries, delivery, resource
closure, other cleanup and launcher I/O are outside the sweep. Infallible capability reads and waits
are outside the sweep.

A test must pass with the injected error for each ordinal. A different
operation or source site in the prefix through that ordinal fails the
sweep. The report names the lowest failing ordinal and its repro command.
Under `--json` the ordinal is `failure.io`. The runner bypasses the
ordinary test pass cache and uses the diagnostic runtime with
non-recording Cranelift and LLVM development builds.

### Test outputs

- **`--test-outputs DIR`** writes the standard output and standard error of every
  reported run, executed or replayed from a recorded pass, to
  `DIR/DEFINITION.stdout` and `DIR/DEFINITION.stderr`, or `DIR/DEFINITION.S.stdout`
  and `.stderr` for seed S, creating the directories the definition path names and
  replacing an existing file. Workspace members share `DIR`. Each definition
  path includes its package identity. A run the runner stopped, a not-run instance and a
  refusal case write nothing. A failed write fails the request after its report. This
  is the machine channel for a test's exact output bytes; the JSON report carries
  `stdout` only. It cannot be combined with `--link-only`.

### Test debugging

`hirsel test --debug` builds the selected tests on the recording build and records each
determined run. Each invocation owns one report, shared across its workspace members.
Only a failed run with a complete, validated tape can publish a file at
`TEST_CACHE/test-reports/REPORT/ROW.tape`. The absolute path names an owner-private
report with a random 128-bit ID and the row's ordinal. The row identifies the member,
engine and seed. Publication is durable and never replaces an existing path.
Passes, cache hits, later invocations and ordinary cache collection do not release a
reported tape. Release finished reports explicitly with
`hirsel cache gc --test-reports [--test-cache DIR]`.

`--debug-report-bytes N` accepts a decimal `u64` only with `--debug`. It defaults to
128 MiB. Zero runs the tests without retaining tapes. Each in-progress recording
stops recording, not executing the test, if it would exceed the cap. Finished tapes
share the invocation's cap and are retained in report order. This is not a limit on
the total size of reports from multiple invocations.

Each kept local tape adds these lines under the failure row's `repro:` line:

- `  replay: LINE` is the repro line without `--debug` and with `--replay --tape TAPE`
  added. It builds the test's replay build and runs it on the kept tape instead of
  recording a new one. The row passes when the replay ends `Sealed`, which means the
  run reached the recorded outcome, the failure included. Any other verdict fails the
  row with its `replay: VERDICT` line.
- `  debug: hirsel debug TAPE` opens the tape in the debugger<!-- doc-ref: planned -->.
- `  release reports: LINE` names the explicit collection command for this cache.

Under `--json` the failing row has `tape`, the kept tape's path, `replay`, the
replay line, and `tape_release`, the release command. A remote result instead
links to the client's verified copy, not the worker's spool, and does not offer
local replay as a substitute for the target's recipe. Client retention is capped
independently of the target's transport ceiling; transport failures use
`tape_unavailable`. A failing run whose tape
was not kept has `tape: null` and `tape_unrecorded`, the reason, and the terminal prints
`  no tape: REASON`. A run that is not determined, for example one whose entry is
granted a live provider, records no tape, and its reason is `not determined: ` followed
by the [eligibility](#test-rounds-and-explanation) reason `--explain` prints. A timed-out
or truncated run also keeps no tape. The repro line keeps `--debug`, and `--failed` reruns
with it when it is given again. `--debug` refuses `--replay`, `--property-corpus` and
`--link-only`. Without `--debug`, `hirsel test` writes no tape.

The package's [refusal cases](programs.md#refusal-cases) run before its tests.
They run in every round and are not affected by test selection. `--explain` and
`--link-only` run no case. The terminal prints `pass checked refusal PATH` or
`fail checked refusal PATH` for each case, followed by one indented line per
failure, and the summary names each failed case as `refusal case PATH`. A case
counts once as passed or failed. Under `--json` each case is a row of `tests`
with keys `definition` (the case's path as `tests.refusals` lists it),
`refusal: true`, `passed`, `source: "checked"` and `failures`, a list of
strings. `hirsel test` exits 0 when every selected test and every case passes,
1 when any fails, and 2 when the package has neither a selected test nor a
refusal case.

A local `hirsel test --fixture NAME=DIR` makes an existing directory available
to a test's `Dir` parameter named `NAME`, with read-only authority. A manifest's
`ReadOnlyDir("NAME")` or `InstalledDir("NAME")` can also refer to the binding. A relative `DIR` resolves
from the invoking directory. A workspace test passes explicit `--grant Exec=…`
and `--grant Foreign=…` options to each selected member. A `Foreign[I]` parameter
needs a test binding for its exact interface. A manifest's `Foreign("DEFINITION")`
grant supplies that binding. An external native interface also requires explicit host
approval. Pass `--grant Foreign=DEFINITION` to supply approval and, when needed,
the test binding. A contained interface can use its manifest binding on its own
under [FFI-14](foreign.md#ffi-14-determinism-traps-and-replay).

## Registry publication and routing

Phase 1 routes each scoped package by longest whole-component prefix in the invoking user's
`hirsel/config.hcfg`. A route pins its HTTPS origin, both log keys and a trust policy.
The toolchain ships a built-in `Global` route to `https://pkg.hirsel.ai` with the public log and
legal keys and the deployed quorum; today that is `Preview`, the single-operator signed-log
wipeable preview (quorum 0). A user `Global` row replaces it, and longer user prefixes win over
it. A `Witnessed` route requires two independent witness pins.
`hirsel build --emit recipe --code-store DIR` keeps its executable recipe meaning.
Scopes, grants, proofs and the wire are specified in [the registry protocol](registry.md).

### Commands

| Command | Does | Signer's role |
|---|---|---|
| `hirsel publish [DIR] [--workspace]` | Checks, packs, routes, signs and uploads releases under enrolled scopes, then verifies inclusion and prints the receipt. Every non-toolchain dependency in the checked closure needs a matching release at the receiving registry; local Git pins stay exact ([Packages](packages.md#6-publishing-a-library)) | Owner or publisher |
| `hirsel registry keygen PATH [--json]` | Creates an ML-DSA-65 seed-only PKCS#8 PEM file at PATH with mode 0600, creating missing parent directories and refusing an existing file. Prints the path, algorithm, fingerprint and public subject. The JSON object also includes the base64 public key in `public_key`. | None |
| `hirsel registry enroll (SCOPE \| --self-certified)` | Enrolls a scope without a release (below) | Member of the new grant set |
| `hirsel registry whoami` | Lists the signers the client can use and, for each, the scopes where it holds a grant and its role, each checked against the scope's newest bind or rebind entry | None |
| `hirsel registry scope SCOPE` | Prints the scope's proof channel and evidence, its grants, its generation history, its packages and the route's preview or witness state | None |
| `hirsel registry grant SCOPE (KEY \| --agent FINGERPRINT \| --ci WORKFLOW) --role ROLE [--labels a,b] [--advise]` | Adds one grant, or replaces the grant its subject holds, by a rebind | Owner |
| `hirsel registry revoke SCOPE (FINGERPRINT \| WORKFLOW)` | Removes one grant by a rebind | Owner |
| `hirsel registry ci init` | Writes the forge's CI file and grants its workflow a publisher role | Owner |
| `hirsel registry retire NAME@VERSION --reason REASON` | Logs a retirement; REASON is `security`, `deprecated`, `invalid`, `renamed` or `other` | Owner |
| `hirsel registry reinstate NAME@VERSION` | Logs a reinstatement | Owner |
| `hirsel registry advise NAME@VERSION (--osv FILE \| --withdraw OSV-ID)` | Logs an advisory with its OSV sidecar, or its withdrawal | Owner, or publisher with `advise` |
| `hirsel registry recover SCOPE --code-file PATH` | Signs with the recovery owner to grant a new owner key (below) | Owner (recovery) |
| `hirsel registry watch SCOPE... [--expect FINGERPRINT]... [--retire-unexpected]` | Replays both logs and reports every release, rebind and status event since its last run (below) | Owner, for `--retire-unexpected` |
| `hirsel registry takedown NAME@VERSION --reason TEXT` | Logs a legal removal, signed with the registry's legal key | Legal key |

`retire`, `reinstate` and `takedown` take an optional `-m TEXT` message. Each status command
finds the root and its previous event itself from the verified logs. `--withdraw` resends the
current OSV record for that ID with `withdrawn` and `modified` set. A mutating command derives
the scope's current generation from the verified release log; it never takes one as input.

`grant` gives the subject named by KEY, a file holding one OpenSSH public key line
(`ssh-ed25519` or `sk-ssh-ed25519@openssh.com`) or one canonical subject wire array; by
`--agent`, the ssh-agent key with that fingerprint; or by
`--ci`, the `oidc` subject for WORKFLOW in the repository of the
current directory's `origin` remote, whose numeric ID the client reads from the forge's
public API. `--environment NAME` sets that subject's environment,
which is otherwise null. ROLE is `owner` or `publisher`. A publisher grant takes
`--labels a,b`, a list of package labels that is otherwise null,
and `--advise`, which adds `advise` to its actions. `revoke` names
the grant by fingerprint or by workflow path; a workflow path that matches more than one
grant is a usage error.

`hirsel registry ci init [--forge KIND] [--environment NAME] [--labels a,b]`
detects the forge from the `origin` remote when `--forge` is omitted or `auto`. Select another profile with
`github`, `gitlab`, `forgejo` or `sourcehut`. It reads the repository's numeric ID from the
forge's public API where the forge exposes one, writes a job that runs `hirsel publish --json`
on tag pushes in environment NAME (default `release`), and grants that workflow a publisher
role. The GitHub job is `.github/workflows/hirsel-publish.yml` with `id-token: write`. The Forgejo job is `.forgejo/workflows/hirsel-publish.yml`. The SourceHut job is `.build.yml`. The
GitLab job declares `id_tokens` with `HIRSEL_ID_TOKEN` and audience equal to the origin, and
`timeout: 15m`; it is written as `.gitlab-ci.yml` when that file is absent, and otherwise
the command refuses with `usage` and carries the job text in the refusal. For a forge without
an OIDC issuer, the command makes a new Ed25519 key, grants it a publisher role, writes its
private key to a mode 0600 file, and reports the path for the CI secret read through
`HIRSEL_SIGNING_KEY`.

`watch` keeps its last verified heads per scope under `$XDG_STATE_HOME/hirsel/watch`. An
event is unexpected when its signer is neither named by `--expect FINGERPRINT`
nor, without that flag, one of the signers the client can use. With `--retire-unexpected` and
an owner signer, it retires each unexpected release and reports the retirements. It runs once
and exits, so cron, CI or a resident agent can run it.

### Signers

The client discovers signers in this order and reports the one it chose:

1. Explicit: `--key PATH`, a Hirsel key-store PKCS#8 file or an OpenSSH private key file, or
   `--agent-key FINGERPRINT`, an ssh-agent key. An explicit signer is
   the only candidate.
2. Environment: `HIRSEL_OWNER_KEY` and `HIRSEL_SIGNING_KEY`, each a path or PEM text; a GitHub
   Actions job (`ACTIONS_ID_TOKEN_REQUEST_URL` and `ACTIONS_ID_TOKEN_REQUEST_TOKEN`), from which
   the client requests a token with the per-intent audience; a GitLab job's fixed-audience
   token in `HIRSEL_ID_TOKEN`.
3. Local: the Hirsel key store `$XDG_DATA_HOME/hirsel/keys/`, then the ssh-agent's
   Ed25519-family keys, then `~/.ssh/id_ed25519`.

The key store holds Ed25519 keys as RFC 8410 PKCS#8 and ML-DSA-65 keys as RFC 9881 seed-only
PKCS#8, one file per scope named by the scope with `/` written as `_`, mode 0600. Without an
explicit signer the client signs with the **least-privileged** candidate whose grant permits
the action: a publisher listing packages, then a publisher for every package, then a
publisher with `advise`, then an owner. Ties go to discovery order. A publish therefore signs
with a publisher key whenever one holds a grant, and owner keys sign only grant changes,
retirements and reinstatements. One fixed-audience token signs one intent; the client never
offers it for a second.

### Enrollment

`hirsel publish` never enrolls a scope or generates keys. Before discovering signers or
submitting any selected member, it verifies that each routed scope is bound at a fresh
checkpoint. If any scope is unclaimed, even with `--dry-run` or `--yes`, it refuses with
`registry_enrollment_refused`, effect `none`, and a `result.missing_scopes` list of
`{origin, scope, next}` entries. A failed checkpoint or trust check is not proof of absence.

```text
hirsel registry enroll (SCOPE | --self-certified) (--owner KEY | --generate-owner)...
    [--publisher KEY]... [--ci WORKFLOW [--environment ENV]] [--generate-recovery]
    [--key PATH | --agent-key FINGERPRINT] [--dry-run] [--yes] [--wait DURATION] [--json]
hirsel registry enroll --resume SCOPE
    [--key PATH | --agent-key FINGERPRINT] [--dry-run] [--yes] [--wait DURATION] [--json]
```

Enrollment logs a scope binding without a release. The initial grant set contains exactly
what you choose: `--owner KEY` adds a public key as owner, `--generate-owner` creates a
local ML-DSA-65 owner, and `--generate-recovery` creates an additional owner (see below).
`--publisher KEY` and `--ci WORKFLOW` grant publish-only access to all packages. Discovered
signers get no grants by default. The signer must already be in the chosen set; for forge
key-list proof it must also be an eligible listed key. Otherwise use the scope's line-based
proof channel. `--self-certified` takes no scope: it derives `k.hirsel.ai/FP` from the entire
canonical grant set and needs no outside proof.

Dry-run writes no keys or enrollment plan. With new keys it shows placeholders rather
than a proof line, intent digest, or derived scope name; with all public subjects supplied
it shows the actual digest. A live run validates the route, signer, proof channel and any
single-owner confirmation before writing keys. It saves the exact plan before submission.
If the proof line is not visible, exit 7 (`pending-proof`) reports the line, where to put it,
the grants, and a `--resume SCOPE` command. Resume uses the saved grant set and verified
route, without accepting grant or generation flags. After an uncertain reply it checks the
verified genesis for the exact intent rather than adopting a different binding. `--wait
DURATION` waits for the line before submitting.

**Recovery owner.** The client draws a 32-byte seed, derives the ML-DSA-65 key with
`secret.sign_key_from_seed`, and adds it as an owner. It writes the recovery code once to
`$XDG_DATA_HOME/hirsel/recovery/<scope>.txt` (the scope with `/` written as `_`), mode
0600, and never to stdout, stderr or the key store. The code is base32 of the seed (52
characters), `-`, and the first 4 base32 characters of H("hirsel.recovery-check.v1", seed),
where H is the length-framed SHA-256 of [Packages §1](packages.md#1-canonical-library-content).
The receipt names the file's path and the key's fingerprint only. While that file exists,
every receipt from a command on that scope, and `whoami`, carry the warning
`recovery-on-disk`. `hirsel registry recover SCOPE --code-file PATH [--revoke FINGERPRINT]...`
checks the code's check group, rebuilds the recovery signer, makes a new ML-DSA-65 owner key
in the key store, and signs a rebind that grants it and removes each `--revoke` grant. It
refuses with `usage` when the key store already holds a key for the scope.

### Agent contract

Every registry command follows these rules:

- **No command reads stdin or a terminal.** No command prompts or waits for a key. Output is
  the same with and without a terminal except for colour. Secrets come from files and the
  environment named above. **Run with stdin closed and no terminal, every command either
  completes or exits with a code from the table below.**
- **`--json`** writes one [v2 envelope](#machine-output) on every exit path,
  including usage errors. Read receipts under `result`, refusals under `error`,
  and diagnostics at the top level. Progress may go to stderr. No receipt or
  refusal carries secret material; it names file paths and fingerprints.
- **`--dry-run`** on a registry write command prints the plan, signs nothing and submits
  nothing. Newly generated enrollment keys and any values derived from them are shown as
  placeholders.
- `--yes` is required for exactly two hazards, and for nothing
  else: a rebind that removes or demotes the signing owner's own grant, and a grant set that
  would hold exactly one owner, including at genesis. Without it the command exits 4 with
  `needs_yes` and changes nothing. Authority
  consent for a dependency is `--allow` ([Adding a dependency](#adding-a-dependency)).

| Exit | Meaning | Example `error.code` |
|---|---|---|
| 0 | Done | No error |
| 1 | Internal error | `internal` |
| 2 | Usage error | `invalid_input` |
| 3 | The registry refused the request | `registry_role`, `registry_quota`, `registry_check_failed` |
| 4 | An explicit flag is required | `needs_yes` |
| 5 | Transient; read `error.retry.after_seconds` | `registry_busy`, `registry_rate_limited`, `registry_forge_unavailable` |
| 6 | A checkpoint, proof, signature or witness quorum did not verify | `registry_trust` |
| 7 | Waiting on an outside proof | `registry_pending_proof` |

A publish receipt includes the package `name`, `version`, `root`, `release`,
`mode`, `scope`, `signer`, `card`, and Directory `url` under `result`. A workspace
receipt lists its members under `result.members`; on a partial publication this
records which members committed. Generations and leaf indices are decimal
strings, as on the wire. Registry warnings such as `registry_recovery_on_disk`
are items with `severity: "warning"` in top-level `diagnostics`.

The workspace form publishes dependencies first, stops at the first refusal, and reports
which members committed. A retry resumes by verifying those releases.

## Exporting library assets

`hirsel assets export [DIR] --from ALIAS --output OUT [--frozen] [--package-store DIR] [--libraries ROOT]`
writes the companion files of the selected member's direct dependency. Repeat
`--from` for several distinct aliases. It reads verified local package content or
the captured workspace member. It never fetches. `--frozen` requires a current lock.
Unbound, transitive-only, toolchain and asset-free aliases fail before publication.
OUT must be absent or an empty directory.

Files appear byte-for-byte at `OUT/<alias>/<path>`, preserving relative imports.
`OUT/assets.json` is an array sorted by alias and path. Each row names `alias`,
`package` (declared name), `version`, `root` (including `sha256:`), package-relative
`path`, integer `bytes`, lowercase hex `sha256` and `sri` (`sha256-` followed by
standard padded Base64 of the raw SHA-256 digest).
`audit` and `update` report the asset count, raw byte total and paths alongside
each affected dependency card. The JSON package or change row carries the note
in `assets`. The note leaves the authority verdict unchanged.

## Vendoring a workspace

`hirsel vendor [DIR] (--output STORE | --archive FILE) [--package-store CACHE]` exports the locked workspace's
effective published roots from the warm package store. `DIR` defaults to the current directory.
`STORE` names an absent or empty directory relative to the workspace root. For example, run
`hirsel vendor --output vendor` from that root and commit `vendor/`. In a fresh checkout,
run `hirsel check --frozen --package-store vendor` from the same location, naming a member
directory for a workspace with a virtual root. The snapshot preserves the build inputs.
It does not establish current registry status. [Package store](packages.md#7-package-archives-fetching-and-the-store)

`--archive FILE` writes the same closure, with the lock, as one file for a CI cache.
`hirsel vendor info [DIR] --json` returns `result.key`, or a `result.skip` reason when the
workspace or its lock is absent. `hirsel vendor import [DIR] --archive FILE --package-store STORE` verifies the whole
file against `hirsel.lock` and installs it at an absent or empty `STORE`; it exits 66 for a
missing file, 65 for an archive it refuses and 2 for other errors, and a refusal leaves
`STORE` unchanged. Give each job its own `STORE`, and save under the key the export printed.

## Finding libraries

`hirsel search QUERY [--local|--offline|--registry] [--symbol|--code] [--pure] [--authority KIND] [--allow KIND,...] [--scope PREFIX] [--limit N] [--registry-origin URL] [--json]`
searches the signed toolchain catalog and cached direct dependencies in `hirsel.lock`, then
makes one request to the package directory at `https://pkg.hirsel.ai`. The output puts local
modules first and includes public exports, authority, and the command to install a registry
package. A locally matched identity takes precedence over a duplicate registry package.

- `--local` and `--offline` are aliases for a search that makes no network requests.
  `--registry` searches the package directory only. `--code` implies `--registry`.
- `--symbol` searches public names and signatures. `--code` searches verified registry
  source lines. `--limit` defaults to 10 results per source and accepts 1 through 100.
- `--pure` requires a checked pure authority verdict. `--authority KIND` requires the
  named reached kind. `--allow KIND,...` sets a ceiling on reached kinds.
  `--scope PREFIX` restricts the package scope. The registry applies filters before
  limiting the results.
- The JSON v2 read envelope reports `result.query`, `result.mode`, `result.sources`,
  `result.local`, and `result.registry`. `sources.registry.status` is `ok`, `skipped`,
  or `unavailable`. If the directory is unreachable, the default search preserves local
  results, adds a warning to `diagnostics`, and exits 0. Registry-only searches exit 75.
  Locked declarations without compiler-verified authority are marked `unknown`.

`hirsel info TARGET [--interface] [--module MODULE] [--authority] [--deps] [--source PATH] [--registry-origin URL] [--json]`
reads a card for `core`, `std`, a qualified module such as `std.json`, a shipped toolchain
package, a locked dependency alias, or a registry identity such as `hirsel.ai/postgres@1`.
Append `/VERSION` (for example `/1.0.2`) to select an exact registry release.
Local targets are always offline. Registry targets make one request.

`--interface` prints the available checked exports, `--module MODULE` restricts the module,
and `--authority` and `--deps` select details for display. In JSON, the card includes the
available interface, authority, and dependency metadata. Local cards have `install: null`.
The registry may return an interface cursor for a large package. Use `--source PATH` on
its own to read one package-relative source file.

## Adding a dependency

`hirsel add SOURCE [--as ALIAS] [--allow KIND,...] [--root sha256:HEX] [--workspace] [--plan] [--package-store DIR] [--libraries ROOT] [--json]`
binds one dependency in the nearest package manifest and updates `hirsel.lock`. The row's key
is the alias, the last component of the package name unless `--as` gives another; the row
holds the package's scoped name, major, root and source. `SOURCE` is an
`https://` URL (one archive), a git source `git+https://HOST/PATH[?dir=DIR][#REF]` or its
shorthand `github:OWNER/REPO[/DIR][@REF]` (a commit, bound by `git` and `rev`; untagged, the
default branch's tip), a repository on this machine at a full commit id,
`git+file:///PATH[?dir=DIR]#COMMIT` or `PATH@COMMIT` with `PATH` starting `/`, `./` or `../`
(read from its git directory, never its work tree; a `PATH` inside the work tree names the
package directory), a `.hpkg` path (inside the workspace bound by its path, outside it put in
the package store and bound to the store), a `sha256:` root already in the package store, a toolchain
`NAME@MAJOR` (a bare name), a listed member's directory, or a scoped registry name with optional major or exact version.
`hirsel add --help` and every refused `SOURCE` list these forms with one example each.

For private HTTPS repositories, set an [exact Git credential route](hcfg.md#private-git-credentials)
in your user configuration. No command-line option or package manifest carries
the token. `add`, `update` and online locked fetch use the same binding; verified
copies remain usable in `--frozen` mode without the token file.

New dependency rows use the `hirsel fmt --data` layout. Rebinding an existing row
preserves the bytes outside the edited values ([HCFG editing](hcfg.md#editing)).
`add` never moves a root already
bound to the same source; that is `hirsel update`. `--workspace` declares it in the root's
workspace's dependency table and binds the member with `Inherit`. It verifies any archive and
resolves the workspace before publishing the manifest. `--plan` reports the proposed bindings,
file hashes, root and version changes, and export differences. The row's authority ceiling
is exactly the `--allow` list (empty without it); a package whose authority card reaches a
kind outside it is refused with exit 4 and `error.code: needs_allow`, naming the `--allow` list to
rerun with. A registry add prints its consent card (release, mode, scope proof, card, age,
status, advisories, confusable names). `add` never reads a terminal. Add and update return a v2
operator receipt under `--json`, one object on every exit. Exit 0 means the requested plan or edit succeeded, 1 means a
definitive refusal or failed publication, 2 means invalid or stale input, 4 means `add`
needs `--allow`, and 75 means the edit is blocked. [Packages](packages.md#adding-a-dependency)

## Updating dependencies

`hirsel update [ALIAS|ID[@VERSION]] [--plan] [--package-store DIR] [--libraries ROOT] [--json]`
re-reads the named dependency rows' sources (a git row's `ref`, a URL or archive's bytes),
rebinds rows whose source now yields another root, and, for every identity whose edges do not
agree on one root, selects the highest root every edge accepts and writes it to the root
manifest's [`selections` field](hcfg.md#selections). It checks the edited workspace
on an overlay first and writes nothing when the check fails. It prints each changed package's versions and roots, each
library now built against another version than it was published with, and each package's
per-export authority diff. Named registry selection verifies inclusion and replays the status
log under the configured trust policy. Unqualified add and update require the minimum age
set by [`host.registry.min_age_s`](../launch-settings.md#host-registry-min-age-s). An exact
version bypasses age only. A retired pin whose sole fix is younger blocks update and reports the
exact upgrade command. An edit that expands reachable authority within the declared ceiling
requires a decision. Save its JSON receipt to pass it to
`hirsel op decide @RECEIPT.json --decision FILE`.
Update refuses `--locked` and `--frozen`, takes `--offline`, and its exit statuses are
`add`'s except 4. [Packages](packages.md#updating-dependencies)

## Auditing dependencies

`hirsel audit [DIR] [--release] [--libraries ROOT] [--json]` prints, for every package of the
workspace's closure but the toolchain's, its version, root, source and binding row, every edge
whose effective root differs from the one its publisher tested, and its authority card:
carried authority, reached kinds and verdict. It exits 2 when a row's `authority` does not
cover what its package reaches. For registry roots it checks both logs and reports retirement,
takedown and active OSV advisories. Failure to verify a fresh complete status prefix refuses
the audit. Toolchain bindings, including bundled `std`, contribute no dependency rows. An empty
successful report is expected when the project only uses toolchain packages.
By default audit checks the same test sources and bindings as `hirsel check` and uses the
test lock when one is required. With `--release` it checks production sources and bindings
using `hirsel.lock`.

With `--json`, each card maps every reached kind to one witness call path, for the
package and for each export; the package's paths are the ones the `authority exceeded` refusal
prints. [Registry verification](registry.md#3-the-two-logs) [Packages](packages.md#auditing-dependencies)

Audit checks the pinned releases regardless of their age. When it reports retirement,
`hirsel update --plan` checks for replacements under the configured registry cooldown.
A checkpoint conflict refuses the audit with `registry_trust`. Keep the local checkpoint
when reporting the conflict to the registry operator.

`hirsel audit [DIR] --since REV [--release] [--libraries ROOT] [--json]` compares the workspace's own
packages with themselves at the Git revision REV, without touching the checkout. For each
export it lists the kinds newly reached, each with its witness path, and the kinds no longer
reached. Kinds are coarse, so a wider directory or address range under a kind already reached
does not show. It exits 2 when an export reaches a new kind, and reads no registry status.
[Packages](packages.md#auditing-dependencies)

## CPU profiles

```text
hirsel prof run [package-dir] [build-opts] [--tasks] [--mem[=sampled]] [--out FILE.hprof] [--set KEY=VALUE] [--pmu LIST] [--kernel] [--json] [-- args...]
hirsel prof replay [package-dir | --inputs MANIFEST] --tape TAPE [--entry DEFINITION] [--tasks] [--mem[=exact|sampled]] [--set KEY=VALUE] [--out FILE.hprof]
hirsel prof attach <PID> [--duration SECS] [--set KEY=VALUE] [--pmu LIST] [--kernel] [--debug PATH] [--out FILE.hprof]
hirsel prof symbolize PANIC-LOG IMAGE
hirsel prof residue MODULE --inputs MANIFEST --store DIRECTORY -o FILE -- FUNCTION...
hirsel prof summary <FILE.hprof> [--json]
hirsel prof tail <FILE.hprof> [--limit N] [--json]
hirsel prof schema <FILE.hprof> [--json]
hirsel prof top <FILE.hprof> [--by self|inclusive] [--event NAME] [--group def_path|instance] [--filter GLOB] [--limit N] [--json]
hirsel prof annotate <FILE.hprof> <DEF_PATH|FILE:LINE> [--json]
hirsel prof peak-mem <FILE.hprof> [--limit N] [--json]
hirsel prof callers <FILE.hprof> <DEF_OR_SYM> [--depth N] [--json]
hirsel prof callees <FILE.hprof> <DEF_OR_SYM> [--depth N] [--json]
hirsel prof diff <BASE.hprof> <HEAD.hprof> [--by self|inclusive] [--group def_path|instance] [--min-delta-pct PCT] [--json]
hirsel prof sql <FILE.hprof> "<SQL>" [--limit N] [--timeout-ms MS] [--json]
hirsel prof export <FILE.hprof> --format pprof --out <PATH>
```

The residue command checks and links the named functions and writes a tab-separated
report for their call closure. Each row identifies the function, enclosing natural
loop headers, block, instruction or terminator, source location and condition.
An empty header field denotes a site outside a natural loop. `implied` means the
analysis establishes the condition at that site. `open` gives the fact still
needed. The report includes source decisions and checks on failure or growth paths.
The counts describe checked CoreIR before backend optimization.

See [live capture](profiling.md#linux-sampling), [tape replay](profiling.md#tape-replay),
[memory and budgets](profiling.md#memory-and-budgets),
[profile queries](profiling.md#query-results), and
[runtime archives](profiling.md#runtime-archives).

### Host-sealed secrets

On the operator's machine, generate a random 32-byte recovery key and keep it in
operator-controlled secret storage. `hirsel secret recovery-public` reads its raw
bytes on standard input and prints the public recipient in hex. On the target, run
`hirsel secret init --recovery-recipient HEX --state DIR`. Keep the printed host
recipient with the target's trusted pin. `hirsel secret status` opens the host seal
and reports the active mode, host recipient and recovery recipient. With `--manifest PATH`
(either a directory containing `hirsel.hcfg` or a direct `.hcfg` manifest path),
`hirsel secret status` compares the manifest's declared sealed secret bindings against the
host's sealed secret inventory without exposing secret values, reporting each binding as
`present`, `missing` or `stale` (in a human-readable table by default, or structured JSON
with `--json`). It exits `0` when every required manifest binding is `present`, and `1`
when any required binding is `missing`. Commands that access host state accept either
`--state DIR` or the selected local operator context.

```sh
hirsel secret set api_token --state DIR
hirsel secret rotate api_token --state DIR
```

A terminal prompts with echo off. A pipe supplies exact bytes, including any final
newline. Set creates generation 1 and refuses an existing name. Rotate verifies the
current generation and stages its successor. Both verify the staged ciphertext on
the target before replacing the active file. A running process keeps the right it
already received.

To provision from a separate machine, encrypt to the target's pinned public
recipient. Only the resulting envelope needs to be transported. The target checks
the name and generation against the authenticated envelope before installing it.

```sh
hirsel secret encrypt api_token --recipient HEX --generation 1 > api.envelope
hirsel secret set api_token --encrypted --state DIR < api.envelope
```

For rotation, encrypt for the next generation and use `rotate --encrypted`. Back up
`DIR/sealed`, including its recovery envelope. To adopt a restored backup, run
`hirsel secret recover --state DIR` on the replacement host with the raw recovery
key on standard input. Recovery verifies the public recipient before switching the
machine seal. It preserves current application and certificate key generations.

### Front DNS records

`hirsel front add` idempotently upserts `A` and `AAAA` DNS records for one or more front
names using the DNS provider credentials already configured in `host.certs.dns`
(`host_v1.Host`), reusing host-sealed (`Sealed`), file (`File`), or environment
(`Environment`) bindings without a separate secret store.

```sh
hirsel front add app.example.org --address 203.0.113.10,2001:db8::10 --ttl 60 --state DIR
hirsel front add --manifest deploy/stack --address 203.0.113.10 --proxied --context prod --json
```

Pass one or more positional front `NAME` arguments (including wildcards such as
`*.example.org`) or `--manifest PATH` (a directory containing `hirsel.hcfg` or a direct
`.hcfg` file) to reconcile every DNS front name declared in `deploy.serve`. `--address`
accepts a comma-separated IPv4 (`A`) and/or IPv6 (`AAAA`) address (at most one of each).
Host settings are read from `--settings FILE`, otherwise `STATE/host.hcfg` (or
`/etc/hirsel/host.hcfg` for the default host state). When `--provider NAME` is omitted,
the longest matching zone suffix in `host.certs.dns` is selected (or the sole configured
entry). Each record is created when absent, updated in place when the address, TTL, or
proxy flag differs, and left untouched as `unchanged` when already matching. `--ttl N`
defaults to `60` seconds (range `1..=86400`). `--proxied` enables Cloudflare proxy mode
with automatic TTL (`1`) and is refused by Route 53. Invalid addresses, missing or
ambiguous providers, unreadable credentials, and provider HTTP refusals exit non-zero.

### Offline documentation

`hirsel docs` searches, views, and exports the signed offline documentation sidecar
bundled with the running Hirsel installation under `<Installed.root>/share/hirsel/docs/`.
The compiler resolves `<Installed.root>` from its physical executable path, so extracted
release tarballs, managed toolchain generations, and Homebrew keg installations
(`bin/hirsel -> ../Cellar/hirsel/<ver>/libexec/hirsel`) locate the sidecar identically.

```sh
hirsel docs search "OWN-7" --limit 10 --json
hirsel docs show guide/primer
hirsel docs dump ./hirsel-docs --json
```

For a subsection, pass its `ID#anchor` from `hirsel docs search` to `hirsel docs show`.
On earlier releases without `hirsel docs`, run `hirsel explain primer` offline.

Before reading or decompressing any `.zst` bundle, `hirsel docs` verifies
`share/hirsel/docs/manifest.v1` against the compiled-in release trust anchor
([signed release statements](release-statements.md#documentation-sidecar-manifest)),
requires exact agreement with the running compiler's release tag and executable SHA-256,
opens sidecar files with `O_NOFOLLOW`, and checks each blob's compressed size and SHA-256
before bounded zstd decompression.

- **`hirsel docs search QUERY [--section SECTION] [--limit N] [--package-store DIR] [--json]`**:
  ranks matches deterministically across `index.zst` (allowlisted guides, language/system
  specifications, diagnostic rules and examples, launch settings, and checked `core@1`,
  `std@1`, `store@1`, `runner@1` symbol interfaces) plus the read-only overlay of direct
  locally locked dependencies. `--limit` defaults to `20` (range `1..=100`).
- **`hirsel docs show ID [--package-store DIR] [--json]`**: prints one verified built-in
  document (`ID`), one heading subsection (`ID#anchor`), or one overlaid dependency
  declaration (`dep/<alias>/<module>` or `dep/<alias>/<module>/<name>`). Only the single
  section bundle holding `ID` is verified and decompressed.
- **`hirsel docs dump DIR [--json]`**: stages and atomically writes all verified built-in
  sidecar documents (with validated relative paths and `MANIFEST.json`) into a fresh
  directory `DIR`. Existing paths are refused with exit `2`. Third-party dependencies are
  never written into a dump.

When invoked inside a package with `hirsel.hcfg` and `hirsel.lock`, `search` and `show`
overlay public Hirsel declarations (`pub fn`, `pub type`, `pub const`) from direct locked
dependencies read-only and offline: `hirsel.lock` is never modified and no network request
is made. Missing local dependency bytes produce a non-fatal warning diagnostic while
built-in documentation stays usable. Third-party prose files (`README.md`, `USAGE.md`,
`AGENTS.md`) are excluded from `search`, `show` and `dump`. Every overlaid dependency entry
is labeled `untrusted_third_party` with its alias, package identity, version, and content root.

With `--json`, all three commands emit the canonical `v: 2` envelope (`docs search` and
`docs show` use contract `read`; `docs dump` uses contract `execute` with effect
`committed`). Non-fatal overlay notices appear in top-level `diagnostics` with severity
`warning`. Distinct offline failures use dedicated codes and exit statuses:

| Condition | `error.code` | Exit |
| --- | --- | --- |
| Missing installation or `manifest.v1` | `missing_file` | `66` |
| Validly signed sidecar for another release tag or compiler binary | `release_mismatch` | `1` |
| Bad signature, untrusted signer, hash/size mismatch, symlink, or corrupt zstd | `integrity_failure` | `6` |
| Unknown document ID or anchor | `invalid_input` | `1` |
| Invalid flags or existing `dump` destination | `invalid_input` | `2` |
| Local filesystem I/O failure | `filesystem` | `75` |

The compiled-in `hirsel explain` offline guides (`primer`, `first-day`, `cookbook`) remain
embedded for minimal installations where the sidecar is absent.
