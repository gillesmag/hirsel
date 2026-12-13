# Recording and replay

A recording is a quick way to keep a trace of one execution for debugging and testing,
without altering the code. The launcher and the test runner make it, and replay is a tool
run against it. No program operation takes, returns or mentions a recording
([recording is outside the program](spec/capabilities.md#cap-9-recording-is-outside-the-program)), so this page is the
tools' contract, not part of the language.

A recording is not a way to make durable work. It is never synced, nothing resumes from it,
and a crash ends it where it falls. Work that must survive a crash without repeating an
outside effect goes through the store: wrap each such effect in the store's step library
([runner](../core/std/api/runner.md#store-triggers)), whose commits are the one durability
contract ([store](../core/std/api/store.md)).

## Recording builds

Recording is optional and off by default. Engine, target and optimisation are independent
build choices. An ordinary build links no recording machinery and does no recording work.
A recording build can run tests or programs with capture off. The same-observations rule
below applies to that run. Its instruction count can differ from the ordinary build's.

The root input boundary installs each launch provider before the first task
runs. A recorded root admits the launch snapshot at that same point. Secret
operations use the root or helper's installed sink for public answers and
designations. Signing with sealed bytes and guest randomness is recomputed.

A **recording build** is the same program, for the same target and engine at the same
optimisation, with the charge and step policies of the build it accompanies, linked with
the recording runtime. These commands make one:

| command | what it does |
| --- | --- |
| `hirsel build app --set build.recording=true -o OUT` | builds a recording executable; it records only when started with `HIRSEL_RECORD` |
| `hirsel run app --record PATH [grants] [-- arguments...]` | builds the recording build and runs it with recording on, into PATH |
| `hirsel tape replay app --tape PATH` | builds the recording build and replays PATH with it |
| `hirsel test app --set tests.root_limit=N --replay` | runs each selected test in the recording build, recording on, then replays it ([Testing with recordings](#testing-with-recordings)) |
| `hirsel test app --set tests.root_limit=N --laws` | observes law outcomes in selected tests ([law table](laws.md#observation)) |

**Law observation** is part of the recording runtime. A
recording executable started with `HIRSEL_LAWS=PATH` writes into PATH the settled outcomes of
outermost `std.prop` and `std.model` engine calls, as [law table](laws.md) says. The observer
captures the outcome on return or, for a failing check, immediately before the engine raises its
own failure. It is read and
removed like `HIRSEL_RECORD`, works with recording on or off, and is under the same-observation
rule below. A build without recording contains none of it.

A program whose root unit reaches a **native** foreign function has no recording build
([native foreign code cannot be recorded](spec/foreign.md#ffi-8-a-program-that-reaches-foreign-code-is-never-recorded-replayed-or-reused)).
Checked per-unit native reach is cut at `task.spawn_unit` boundaries and includes unexecuted
paths, type hooks, and conservative signature matches for escaping callables. Recording and
replay commands refuse a root-foreign-reaching program before building, reading a tape or
running native code: `hirsel tape replay` exits 2 with a refusal message, `hirsel test --replay`
fails each root-foreign-reaching test alone, and `hirsel test --laws` runs those tests in the
ordinary build and reports them as unobserved. When only spawned helper units reach native
foreign code, the recording build succeeds, marks those helper spawn entries opaque, emits
one `OPAQUE` tombstone block per opaque helper stream, and replays all non-opaque units with
an explicit partial verdict (`replay: sealed: n of m units; opaque: k`) without executing any
native code on replay. A test that reaches native code in any unit still gets no reused pass.
A program whose only foreign calls are to contained WebAssembly modules has a recording build
and re-executes those modules during replay
([FFI-14](spec/foreign.md#ffi-14-determinism-traps-and-replay)), though a contained `@test`
taking a `Foreign` grant still cannot reuse a passing verdict across runs.

`--release`, `--backend` and `--target` select the engine, optimisation and target of a
recording build as they do for any other build.

A recording executable started with the environment variable `HIRSEL_RECORD=PATH` records
into PATH. The runtime reads the variable and removes it from the environment before the run
starts, so no grant observes it. Started without it, the executable runs with recording off.
An executable built without recording never reads it.

**Same observations.** Given the same values at the
[replay point](spec/capabilities.md#cap-8-the-replay-point) in the same order, a build without
recording, a recording build with recording off and the same build with recording on make the same
observations ([determinism](spec/semantics.md#sem-8-determinism)). Recording runs outside the
program's accounting. It charges no limit, takes no step, adds no event, poll or provider
operation, holds no share of a program value, acts on no program handle and changes no
delivery.

Real elapsed time is not an observation. Recording adds work, so in a live run it can change
which of the allowed orders and clock readings occur. A recording build reproduces a
language-level fault of a run without recording when that run's inputs recur. It cannot
recover such a run's inputs, and it does not reproduce a fault in that build's machine
code, native stack layout or host memory pressure.

## Recording a serving Place

A tape is the only record of what a serving Place ran. The Place's store keeps no call
record: a reply commits with its effects, and nothing about the call's entry, arguments,
code or bounds is stored ([RUNNER-SPEC §7](../core/programs/runner/RUNNER-SPEC.md#7-recording-r5)).
To re-run served calls later, the operator records the serving start with
`HIRSEL_RECORD`, `hirsel run --record`, or the [platform host's recording
setting](spec/launch.md). A default serving deploy records nothing. A recorded
Place writes the same journal and checkpoints as an unrecorded one. `hirsel tape replay`
re-runs the start offline, on the same build or, with `--backend` or `--release`, on another
build of the same revision (below).

| Entry point | Where recording starts |
|---|---|
| VOPR seed replay | The campaign starts a recording executable for the seed. The executable captures from the seed's entry. When it reproduces a history failure, the nightly report retains the tape and prints a same-build replay command for the group sample. The command uses the matching native executable in the night's bundle. [Seed runner](../tools/sim-campaign) |
| VOPR cross-backend witness (PLANNED) | The tape witness records the Cranelift program entry and replays that entry on LLVM in a separate invocation. The shipped second witness checks a journal. [Second witness](../core/tools/vopr_second_witness.py) |
| `hirsel dev` | The dev launcher strips inherited recording variables and refuses `--record`. [Dev loop](spec/cli.md#dev-loop) |
| Serving incident | The launcher writes the tape to `recordings/<ID hex>.tape` in the group's directory and names it to the serving process at launch. For a single start, see [targeted capture](spec/launch.md#targeted-capture). A [retained incident](spec/launch.md#retained-incident-replay) requires a separate Store hold. [Launcher](../crates/hirsel-cli-launcher/src/launcher/spawn.rs) · [Root entry](../crates/hirsel-core-rt/src/tape/run.rs) |

## What a recording holds

A run with a nonzero `Cores` grant stores its `u32` count as a varint before
the build digest in the launch snapshot. Flag bit 6 (64) marks the count.
A zero count uses no extra bytes. The snapshot contains no CPU IDs, shard
indices, or spin settings.

`cores.available`, `cores.split`, and the debit and refund of a core loan
emit no frames. `task.spawn_unit_on` uses the same `UNIT_SPAWN` and helper
streams as `task.spawn_unit`. Replay restores the count and runs helpers on
the general pool without starting dedicated threads.

A recording holds the values the run receives at the replay point, in the run's order:

- the entry's arguments: the grant snapshot, the argument vector, the root limit and the
  launch metadata ([launch](spec/launch.md)). A build without recording and a recording
  build are different executables, so the executable digest a recording holds is the recording
  build's;
- each provider operation's issue: its operation, its object and its canonical arguments;
- each delivery: its result, error, bytes or committed count;
- for [guest source](#guest-source), each compile request in full and each closure
  archive once, by its closure digest;
- each scheduler choice ([event order](spec/tasks.md#conc-10-event-order));
- the run's outcome: the exit status it returned, or the causes it failed or was cancelled
  with.

It also holds [observations inside replayed operations](#observations-inside-replayed-operations).
It holds nothing the run computes: parsing, encoding, digests, charges, steps and the
results of events are recomputed by the replay from those inputs.

The launcher or test runner selects the entry, `main` or one test function.
[Local scheduler order](#local-scheduler-order) defines the scope of its capture.
A describe or preview launch carries no capability snapshots or helper streams, even if
its entry signature names capabilities or the build supports units. Its private reply
is recorded as a stdout stream; replay compares the reply without a host provider.

**Canonical arguments.** An issue's arguments of 16 bytes or fewer are stored literally,
and longer ones as their xxh3-64 digest.

A `host.random` issue records the exact draw length in the first capacity field. Replay
requires that length to match the destination capacity. A successful delivery carries
exactly that many bytes and replaces the destination starting at byte zero.

**Spare capacity.** An issue that reads into a buffer (a listing read, a positioned read,
`RESOLVE`, `DGRAM_RECV`, `stdin.read`, a credential fetch) records its buffer's spare
capacity, but a replay does not compare the replaying buffer's spare capacity with the
recorded one. It requires only that the recorded delivery fits: the bytes, records or
addresses delivered are at most the replaying buffer's spare capacity, and a replay whose
buffer is too small for the recorded delivery ends `Diverged` at that issue. So a
buffer that grew or shrank between builds, by a capacity rounding or another growth
policy, replays as long as each delivery still fits. A delivery that contradicts the
recorded room, such as a datagram whose length and truncation flag disagree with the
recorded spare capacity, is still `Corrupt`, because the room it is checked against is the
recorded one.

**Directory and positioned file operations.** Narrowing and opening a listing
deliver new object ordinals. Each listing read checks the handle ordinal and
that the records fit its spare capacity, then supplies whole records in the recorded order. Stat
operations supply kind, size and signed modification nanoseconds. Positioned
I/O checks the file ordinal, offset, and input bytes, and for a read that the bytes fit
its spare capacity, then supplies the read bytes or the committed write count.

**Sockets.** The run checks each LISTEN and CONNECT against its source Net rules, and a
recording records a denied outcome as the delivery the run received. It records the bound
LISTEN address and each ACCEPT peer address. It checks socket arguments at issue and stores
each delivered receive's bytes in their original fragment sizes. Each send's issue holds
both offered buffers and the absolute deadline, and its delivery how many bytes the host
committed. A final readiness attempt at a deadline can deliver a successful receive,
including its bytes.

**Name resolution.** Each `RESOLVE` issue holds the Net ordinal, the name, the spare
capacity and the deadline. Its delivery holds the addresses in the order delivered, or the
error. The header's grant snapshot records a `Resolve` rule with direction byte 3 and a
`u16` count of patterns, each a length byte followed by its bytes, as a `Tls` rule's.

**Child processes and Unix sockets.** An `Exec` grant is recorded in the grant
snapshot with each profile's name, image digest, `argv0`, argument forms, environment keys
each marked fixed or caller-settable, and cwd labels followed by a terminal permission byte (0 or 1). A `Unix` rule is recorded with its
direction, root label and path. The provider metadata holds no host root mapping, image path,
fixed value, native process ID or descriptor number. Logical labels, `argv0`, argument
literals, the caller's bytes and delivered payloads follow the ordinary rules, and any of
them may contain such values.

| operation | at issue (checked on replay) | at delivery (supplied on replay) |
|---|---|---|
| `RESIZE` | Proc ordinal and little-endian `u16` columns and rows | unit or the Exec error |
| `SPAWN` | Exec ordinal; one canonical argument: program, cwd label and path, each with a `u32` length; the argument count and each argument with its length; the environment count and each key and value with lengths, sorted by key; the I/O tag followed by three stream bytes (tag 0) or little-endian `u16` columns and rows (tag 1) | the new `Proc` ordinal and three slots for stdin, stdout and stderr. Each requested half receives the next ordinal. Other slots contain zero. Terminal requests stdin and stdout. Failure delivers the error, including `Denied` for a cwd that did not resolve |
| `WAIT` | `Proc` ordinal; `until` | the termination (`Exited` code or `Signalled` number), or the error |
| `SIGNAL` | `Proc` ordinal; the signal | the outcome |
| `RECV_BOUNDED`, `SEND_PAIR` on a pipe half | as for a socket | as for a socket |
| `UNIX_CONNECT`, `UNIX_LISTEN`, `UNIX_ACCEPT` | Net or listener ordinal; root label, path, backlog or `until` | the new ordinal, or the error; `BoundNotListening` only for `UNIX_LISTEN`, and `Corrupt` elsewhere |
| `DGRAM_OPEN`, `DGRAM_BIND`, `DGRAM_CONNECT` | Net or datagram ordinal; root label and path where given | the new ordinal or the outcome |
| `DGRAM_SEND`, `DGRAM_SEND_TO` | datagram ordinal; root label and path for send-to; the packet; `until` | the outcome |
| `DGRAM_RECV` | datagram ordinal; spare capacity; `until` | the appended bytes, the packet's length and the truncation flag, or the error |
| `CLOSE` of a `Proc`, pipe half or Unix socket | the ordinal and part, as for every dropped host handle | the outcome |

A replay starts no process and opens no socket. It matches an unordered handle drop
once by its close operation, object ordinal and part. This rule covers `CLOSE`,
`CLOSE_ENTRIES`, `CLOSE_SERVED` and `CLOSE_CALL`, with one exception: a host-issued
`UdpSocket` uses an ordered provider `CLOSE`
([NET-16](spec/net.md#net-16-udp-sockets-and-batches)). Object ordinals are never reused.
An unordered close contributes no scheduler event. An independent drop can cross a
checkpoint or another input. Any release, refund or retirement the stream records still applies at
its own position. An unmatched drop ends replay `Diverged` at the drop. An unused
recorded close ends replay `Diverged` at the run's end. A matched drop changes only
local ownership. A delivery that its issue could not have produced, such as a
packet whose length and flag contradict its room, is `Corrupt`
([child process replay](spec/exec.md#exec-8-exec-at-the-replay-point-and-served-exec)).

A recording is a file of the recording user. Every child of a run granted `Exec` runs as that
user and can rewrite it, or put another valid tape of the same program in its place. Replay
compares the program against the tape it is given. A `Sealed` verdict does not say which
execution produced that tape.

**Directory authority.** A `GRANT` records whether a directory is writable or
read-only, in one byte after its kind: 1 for read-only, 0 for writable. Replay gives the entry parameter the recorded authority without
opening a directory. Snapshots of directory values passed to another unit also
carry their effective authority, including any narrowing by `host.read_only`.

**Terminal bits.** The `GRANT` frame of a `Stdin`, `Stdout` or `Stderr` grant carries one
byte after its kind: 1 when the stream was a terminal at launch, 0 otherwise
([stdin](../core/std/api/stdin.md#terminals)). `is_terminal` reads it and adds no frames, and
a replay answers from it without probing its own descriptors. A terminal's size is not in
the grant: each `stdout.size` or `stderr.size` call on a stream whose bit is 1 is one
`TERM_SIZE` operation frame holding the answer, and a call on a stream whose bit is 0 adds
none ([stdin](../core/std/api/stdin.md#size)).

**Standard input and environment.** Each `stdin.read` issue holds the spare capacity of
its buffer and its deadline. Its delivery holds the bytes in their original fragment
sizes, or `Aborted`, `TimedOut` or the host error. An Env grant is recorded in the grant
snapshot with its patterns and the launcher's snapshot of the covered names and values.
`env.get`, `env.len` and `env.name` read that snapshot and add no frames. A replay
supplies both from the recording and reads neither the host's standard input nor its
environment. A `stdin.read_secret` is one `STDIN_SECRET` operation: its issue holds
`until` and the policy text, and its delivery holds `NotTerminal`, `Busy`, `Empty`,
`TooLong`, `Eof`, `Aborted`, `TimedOut` or the host error, or on success the new
designation's delivery position. It holds no byte of the line and no length
([credentials](#credentials)). A replay neither reads the terminal nor changes its modes.

**TLS sessions.** A TLS stream is recorded through the `Net` grant it runs over.

| operation | at issue (checked on replay) | at delivery (supplied on replay) |
|---|---|---|
| `TLS_CONNECT` | socket ordinal; canonical args = `name`, trust (`System`, or the SHA-256 of the roots bundle), the ALPN entries in order, then the byte 0 for `connect`, or 1, the chain's entries in order and the client key's designation and policy for [`connect_presenting`](spec/tls.md#tls-1-client-handshake); `until` | the outcome. On success the new stream ordinal, the negotiated protocol, the 32-byte peer digest and the binding value with its length (0 when absent). Never the client key's bytes or its CertificateVerify: replay delivers the result without a handshake or the key. |
| `TLS_HELLO` ([server handshake](spec/tls.md#tls-9-server-handshake)) | socket ordinal; canonical args = `until` | the outcome. On success the new `Hello` ordinal, the normalised server name after its one-byte length, and the ALPN offers in wire form. |
| `TLS_ACCEPT` ([server handshake](spec/tls.md#tls-9-server-handshake)) | `Hello` ordinal; canonical args = the chain's entries in order, the key's designation and policy, the ALPN entries in order, an optional byte 2 for a nonempty ticket snapshot followed by its count and each key's issuance time, designation and policy, then the client authentication selector (below); `until` | the outcome. On success the new stream ordinal and the chosen ALPN index; for `accept_verified`, then a length byte and the client's verified name (1 to 253 bytes) and its leaf's SHA-256. Never the key's bytes. |
| `TLS_CONNECT_PROFILED` (220), `TLS_ACCEPT_PROFILED` (221) | Revision 1 prepends the two-byte little-endian requested profile to the respective connect/accept issue arguments. The high byte is revision 1. IDs 0, 1 and 2 designate PublicWeb1, BridgeHybrid1 and BridgeMlKem1024. | Success prepends a ten-byte receipt to the respective delivery. Its little-endian u16 fields are the requested profile, TLS version, negotiated group (0 when unobserved), and cipher. Its last two bytes give authentication (1 system PKIX, 2 private PKIX, 3 no client certificate) and flags (bit 0 resumed, bit 1 early data). Current profiles disable early data. The verified name, peer digest and protocol retain their existing fields. Error rows carry no receipt. |
| `RECV_BOUNDED` on a TLS half | as for a socket | the decrypted plaintext, in its original fragments |
| `SEND_PAIR` on a TLS half | as for a socket: both offered plaintext buffers and the deadline | the committed count |
| `SEND_SECRET` | half ordinal; canonical args = `until`, each secret's designation in `secrets` order, `wire`, `marks` | the outcome, and the committed count on failure |
| `SECRET_MAC` | run-owned sink at object 0; modes 0/1 for SHA-256, 7/8 for SHA-384 and 9/10 for SHA-512 (sign/verify). Modes 11/12, 13/14 and 15/16 enforce the same algorithms' JWS key minimums. Modes 17/18 sign/verify SHA-1. Canonical args = mode, secret designation and policy, `data` and the input tag for verify. | the 20-, 32-, 48- or 64-byte tag, the verification verdict or the JWS `ShortKey` refusal |
| `SECRET_KDF` ([secrets](spec/tls.md#tls-5-secrets)) | run-owned sink at object 0; canonical args = parent designation and policy, child policy, then `key_prefix` and `data` for HMAC, or the mode, `salt`, `len` and `info` (HKDF) or `cost` (Argon2id), or `alg`, `inner`, `prefix` and `suffix` (digest), or mode `0x83`, `prefix` and `suffix` (Base64) | the delivery position or Argon2id's or Base64's delivered `Invalid`, without key bytes |
| `SECRET_MAC` key operations ([secrets](spec/tls.md#tls-5-secrets)) | object 0; mode 2 `wrap`, 3 `unwrap`, 4 `sign`, 22 `public_key`; canonical args = mode, the key's designation and policy, then for `wrap` the wrapped secret's designation and policy, for `unwrap` the `uses` text and the blob, for `sign` the algorithm, `Random` identity and `msg`, for `public_key` the algorithm, and the spare of `out` | the outcome; for `wrap`, `sign` and `public_key` on success the blob, signature or public key. `Capacity`'s available bytes are the recorded spare. |
| `SECRET_MAC` redaction ([secrets](spec/tls.md#tls-5-secrets)) | object 0; mode 19 `redactor` and `redactor_add`, 20 `redact`, 21 `redact_finish`; canonical args = mode, the count of secrets the redactor holds, the bytes read since its last finish, for mode 19 the added secret's designation and policy, and `chunk` | the outcome; for modes 20 and 21 the appended bytes |
| `SECRET_MAC` AEAD ([secrets](spec/tls.md#tls-5-secrets)) | object 0; mode 5 `aead_seal`, 6 `aead_open`; canonical args = mode, key designation and policy, algorithm, nonce (a `Public` nonce's bytes, or a `Sealed` nonce's designation, policy and `seq`, never its bytes), associated data, plaintext or sealed bytes, and output spare | the refusal or the appended bytes, including the authenticated plaintext for open |
| `MEDIA_KEY_SHARE` ([packet ciphers and key agreement](spec/tls.md#tls-8-packet-ciphers-and-key-agreement)) | object 0. Canonical args bind the Random designation, group and public buffer spare. | The delivery position and public key bytes. Replay holds a share ticket with no private key. |
| `MEDIA_SIGN_KEY` ([packet ciphers and key agreement](spec/tls.md#tls-8-packet-ciphers-and-key-agreement)) | root-owned key generator at object 0. Mode 0 (`sign_key`): canonical args bind the `SignAlg`, Random designation, signing policy and public buffer spare. Mode 1 (`sign_key_from_seed`): byte `0x80`, the `SignAlg`, the seed's origin, the spare and the policy. | The delivery position and the public half: Ed25519's 32 bytes, P-256's 65-byte point or ML-DSA-65's 1952 bytes. Mode 1 may instead deliver `Invalid` for a seed that is not 32 bytes, with no public bytes. The Secret’s document stays with the provider. |
| `MEDIA_CAPTURE` ([packet ciphers and key agreement](spec/tls.md#tls-8-packet-ciphers-and-key-agreement)) | The unit's media outcome at object 0. Canonical args bind the operation, public arguments and writable spare. | A child origin, public output bytes, or a refusal. Ticket mint (26) returns a designation, seal (27) returns ciphertext, and open (28) returns a PSK designation and authenticated metadata. HSE1 recipient (29) returns the 1,568-byte public key, open (30) returns nothing and the `Opening` is the host's, open_chunk (31) returns the chunk's plaintext written over the sealed chunk, seal (32) returns H ‖ R ‖ MAC and the `Sealer` is the host's, and seal_chunk (33) returns the sealed chunk with its tag written over the plaintext; their canonical args bind the key's origin and policy or Random designation, the operation's public operands and, for chunks, the index, proof and input bytes. Replay validates the delivery shape before it writes any bytes. |
| `MEDIA_AGREEMENT` ([packet ciphers and key agreement](spec/tls.md#tls-8-packet-ciphers-and-key-agreement)) | registry verdict at object 0 in the constructor's or `secret.agree`'s unit. Canonical args bind the constructor's public operands and the share's origin, named within the unit: origin kind 1 and a host share's delivery position, origin kind 0 and a virtual share's number among the key object and registry entry charges its unit admitted, or origin kind 2 and an arrived share's ordinal where it arrived; no part is a run-wide count. `agree`'s bind side 2, the group, its policy text and `peer`. | `Invalid` (0), accepted (1), or `Issued` (2). Replay supplies the verdict without an agreement provider call. |
| `SCRAM` | half ordinal; canonical args = secret designation, `client_first`, `server_first`, `before`, `after`, `until` | the outcome, and the committed count on failure. The new `Scram`'s ordinal on success. |
| `SCRAM_VERIFY` | `Scram` ordinal; canonical args = `server_final` | the verdict |

The server's client authentication selector is byte 0 for no client certificate,
or byte 1 followed by the roots' SHA-256 for `SingleSan`. For `Expected` it is
byte 3, the same 32-byte digest, the canonical name's varint byte length and its
bytes. A different expected name changes the replay issue arguments. A delivered
name that disagrees with the active selector or its `TlsClient` rules is corrupt.

A recording **never** holds ciphertext, handshake records, keys, client or server randoms,
the certificate chain, the roots bundle, or the provider's verification time. Nor does it
hold any SCRAM value computed from a password: the normalized password, `SaltedPassword`,
`ClientKey`, `StoredKey`, `ServerKey`, the client proof or the expected server signature
([SCRAM-SHA-256](spec/tls.md#tls-6-scram-sha-256)).

**Secret designations.** A granted secret is a grant. It takes a `GRANT` frame and an object
ordinal in the order of the run's grants, like every other grant. The header's grant
snapshot keeps the parameter name, the canonical policy text, and the source label
(`env:OPENAI_API_KEY`), but not the bytes. A sealed secret is designated by the order of its
seal among its unit's seals, an unwrapped one by the order of its unwrap among its unit's
unwraps. A derived or host-generated P-256 key is designated by the position of its
`SECRET_KDF` or `MEDIA_SIGN_KEY` delivery. Each designation also names the stream of the
unit that made it ([designations across units](#unit-recordings)). The tape binds each designation together
with its policy. The canonical arguments of
`SEND_SECRET`, `SECRET_MAC` and `SECRET_KDF` hold the designation, never the bytes or any function of them, because an
unkeyed digest of a short secret could be reversed by trying candidate values.

## Recording failures and truncated recordings

A recording is written as the run goes and never synced. When its storage fails, the
recording ends at its last complete frame and the run goes on unchanged. After the run
ends, the launcher writes `record: truncated at N: REASON` to its own standard error,
never to a stream the program holds, and leaves the run's exit status as the program set
it. A native runtime panic can add a truncation marker after the last queued block of its
recording stream. Once the writer has written the marker, the panic log includes
`record: panic on tape ID at N in UNIT`. N is the first missing replay frame in that unit.
A kill can leave only the blocks already written.

A replay of a truncated recording replays its prefix and ends with the verdict `Truncated`
at the first missing position.

## Replay

`hirsel tape replay app --tape PATH` builds the recording build of `app` and runs it against
PATH with no host provider. It takes the arguments, the root limit and the grant snapshot
from the recording and accepts no grants. It checks each issue against the recording before
any effect, supplies each delivery from the recording, and never repeats a recorded host
effect. It installs no signal handler, reads no `Secret` source or terminal line and opens no network,
roots or key. Replayed sockets, TLS halves and secrets are local designations: splitting or
dropping one changes only local ownership, sends no `close_notify` and reaches no host.
A replayed `Net` grant starts with no live rules, and its narrowed rule lists and their
`Capacity` charges are computed from the snapshot and each parent's intersections. Launch
metadata is the recorded value, never the digest of the replaying executable.

**Admission.** Before any program code runs, a replay refuses a recording whose entry
identity, [entry code revision](spec/programs.md#prog-9-code-descriptors),
argument snapshot, root limit or charge policy differs from the replaying build's, and one
whose header is damaged. The code revision covers the reachable checked code, not the engine
or the CPU's vector level, so admission accepts a recording on either engine and on any CPU
the build supports. It exits 2 with `replay: refused: REASON`.

**Another build.** A build's steps follow from the CoreIR its backend compiles and from the
shared work-step table ([MEM-30](spec/budgets.md#mem-30-step-bounds)): each `step`
instruction of that CoreIR is one step, and neither native engine adds or drops one at any
optimisation level. A toolchain compiles one CoreIR for a code revision and its build
options, so its builds of that revision take the same steps
([determinism](spec/semantics.md#sem-8-determinism)): their slices end at the same step, a
step bound stops the same task at the same step, and the same `bound steps` and flow stage
entries are refused. A recording build is the same build as the build without recording, and
replay on that build is exact. Replay on another build the same toolchain made of the
revision, on either engine and at any optimisation level, is exact for step bounds too: a
tape recorded under step bounds is `Sealed` there, and that build records the tape's frames
for the same inputs. A build made by another toolchain may compile other CoreIR and take
other steps. Its replay ends `Diverged` where the counts first differ: `Diverged(Schedule)`
at a `TURN` it reaches by a slice end the tape does not mark, or without one the tape marks
([local scheduler order](#local-scheduler-order)).
Charges and stack use are a build's own
([recording is outside the program](spec/capabilities.md#cap-9-recording-is-outside-the-program)):
a build may charge less than another for the same value, and the activation at which stack
space runs out differs between builds. A replay on another build of the same revision is
admitted and is exact for a run in which no admission was refused
and no activation was refused for stack space, when the replaying build refuses none either.
For any other run it may end
`Diverged` where the two builds first differ: a `Capacity` or `Stack` refusal that one build
raised and the other did not is then not the one recorded. Such a difference starts at an
instruction and is detected at the next frame that mismatches, or not at all when no later
frame depends
on it. A recording also holds
its **build digest**: the hash of the compiler, the toolchain and runtime archive, the
program's objects and their sources, the target, the engine, the optimisation level and the
link mode. It leaves out the launch policy (grants, directories and the replay plan), so the
launcher-only replay executable of a build, which differs from the recording executable only
in that policy, has the recording's build digest. When the replaying build's digest differs
from the recorded one, the replay writes `replay: build differs` first, so such a divergence
is attributed to the build and not read as a bug in the program.

**Across revisions.** `hirsel tape replay app --tape PATH --diagnose` admits a recording of
another code revision and still refuses the other differences. It writes
`replay: revision differs` first, and reports the first divergent issue at its source
position. It always replays and never continues with live effects.

### Guest source

`compiler.closure`, `compiler.evaluate`, `compiler.compile_module` and
`compiler.admit_module` ([PACK-3](spec/packing.md#guest-source)) are provider
operations. Each passes the replay point at issue and at delivery like any other.
The rules here state what the recorder keeps for them and what a replay does at
delivery. They add no ordering between operations.

**Evaluate replays its value.** The delivery of `compiler.evaluate` is its reply:
the encoded value, the report or the stop, with the steps the evaluation spent. A
replay delivers the recorded reply and charges the recorded steps. It designates no
compiler, starts no worker and needs no archive for it.

**Compile recompiles.** The recorder keeps each `compiler.compile_module` request
with its reply, and the archive of each `compiler.closure` once, by closure digest.
A replay that reaches a recorded closure designates its own compiler and builds the
closure from the kept archive. At a `compile_module` delivery whose recorded reply
is a reference, the replay compiles the kept request under that designation and
compares the reference it gets, by `key`, `digest` and `entry`, with the recorded
one. An equal reference is delivered, and `admit_module` then admits the module the
replay compiled. A different reference, or no reference, ends the replay with
`replay: refused: REASON` and exit status 2, where REASON names a toolchain
mismatch. The refusal is the tool's and is no verdict on the program. A recorded
reply that is a report or a refusal is delivered as recorded.

A recording holds no module bytes, and a replay never reads module bytes from a
recording or from another host: every module a replay loads is one its own
designation compiled and admitted
([PACK-1](spec/packing.md#pack-1-trust)). A recording that lacks the archive or
the request of a compile it replays is `Truncated` at that delivery.

### Desk replay

`hirsel tape replay FILE` opens a raw or sealed run tape and selects the recording image
by its recorded executable digest. `--state DIR` or `HIRSEL_REPLAY_STATE` names a local
release store containing the retained assembly, recipe and image. The assembly must
mark the image as a recording build and bind the verified recipe
and executable bytes. A missing release gives `RevisionUnknown`. A mismatched binding
gives `ReleaseMismatch`. A platform run uses its recording pin. Export resolves that
pin on the source host and authenticates its assembly key in the sealed file.
The desk needs the corresponding release objects. A raw platform tape needs access to
the pin. A successful same-build desk replay reports a `Sealed` verdict and `build: "Same"`
in JSON. A standalone tape without a pin needs a unique retained assembly for its image.
An optional `--entry NAME` must match the recorded entry.

`--candidate DIR` builds a replay of the candidate package from the recorded entry or
the full definition named by `--entry NAME`. `--candidate IMAGE` replays an already
built recording image instead and takes no `--entry` or build options. An image whose
object format or architecture is not the recorded target's is `Refused` with
`Mismatch(target)` ([PACK-10](spec/packing.md#pack-10-refusals)) before it runs, and an
image without the recording entry is `ReleaseMismatch`. An image carries no runtime ABI
digest: its own runtime refuses a tape format it does not read. Candidate comparison uses
across-revision admission. Recorded-release replay requires the recorded code revision and build digest. A matching replay gives
`Sealed`. Each diverging stream gives `Different` with the mismatch kind and first
diverging record in that stream. A candidate that goes idle before a frame it cannot
deliver gives `Different` with kind `Idle` at that frame rather than waiting. The result lists affected streams in verdict order.
`Refused` carries the admission reason. The remaining stream and file verdicts are
defined below.

### Replay verdicts

A replay ends with one verdict:

| verdict | meaning |
| --- | --- |
| `Sealed` | every issue matched, every recorded frame was used and the outcome equals the recorded one |
| `Diverged(Op)`, `Diverged(Object)`, `Diverged(Arg)` | an issue's operation, its object or its canonical arguments differ from the recorded issue |
| `Diverged(Missing)`, `Diverged(Extra)` | the run ended with recorded frames unused, or issued past the recording's end |
| `Diverged(Outcome)` | the run's outcome differs from the recorded one |
| `Diverged(Schedule)` | a recorded scheduler choice cannot be taken at its position |
| `Diverged(Take)` | a well-formed arrival at a matching take point cannot be applied to the receiver |
| `Diverged(Idle)` | no task can run, some task waits on a connection and the next frame is not a take due at the scheduler |
| `Truncated` | the recording ends before the run does |
| `Damaged`, `Corrupt` | a block fails its check, or a frame cannot be decoded |

Each stream validates its next logical frame in the following order.

1. **Integrity.** Apply the [index and block rules](#unit-stream-format). A damaged
   index gives the file verdict. A cut stream, missing required helper entry or missing
   continuation gives `Truncated` at the first unavailable position. A malformed field or
   impossible delivery already established by complete, checked bytes gives `Corrupt`.
   Read-ahead cannot move a later stream fault ahead of an earlier mismatch. Input I/O
   and private allocation failures are tool errors.
2. **Reachability.** Check the task, pump or running turn, event gap, take-point count,
   waiter state and, when both sides are observations, the callback phase. A later position waits while
   ordinary execution can reach it. A passed count, wrong FIFO head, unreachable action
   at quiescence, wrong observation phase or retirement with no creditable pool gives
   `Diverged(Schedule)`. A replay takes every connection arrival from its stream, so a
   connection wait cannot reach a later position by itself: when no task can run, no wait
   outside a connection remains, some task waits on a connection and the next frame is not
   a `TAKE` due at the scheduler, the replay gives `Diverged(Idle)` at that frame, or the
   stream's own stop when it has none. The check uses no wall time. If the run has ended with actions or independent closes unused,
   give `Diverged(Missing)`. An operation past the recorded end, or an independent drop
   without a match on a complete tape, gives `Diverged(Extra)`. At matching ends check
   the ending's coordinates and waiter state before comparing outcome, helper residual and
   helper charge.
3. **Payload at the matching position.** Compare the frame kind, query and enclosing
   operation (including grant kind or stamped entry descriptor), then object, then canonical
   arguments. The first mismatch gives `Diverged(Op)`, `Diverged(Object)` or
   `Diverged(Arg)` respectively. An expected `OBSERVE` facing another frame kind, or an `OBSERVE`
   at a site expecting another kind, gives `Diverged(Op)`. A valid delivery exceeding the replay buffer gives
   `Diverged(Arg)` at issue. A well-formed `TAKE` whose arrival fails the receiver's state,
   layout or residual-grant check gives `Diverged(Take)`. At matching ends a different
   outcome, helper residual or unit charge gives `Diverged(Outcome)`.

A verdict other than `Sealed` ends the replay at the position where it is found: the
divergent issue has no effect and is not delivered, and no further program code, cleanup or
finalizer runs. The program observes nothing of it. The replay writes one line,
`replay: VERDICT at N in UNIT`, where N is the position of the frame it was checked against,
counted after the header, and UNIT is the stream's [unit name](#replay-of-a-run-with-helpers):
`root` for the root stream, whether or not the run had helpers, since the root is stream 0 and
one replay reads every stream. `Damaged at block B` names the file's block and no unit. A
divergence appends the scheduler event, recorded frame kind and
available expected and observed fields. Read capacities and sleep deadlines are shown as
numbers. Other argument bytes and outcome payloads are redacted. With `--diagnose`, the
line also includes the source position when one is available. Replay then exits 1. A
`Sealed` replay exits 0.
The line a failed task dropped unjoined writes to the stop log
([CONC-8](spec/tasks.md#conc-8-abandoned-handles)) belongs to the recorded run, and its replay
writes none.

### Replay telemetry

`hirsel tape replay --telemetry FILE` attaches a telemetry sink for replay. A sealed
replay includes the regenerated, unsampled records in `result.telemetry`. Replay grows
the sink when it detects loss and refuses capture if the required capacity cannot be
provided. The tape and the Store supply the same inputs and retain the same bytes as
ordinary replay. A tape recorded without a telemetry sink can regenerate the records.

Every record has its numeric name, including the failed bit, and its payload as lowercase
hex. A span also has its id and its optional start stamp. The `stamp` is the event or
span-end time in monotonic nanoseconds, written as a decimal string, and `clock` names
its origin (`replay` or `recorded`).

If `FILE.ring` exists, replay reads its timing sidecar. The file starts with the ASCII
bytes `HIRSEL-RING` and a version byte `01`, followed by whole records in the
[drained ring format](spec/capabilities.md#cap-11-the-telemetry-sink). Replay uses the
original times of uniquely matched span ids. Events and spans absent from the sidecar
keep their replay times. The sidecar supplies only stamps and does not change the replay
verdict or the order, names, ids and payloads of regenerated records.

### Export replayed output

`hirsel tape replay PACKAGE --tape TAPE --outputs DIR` writes the bytes the
program recomputed and committed. The operator can also request this on
`hirsel tape replay --state STATE`, including with `--unit`, if the pinned image supports
output export. DIR must be new. Hirsel publishes it with owner-only access
after all selected streams seal. A divergence, unsupported image, or export
failure leaves the destination absent. A pre-existing destination is preserved.

Root files are named `stdout`, `stderr`, and `socket-N`, where N is a
plaintext TCP or Unix stream socket's local object ordinal. Helper files have
a `stream-ID-` prefix. Each file starts at the first committed byte. A partial
send contributes its committed prefix once. TLS, Secret sends, pipes and
datagrams are outside this export. An export may contain application credentials.
The defaults are 67,108,864 bytes (64 MiB) total and 256 distinct files across
all selected streams. With `--outputs DIR`, set `--outputs-max-bytes N` or
`--outputs-max-files N` to replace either limit. Both take nonnegative integers.
Zero allows none of that resource. Appending to an existing file uses bytes
without using another file slot. A pinned image must support the requested
limits before Hirsel can publish its output.

### Example: replay keeps the recorded inputs

This walk-through records a run, changes an input on disk, and replays the tape. The
replay reproduces the recorded output byte for byte and leaves the edited file alone.

`hirsel new lengths` creates the package. Replace its `main.hirsel` with a program that
prints the sum of the lengths of the files in `inputs`:

```hirsel
// Prints the sum of the lengths of the files in `inputs`.
const FAILED: Exit = Exit(status: 1u8)

pub fn main(out: Stdout, inputs: Dir) -> Result[(), Exit] waits {
    let mut walk = std.dir.walk(inputs, None)
    let mut size = 0u64
    while let Some(entry) = std.dir.next(mut walk) ?=> |_| FAILED {
        if let File = entry.kind {
            size += (host.stat(inputs, entry.name) ?=> |_| FAILED).size
        }
    }
    Ok(stdout.write(out, "\(size)\n") ?=> |_| FAILED)
}
```

Replace its `hirsel.hcfg` so the program gets standard output and `inputs` read-only,
and drop `tests.hirsel`:

```hcfg
pkg_v1.Package(
    name: "local/app", version: "1.0.0", min_hirsel: "0.6.0", charge: ChargeV1,
    sources: [
        ("main.hirsel", "main"),
    ],
    dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
    program: Some(Program(grants: Some([Stdout, ReadOnlyDir("inputs")]))),
)
```

Create two input files of 1 and 2 bytes, then record a run. It prints `3` and a newline.

```sh
cd lengths && rm tests.hirsel
mkdir inputs && printf a > inputs/one && printf bc > inputs/two
hirsel run --record run.tape > live.out
```

Make the second file 3 bytes long. A live run now reads 1 + 3 bytes and prints `4`.

```sh
printf cde > inputs/two
hirsel run
```

Replay the tape and export the output it recomputes. The replay opens no directory and
reads no file: each `inputs` answer comes from the tape. It exits 0, and `replayed/stdout`
holds the recorded 2 bytes, `3` and a newline.

```sh
hirsel tape replay . --tape run.tape --outputs replayed
cmp live.out replayed/stdout
wc -c inputs/one inputs/two
```

`cmp` prints nothing and exits 0. `wc` reports 1 and 3 bytes: the edited input is
still on disk, unchanged by the replay. `run.tape` and `replayed` must not exist before
their commands run.

## Credentials

A recording holds what servers sent to the run, exactly as received, so a recording of a
run that used a `Net` grant for a TLS session, sent through a `Secret`, or received minted
tokens, `Authorization` headers, `Random` bytes or environment values holds credentials. Every recording is
treated as **credential-bearing**:

- its file is created readable only by its owner, at a path that does not exist yet;
- `hirsel tape export PATH --out FILE` creates an authenticated, encrypted copy of the entire tape.
  Export and replay read a shared, uniformly random 32-byte key from the file named by
  `HIRSEL_TAPE_KEY_FILE`. Transfer the key separately. Export publishes only a complete
  file and refuses an existing destination. For a platform capture, select the source
  host with `--state DIR` or `HIRSEL_REPLAY_STATE`. An explicit `--state` requires the
  source host to resolve the recording pin.
- `hirsel tape inspect PATH --include-credentials --out FILE` writes the header and
  stored frames to a new owner-only file. Frame positions start at one in each stream.
  A `REPEAT` occupies the positions of its expanded choices. A `TRUNCATED` record marks
  an incomplete stream. In JSON mode the result document names the destination file.
- it is never redacted in place, since a replay needs its bytes exactly.

For targeted capture the source host uses the export key to seal the completed Run
tape and authenticate the pinned recording assembly. It returns only ciphertext to
the operator. The caller needs the same key for replay. The host keeps any temporary
raw tape owner-only and removes it on completion, failure or recovery. A `Secret`
grant contributes its designation. Received credentials remain inside the encrypted
tape under the rules below. Neither appears in CLI status or diagnostics.

The sealed file starts with the eight bytes `HTSEAL1\0` and a fresh 32-byte salt.
A binding follows the salt: byte 0 for no pin, or byte 1 and the 32-byte assembly key.
HKDF-SHA256 extracts with the salt and expands with the magic and binding as info
to produce a ChaCha20-Poly1305 key. Each 65,536-byte plaintext chunk has a 16-byte
tag. A final shorter chunk, empty at an exact boundary, authenticates the end.
The nonce is the zero-based chunk index in 96-bit big-endian form. Associated data
is one byte, 1 for the final chunk and 0 otherwise. Replay authenticates the
complete file before opening its tape.

Where cleartext can be in a recording:

| bytes | in the recording? | why |
|---|---|---|
| bytes supplied by a `Secret` grant | never via the grant, send or `TLS_ACCEPT` record | Replay uses the designation. |
| a sealed secret | only where the bytes were already there, as the received plaintext they were computed from | Replay recomputes the same bytes from those deliveries, so the seal adds nothing. |
| received plaintext (response bodies, cookies, minted tokens; a child's stdout and stderr; received datagrams) | always, exactly as received | Replay delivers these bytes to the program, so it needs them exactly. |
| a credential fetch ([credential grants](spec/tls.md#tls-7-credential-grants)) | the access key id and session token, as received plaintext; never the secret key | The key is sealed by the provider. Replay makes a designation with no bytes, as for a grant. |
| a line read by `stdin.read_secret` ([stdin](../core/std/api/stdin.md#secret-input)) | never, nor its length | The line goes from the terminal into run-owned storage. The `STDIN_SECRET` issue holds `until` and the policy text, and its delivery holds the outcome and, on success, the designation's delivery position. The charge is fixed, so nothing recorded depends on the line. Replay touches no terminal and makes a designation with no bytes, as for a grant. |
| a wrapped secret | only as `wrap`'s blob, sealed under the KEK | Replay delivers the blob, and opening it needs the KEK's bytes, which a recording never holds. |
| a SCRAM exchange | the salt, iteration count, nonces and the server's `v=`, as received plaintext; never the proof | The server's messages are deliveries. With the client's first message they let a holder of the tape test password guesses offline, which is one reason every tape is credential-bearing. The proof would give the same, so it is not stored. |
| an opaque key schedule's secrets, or a sealer's, opener's, header mask's or key share's key ([packet ciphers and key agreement](spec/tls.md#tls-8-packet-ciphers-and-key-agreement)) | never; the issue holds the origins it was made from | Replay delivers each seal, open, mask and Finished value from the recording. Replay recomputes a virtual schedule in the unit that made it from the seed and the recorded peer messages. An arriving schedule takes its operations through the receiving unit's replay point. |
| a key drawn from a host `Random` (a key share, a signing key, an ECDSA nonce) | never; the delivery holds the public key | The draw happens inside the provider and does not pass the replay point. |
| a packet's plaintext on an opaque path | sealed plaintext as the canonical-arguments rule stores it; every successfully opened plaintext in full, including through `open_into` | Replay checks seals and delivers opens. Opened plaintext is whatever the peer sent (media, or credentials sent inside it), which is one more reason every tape is credential-bearing. |
| sent plaintext | as the canonical-arguments rule stores it: 16 bytes or fewer literally, otherwise a digest | Replay only checks sends. |

A replay gets the same results without a secret's bytes. The launcher does not read the
secret's source; the replaying run gets a designation with no bytes behind it. No operation
reads a secret's bytes, so the program computes the same values, and the deliveries that
depend on the secret, the server's replies, come from the recording. `SEND_SECRET` on
replay checks each designation and the digests of `wire` and `marks`, and delivers the
recorded outcome.

## Debugging a tape

Specified; not built. `hirsel debug` and every surface in this section are the contract for
the lanes that build them ([CLI](spec/cli.md#debug-commands)).

A tape is debugged by replaying it. There is no other debugger: nothing attaches to a
process, and a run that was not recorded cannot be debugged. A debugging session reads a
tape and a [debug bundle](#the-debug-bundle) and changes neither.

**Nothing reaches serving.** An ordinary build and a recording build are byte-for-byte the
builds they are without the debugger: no instruction, field, charge, step, frame or object-key
input is added to either. The code revision
([PROG-9](spec/programs.md#prog-9-code-descriptors)) does not cover the debug map. Everything the
debugger needs beyond the tape is produced on the machine that runs `hirsel debug`.

### The replay engine

The debugger replays a unit on the reference evaluator, with a tape host that answers every
provider operation from the unit's stream. It is the same replay as
[`hirsel tape replay`](#replay) with a different engine: the same admission, the same checks
of each issue against its frame, the same [verdicts](#replay-verdicts) and the same line
`replay: VERDICT at N in UNIT`. A session records zero provider calls.

The evaluator runs CoreIR before any backend, so every binding in scope has a value and none
is optimised out. No native state is ever shown.

Each unit replays alone from its own stream ([unit recordings](#unit-recordings)). A session
keeps one position per unit and never orders two units against each other.

### Moments

A stop is a **moment**, written `UNIT@N+K` and in full `TAPE-ID:UNIT@N+K`.

| Part | Meaning |
|---|---|
| `TAPE-ID` | The tape's identity. |
| `UNIT` | The unit's spawn-path name, for example `root.2.0`. |
| `N` | The index of the last frame the unit consumed. It is the number `hirsel tape replay` prints. |
| `K` | The number of CoreIR instructions the unit has executed since it consumed frame `N`, over all its tasks, in the order the replay runs them. |

`K` counts CoreIR instructions and not lowered operations, so a moment is a function of the
tape and the code revision. Two sessions that open the same tape with the same code revision
see the same state at the same moment, on any host and any debugger build. A moment whose
tape id or code revision is not the session's is refused. Moments are ordered within a unit
and unordered across units.

### The debug bundle

The evaluator needs the CoreIR of the tape's entry code revision, a **debug map** and the
source text.

- The debug map is written by the compiler beside CoreIR. It holds each binding's name, type,
  location and the instruction range where it is live, and a table marking the instruction
  that starts each source statement. It is outside the code revision and is in no image.
- The debug bundle is one file, addressed by code revision, that holds the CoreIR, the debug
  map and the source. Its CoreIR is the CoreIR the recording build's backend compiled, with
  every `step` instruction that build runs. `hirsel build` writes it beside the image, the registry publishes it
  with the release, and `hirsel debug bundle` writes it from a checkout.
- `hirsel debug`<!-- doc-ref: planned --> takes the bundle from the working tree when its revision is the tape's,
  from `--bundle PATH`<!-- doc-ref: planned -->, or from the registry by revision. With no match the verdict is
  `RevisionUnknown`.

### What a session shows

The evaluator is [another build](#replay) of the tape's revision. What it shows is the
recorded run in this sense:

1. **Each task's own execution is the recorded one.** Every instruction a task runs, and every
   value it computes, is what that task ran and computed in the recorded run.
2. **The unit's events are in the recorded order**
   ([CONC-10](spec/tasks.md#conc-10-event-order)), and every operation the unit
   issues is checked against its frame.
3. **Each slice ends, and each step bound stops or refuses, where it did in the recorded
   run.** The evaluator runs the bundle's CoreIR and takes one step at each `step` instruction
   and the work steps of the shared table, so its count is the recording build's
   ([another build](#replay)). It checks each slice end against the `TURN` slice bit, as
   native replay does.

A session computes an **exactness bound**, a moment, and prints it. Before the bound, 1 to 3
hold. From the bound on, the session shows a replay that is not known to be the recorded run,
and every stop, value and `find` result there is labelled `inexact` (`"exact": false` in JSON).
The bound is the earliest of:

| Cause | Bound |
|---|---|
| The replay ends `Diverged` | The last frame the replay matched. The interval from that frame to the verdict position contains the divergence. |
| The evaluator raises `Capacity` for a refused admission or `Stack` for a refused activation | The moment it is raised. Charges and stack use are a build's own ([SEM-8](spec/semantics.md#sem-8-determinism)), so the recorded run may not have been refused there. |
| A native fast-forward raised either of the two above before its hand-off | The last anchor at or before it. |

A replay that ends `Sealed` or `Truncated` and meets none of the other causes has no bound: all
of it is exact. A `Truncated` crash tape opens at its last frame. A replay that ends `Damaged`
or `Corrupt` is exact up to the last intact frame.

A session opens at the last failure raised before the bound, or at the earlier of the bound
and the verdict position when there is none.

### Checkpoints and going backwards

Going backwards re-executes forwards from a saved state.

- A **checkpoint** is a clone of the unit's state. A clone shares the unit's pages, and a
  later write copies one page.
- A checkpoint is taken every `debug.checkpoint_instructions` CoreIR instructions after the
  anchor the replay started from, so checkpoint positions are the same in every session of a
  tape. The state keeps no instruction count from the unit's entry.
- **Guarantee, in counted work.** Reaching any moment from a retained checkpoint executes at
  most one interval. A reverse step, a reverse continue or a last-write search executes at
  most one interval for each interval it has to search.
- All checkpoints are retained while they fit `debug.checkpoint_memory`. Beyond it,
  checkpoints are thinned so that the number kept grows with the logarithm of the replay's
  length, densest near the current moment.
- **Reverse continue** restores the nearest checkpoint at or before the current moment, runs
  forward with the breakpoints applied and keeps the last hit. With no hit it repeats on the
  previous interval. **Step back** and **reverse next** are the same search, where a hit is a
  statement boundary in the same task at the same or a shallower frame depth.
- **Reverse finish** seeks to the moment the activation was entered, which each activation
  records.
- **Last write.** Each interval keeps the set of pages it dirtied. The last write to a place
  before a moment is found by walking intervals backwards, skipping those whose set lacks the
  page, and re-executing the first that has it with an exact watch.
- The frame index, anchors, checkpoints and dirty sets are cached in an owner-only directory
  keyed by tape id, code revision and debugger build. A key mismatch deletes and rebuilds it.
  It is not a format and no other build reads it.

Any two paths to a moment give the same state.

| Setting | Meaning |
|---|---|
| `debug.checkpoint_instructions` | CoreIR instructions between checkpoints. |
| `debug.checkpoint_memory` | Bytes of checkpoints a session retains before it thins them. |
| `debug.anchor_frames` | Frames of a unit's stream between anchors (below). |

### Native fast-forward

A long unit is not replayed from its entry on the evaluator. A **capture build** replays the
unit's prefix natively and writes the unit's state at chosen `TURN` frames. The evaluator
loads one and continues.

- A capture build is a third build of the tape's revision, made only by `hirsel debug`. Its
  rewrite runs after the code revision is taken, its object keys carry their own tag, and its
  runtime is a separate archive. An ordinary build and a recording build contain none of it.
- An **anchor** is a `TURN` frame for which the session has a unit image. Anchors lie on a
  grid that is a function of the tape alone: one per `debug.anchor_frames` frames of the
  unit's stream, at the first eligible `TURN` at or after each grid point. Anchor 0 is the
  unit's entry.
- A `TURN` is eligible unless a task of the unit is inside a contained foreign call at it.
- A unit image is the evaluator's own checkpoint form. It holds the unit's tasks, memory and
  the tape host's state, which is a function of the frames consumed. It holds no native
  address and no step count.
- **A hand-off is invisible.** The image a capture build writes at an anchor equals the image
  the evaluator writes at the same moment after replaying from the unit's entry, and a replay
  from it ends with the same verdict at the same position and reaches the same state at every
  later moment. A hand-off sits at `UNIT@N+0` for the anchor's frame `N`.
- A capture build is another build too. Where it raises a failure that a build decides by its
  own count, the exactness bound falls at the last anchor at or before it
  ([above](#what-a-session-shows)).
- A unit shorter than one anchor interval is replayed from its entry on the evaluator and
  uses no capture build.

`hirsel debug anchors`<!-- doc-ref: planned --> writes a unit's anchors ahead of a session,
and `--anchors DIR`<!-- doc-ref: planned --> reads them.

### Values and expressions

- Locals, arguments and captured values are read from the unit's state through the debug
  map. A `Secret` shows its designation; it has no bytes in a replay.
- A watch, hover or breakpoint condition is compiled against the stopped frame's scope and
  run on a clone of the unit under a host with no provider and a step bound. A session's
  state and position are the same before and after any evaluation.
- A package may ship pure functions that present its types to the debugger. They are Hirsel
  and run under the same rule.

### Credentials in a session

A session shows more than the tape holds: values the run computed from delivered bytes.
[Every tape is credential-bearing](#credentials), and so is every session.

- A session requires the owner-only tape that replay requires. A sealed tape opens only with
  `HIRSEL_TAPE_KEY_FILE`. A DAP launch carries a key file path and never a key.
- An interactive session and a DAP session show values. They have the trust of the tape file.
- Piped JSON shows each value's type, shape and xxh3-64 digest in place of the value, unless
  `--include-credentials` is given. Stacks, lines, branches taken, lengths and equality stay
  visible.
- The cache directory is owner-only. A session on a sealed tape writes no plaintext
  derivative to disk and keeps its cache in memory.

### What a session refuses

Each is refused with a named reason before anything runs.

| Request | Reason |
|---|---|
| A moment of another tape or another code revision | The moment names a different run. |
| A tape of a format word the debugger does not read | As [replay](#replay) refuses it. |
| Assigning to a binding or a place | A changed value would leave the tape. |
| Attaching to a process | There is no attach. |
| `--candidate IMAGE` | The debugger replays CoreIR. The message names `hirsel tape replay --candidate`. |
| A program that reached foreign code | Such a program is never recorded ([FFI-8](spec/foreign.md#ffi-8-a-program-that-reaches-foreign-code-is-never-recorded-replayed-or-reused)). |
| An expression that issues a provider operation | Reported as needing the world. Nothing is issued. |

### Where a tape comes from

Recording stays explicit. The debugger adds no capture path of its own.

| Source | Path |
|---|---|
| Local run | `hirsel run --record`. |
| Test | `hirsel test --debug` keeps complete tapes of determined failures within the invocation's report budget. The paths remain valid until explicit `hirsel cache gc --test-reports` ([test debugging](spec/cli.md#test-debugging)). |
| Serving | An operator records a serving start ([above](#recording-a-serving-place)). The tape leaves the host sealed with `hirsel tape export`. |

## Unit recordings

Per-helper streams, entries, host frames, `END` frames, takes and unit operations are
recorded, and each helper stream replays as its own unit from its entry. Some takes and
handles do not replay yet: [What this build replays](#replay-of-a-run-with-helpers) lists
them, and [units](spec/tasks.md#conc-15-units) lists what is unbuilt. The rest of this
section describes the full unit-recording design.

A program that calls `task.spawn_unit` runs as several units, and each unit has its own
order of events with no order across units ([event order](spec/tasks.md#conc-10-event-order)).
A unit's behaviour is a function of its entry and of its inputs in the order it takes them
([units](spec/tasks.md#conc-15-units)). A recording of such a run is therefore one
**stream** per unit. Each stream records that unit's inputs in that unit's own order, and
replays without the other units' streams. No frame orders one unit's events against
another's, and nothing in a recording promises such an order. Total-order determinism
guarantees apply per unit and are not widened across units.

### What each stream holds

The **root stream** holds the header, the grants, the run's frames, and the unit frames
below. Each **helper stream** holds, in the helper's own order:

- its **entry** ([units](spec/tasks.md#conc-15-units)): the
  [code descriptor](spec/programs.md#prog-9-code-descriptors) of `f`,
  the root limit `n`, the root step
  bound or its absence as the helper received it, and the whole of `x` (its plain bytes and its content, with each
  handle it holds written as a handle snapshot, below). The entry is an input of the helper,
  so it is stored in full, never as a digest;
- every frame a root stream would hold for the same operations: each provider operation's
  issue and delivery, each scheduler choice, each `WAKE`, `CANCEL`, `RETIRED` and `CLOSE`,
  with the same per-operation contents as the tables above. A helper's `MEDIA_AGREEMENT`
  verdict ([packet ciphers and key agreement](spec/tls.md#tls-8-packet-ciphers-and-key-agreement)) is a frame of the
  helper's stream, exactly as a root's is of the root stream;
- each **take** (below);
- each **unit operation** the helper issues (below);
- its `END`: the helper's result, with its content and handle snapshots, or its causes
  with their sites and payloads, as `join` delivers them, and the bytes its limit holds
  then, before its owner takes its survivors over.

A run stop other than `Deadlock` writes no `END` to any stream, and each then replays
`Truncated`, as a root's does today. A `Deadlock` `END` is written to the stream of the
unit that stops.

**Secret imports.** [TLS-8](spec/tls.md#tls-8-packet-ciphers-and-key-agreement)
defines refusal order and custody. Only the live delivery of the typed import query can
read or spend the mark shared by the designations. After the local use check, every `import_traffic`,
`import_srtp` and `import_sframe` issues one synchronous `MEDIA_CAPTURE` operation,
including for a locally sealed secret. Its `OP` binds the import kind, designation,
policy, profile and suite before the alias-shared mark is read. The delivery supplies
the result and custody, so replay needs no separate observation of the mark or registry.
On success the child origin is the delivery position. On error the code is 1 if the
caller keeps the holder and 0 if the import consumed it. A spent alias returns
`Spent` with code 1 before profile or capacity checks. A duplicate send-key
registration returns `Spent` with code 0 after spending. A capacity refusal carries
the requested amount in `value` and the available amount as a `varint` in the
delivery payload. Other import refusals have zero value and empty payload. Replay
applies custody and charges against the unit's limit under TLS-8, without reading
the live spent mark or the send-key registry. A duplicate send-key refusal advances
the unit's charge ordinal for the registry entry that live execution admitted and
refunded.

**Charges released by a run-wide count.** Five charges are released when the last of
holders that can sit in several units is dropped: an agreement registry entry's 48 bytes
([packet ciphers and key agreement](spec/tls.md#tls-8-packet-ciphers-and-key-agreement)), the charge that `narrow` or
`provide.secret` admitted for a `Secret` designation, and the charge of the sealed bytes
behind one, which `seal` or the derivation admitted and which is released with the last
designation of those bytes, a `Shared` node's charges and a connection's charges.
`share` adds holders, a `Secret` is `cross`, and the counts are
run-wide, so whether a given drop is the last one follows the order of drops in every unit,
which replay does not keep. One rule covers all five, every time, whether or not a holder
ever left the unit:

- the release is an input of the **paying unit**: the unit whose limit admitted the
  charge, or, once that unit has ended with the charge among its survivors, the unit of
  the owner that kept it ([units](spec/tasks.md#conc-15-units));
- for the registry entry, designation and sealed bytes, its refund is a `refund` take
  (below) in the paying unit's stream, wherever the last
  holder ends. When the last holder is dropped in the paying unit itself, the take is at
  that drop, a take point of kind 0. When it is dropped in another unit, the refund is
  posted to the paying unit's mailbox and taken at a drain of it;
- when one drop releases both a designation and the sealed bytes behind it and both
  charges have one paying unit, its stream holds two `refund` takes at that position, the
  designation's first;
- for a `Shared` node and a connection the take is `shared release` or `last release`, not
  `refund`: when the home's or admitting unit's own drop or cleaning is the last, that take
  is in its stream at that drop, a take point of kind 0, and replay never releases either
  from its holder count.
- a key object's charge (a `KeyShare`, `Schedule`, `Sealer`, `Opener` or `HeaderMask`,
  including the ledger charges a `Schedule` holds)
  has one holder, so it needs no count while the unit that admitted it pays it. Once that
  unit has ended with it among its survivors, the owner that kept it pays it counted, by
  the same rule: every drop of a key object, and every schedule operation that can retire
  ledger charges (`key_update`, `sframe_ratchet`, `retire`, `sframe_sealer`), is a take
  point of kind 0, in record and replay alike, since a replaying unit cannot tell an
  adopted one from its own, and the owner's release of an adopted one is a `refund` take
  at that site, or a post taken at a drain when another unit drops it;
- replay applies each release at its take and never releases any of the five from a count
  the replaying units read, since they share the count objects and a count read there
  follows replay timing. The paying unit's replay keeps each registry entry, designation
  and sealed-bytes charge it admitted or took over, and each key object charge it took
  over, as counted. A `refund` take says whether it releases a counted charge: a counted
  one releases the counted charge with its limit and amount, and a plain one is applied
  to the limit, so a plain and a counted refund of one limit and amount never stand in
  for each other. A counted `refund` take that names no counted charge the unit holds is
  `Diverged(Take)`, and a charge a tape fails to refund stays held, which the unit's
  `END` charge shows. A registry entry's drop is the drop of the last share
  ticket eligible for its verdict, so its take is at that share's drop or at a drain.

So a unit that seals, shares to a helper and drops records one `refund` take for its
designation and one for the bytes, at its own drop or at the drain after the helper's
drop, according to which was last live; and its replay alone applies them there.

**Virtual capabilities across units.** A capability of virtual construction
(`provide.clock`, `random`, `random_tape`, `process`, `dir`, `net`, `stdout`, `stderr`, and
every capability a served port issues or a narrowing of one makes) is plain and `cross`
([the `send` bound](spec/tasks.md#conc-2-the-send-bound)), so it can reach another unit, and its
cell or port is then reached from more than one unit. Its **home** is the unit that ran its
constructor. Core's rule that a virtual provider's results are recomputed
([core](spec/core.md#provide)) holds only while one unit uses the cell:

- every operation on it issued by a unit other than its home passes the replay point in
  the caller's stream, an issue and a delivery, with the reply supplied on replay. A
  served port's call is answered by its server, a cell's operation from the cell; either
  way the result reaches the caller as a host provider's would;
- in the home unit, the mark is the **crossing frame**: the first unit operation of the
  home that carries out of the unit any capability whose operations reach the cell or port,
  the original, a narrowing of it, or a capability a served port issued, by the `cross`
  descriptor of the value it sends. That is a `UNIT_SPAWN` whose `x` holds one, a
  `CONN_SEND` or `CONN_TRY_SEND` whose item holds one, or a helper home's `END` whose result
  holds one. It is the crossing frame whatever its outcome (`Closed`, `Full` or a send that
  waits included). After the crossing frame each home operation on the cell has an issue and
  delivery in the home stream. Before crossing, replay runs the local transition with its
  [recorded inputs](#observations-inside-replayed-operations). The
  crossing frame is in the home's own order, so replay meets it at the same point it was
  recorded, from the frame alone, with no count read across units;
- a wait on the cell that is pending at the crossing frame (a `provide.next`, a
  `clock.idle`, a sleep, or a served call's `until` on that clock (`provide.rs:722`), which
  is issued under the code that clock's sleep uses) is issued at that frame: right after the crossing
  frame's own frame, each pending wait is an `ISSUE` with its own operation code
  (`PORT_NEXT`, `CLOCK_IDLE`, `SLEEP_UNTIL`, `SLEEP_UNTIL_WALL`), in the order the waits
  registered, with the task bit of the task that waits. Its completion is a `DONE`
  delivery, supplied on replay. For a served port each `provide.next` and its `Op` is such
  an operation and each reply is checked as an issue. On replay, from the crossing frame on,
  every operation on that cell comes from the stream, and a missing match follows the
  [replay verdicts](#replay-verdicts). A capability that arrives back at its home is used under this rule,
  not the snapshot row's;
- for [packet ciphers and key agreement](spec/tls.md#tls-8-packet-ciphers-and-key-agreement), a virtual `Random`
  whose operation passes the replay point by these rules counts as a host `Random`: a
  `key_share` or `sign_key` from it passes the replay point as a whole and its key has no
  bytes on replay. No drawn key byte is written.

Two cases show why the mark is the crossing frame and not the first foreign operation. The
root makes a `provide.random`, sends it to a helper, and draws twice; the helper draws once
between the root's draws, and the root writes no other frame between them. The root's
`CONN_SEND` comes before both draws in its order, so both are issues with deliveries in its
stream, and its replay alone gives each draw its own recorded bytes. The root serves a port
whose server task is parked in `provide.next` when the root sends the port's capability to a
helper. The `CONN_SEND` is followed by the `PORT_NEXT` `ISSUE` of the parked task, and the
helper's later call reaches it as that issue's `DONE`, so the root replayed alone wakes its
server at the recorded position.

The runtime already lets these capabilities cross: the cell sits behind the run's shared
registry (`Registry::for_unit` shares `run`), and only virtual `Net` sockets are stopped at
the crossing (`UnitSocket`).

**Sockets that cross.** A TCP `Socket` or `Listener` that a recording unit's tape made
crosses to another unit, in an item, an entry or a helper's result. The rules, and why:

- **One naming.** Every recording unit, root or helper, names its taped TCP sockets and
  listeners as `ordinal << 2` carriers of its own stream's objects, and the two low bits are
  the half. A helper whose stream is recorded gets the same socket tape the root gets from
  its `Net` grant, so a helper's `CONNECT`, `LISTEN` and `ACCEPT` make carriers as the
  root's do. A unit whose stream is cut
  at its entry has no socket tape and keeps raw reactor keys, as it does without a recording.
- **No departure frame.** The unit operation that carries the value (`UNIT_SPAWN`,
  `CONN_SEND`, `CONN_TRY_SEND`, or the helper's `END`) is the departure, and its value holds
  the socket's snapshot. When the socket leaves, its object in the sender's stream no longer
  reaches a source. No other frame is needed, because the operation is already at the
  position the departure happens. A socket that comes back without a take (a send refused
  `Full`, `Closed` or `Bounds`, a waiting send withdrawn or settled `Closed`) keeps the
  sender's own ordinal, which again reaches the socket's reactor key in that unit. That is
  why a `Closed` settlement's value names the sender's ordinals. A socket dropped in transit
  closes with no frame, as a TCP socket's drop has none.
- **Arrival.** The receiving unit's take, or the helper's entry, or the owner's helper-end
  take, gives the socket a new object ordinal in the receiving stream, and its later
  operations there name that ordinal; its halves after a split share it, as in the sender.
  A self-send takes a new ordinal too, as a client sent to itself does. A socket
  arriving where nothing named it (from a unit whose stream is cut) cuts the receiving
  stream.
- **Snapshot source.** The tag 2 and tag 3 bodies come from the sending unit's own stream,
  not from the host reactor. The direction and address come from the `CONNECT` that made
  the socket (the address it named), the `ACCEPT` (the peer address it delivered) or the
  `LISTEN` (the bound address). An accepted socket's local port is the bound port of the
  `LISTEN` whose listener the `ACCEPT` named. The state's bit 0 is set once a `RECV_BOUNDED` with room
  delivered no bytes, and bit 1 once an operation on it failed with a reset (error tag 5).
  So a replay of the sender recomputes the snapshot from frames it already checks, and the
  reactor's flags, which the tape never reads, need no new path. TLS is always 0, because a
  socket with a TLS session or half, or one a served `Net` owns, never crosses
  (`UnitSocket`).
- **No survivor kind.** A TCP socket holds no charge: its kernel queues and the reactor
  record are host memory behind provider operations, which charges do not cover
  ([budgets](spec/budgets.md)). Only a `UdpSocket`'s pool is charged, and it already
  survives as kind 5. So a helper's result that holds a TCP socket adds no survivor, and the
  helper-end take keeps the survivor list as it is.

A `UdpSocket` crosses under recording too, and a value holding one is cut (`HANDLE`) rather
than written. The receiving unit's reads are checked from its own stream
([Replay of a run with helpers](#replay-of-a-run-with-helpers)): the arrival's snapshot,
and the deliveries on its new ordinal.

The scheduler samples the host clock once per nonempty timer heap at the timer
phase. Readiness already taken at that turn wins a tie with expiry. At idle, a
member publishes its quiet state and checks for a posted arrival before the
last active member can decide quiescence for the run. The dispatch query then
checks the FIFO head or selects the recorded runnable task for a scripted run.

**Takes.** A unit **takes** an arrival when it applies it: when the arrival leaves the
unit's queue of arrivals that have reached it and changes the unit's state. That happens in
`take`, in the single-item receive fast path `take_single_item`, and in `release_take`,
which takes in port order up to a retirement notice and leaves later arrivals queued.
Draining the port into that queue is not a take. Every arrival taken is one `TAKE` frame,
in the order the unit took them.

A unit takes only at a **take point**: the scheduler's pump, between tasks or at an idle
wake, and, inside an operation, each pump of `conn.send`, `conn.try_send`, `conn.receive`,
`conn.try_receive`, `conn.receive_until`, an inbox's cleaning and its seal wait, a helper's `join` or cleaning
wait, each drop of a holder counted by a charge released by a run-wide count (above), each
drop of a key object, each schedule operation that can retire ledger charges (`key_update`,
`sframe_ratchet`, `retire`, `sframe_sealer`), and each drain of the unit's refund mailbox inside an operation. A site that can fold a UDP
retirement is also a take point, even on a visit that folds nothing. One visit that can
fold both a refund and a retirement counts once.

The native runtime drains the mailbox at these sites, each with its kind:

| drain site | kind |
|---|---|
| the commit of every event the unit records (`record_event` in `tasks.rs`), before the event, so a take there is in the gap before that event | 0 |
| a limit's end and a limit's hand-over (`Funding::end` and `Funding::handover` in `limit.rs`) | 0 |
| a binding of a task to a worker that drains before the task resumes (`hirsel_core_task_bind` in `abi.rs`, exported, called by no emitted code; the scheduler rebinds a task through `task_resume`, which does not drain, see [limit records and hand-over](spec/budgets.md#mem-20-limit-records-and-hand-over)) | 1, a scheduler pump |
| the drop of the unit's last limit handle (`Drop for Funding`) | none: it runs after the unit's `END` is written, no admission follows it, and its folds are not takes |

Any other drain an operation makes, such as `hirsel_core_refunds_drain` (exported, emitted
by no code today), is kind 0 by the same rule. A refund take names the limit the poster refunded by its limit ordinal, with
the bytes of that one post; posts a drain folds are taken in posting order. A drain inside an operation is a take-point
position whether or not mail was pending, so the count does not depend on when other units
posted. Only a post from another unit is taken; a refund one task of the unit posts to
another task's limit in the same unit is recomputed. Several take points can
fall between two events. A `TAKE` carries the gap in committed events since the previous
ordered logical frame in its stream and the count of in-operation take points. The count
starts at zero and resets only when the stream commits an event. Each in-operation take point adds one, even
when nothing arrives. A take at a scheduler pump carries the count reached so far. If
the count is zero and an empty receive visits one take point before a silent park, a take
at the following pump has gap zero and count one. A `TAKE` also carries its
**point kind**, 0 for an in-operation take point and 1 for a scheduler pump, because a take
at the count's in-operation position and one at the next pump after it have the same gap
and count. Replay applies every `TAKE` recorded for a position when it reaches that
position, in stream order. An in-operation take matches its visit count. A pump take
matches the count reached when the scheduler next applies that frame
([local scheduler order](#local-scheduler-order)). The idle pump serves a unit
whose tasks all wait. A `TAKE` adds no event, poll or provider operation, so recording still
changes no program observation ([Laws](#laws)). Its body is one of:

| arrival | what the `TAKE` holds |
|---|---|
| item | the inbox's ordinal; the sending unit's stream number and per-`(sender, inbox)` FIFO `send_seq`; the item's plain bytes and content in full; a handle snapshot for each handle it holds |
| close | the inbox's ordinal (its last client was cleaned in another unit) |
| seal answer | the ordinal of the connection whose inbox this unit cleaned. When it comes depends on how many sends other units had accepted before the seal, so the replaying unit takes the recorded answer and makes none of its own |
| settlement of a waiting send | the send's issue position in this stream; `Accepted` with its `send_seq`, `Closed` with the returned item in full, or `Withdrawn` |
| helper end | the helper handle's ordinal; the result in full with its handle snapshots, or the causes; the helper's residual steps (Step accounts, below); the bytes of the helper's run grants the owner keeps charged through its own end; and each survivor charge the owner keeps ([units](spec/tasks.md#conc-15-units)): every open connection, `Shared` node, held `Secret` designation, held sealed bytes, live key object or unretired agreement registry entry ([packet ciphers and key agreement](spec/tls.md#tls-8-packet-ciphers-and-key-agreement)), and unretired `UdpSocket` pool or group queue the helper paid for, each with its ordinal and amount |
| last release | the connection's making stream and its ordinal there, its retained header and its unused room |
| shared release | the `Shared` node's home stream and its ordinal there |
| cancel | nothing: a cancellation request for this unit's root |
| refund | whether it is counted, and the limit ordinal and amount: a plain refund another unit posted to this unit's mailbox (a key object whose charge this unit admitted and whose holder ended elsewhere, among others), or the counted release of a charge released by a run-wide count (above): a registry entry, a `Secret` designation, the sealed bytes behind one, or a key object a helper's end handed this unit, at the paying unit's own drop or at a drain. A post that carries a UDP retirement is its `RETIRED` frame, not a refund take |
| shared wake | the shared receive's ordinal among the run's shared receives ([NET-20](spec/net.md#net-20-shared-receives)): the scheduler published its note here. A pump take |
| shared take | the shared receive's ordinal, the name the socket was added under, and what the take got: the bytes in full, the peer's end, or the failure's errno. An in-operation take; a take that found nothing writes none |
| shared send | the shared receive's ordinal, the name the write half was lent under, and what it answered: a send's or commit's committed byte count, its terminal error, or the wake `shared_writable` returned with its count. An in-operation take; a send that would block and a `shared_writable` with no wake due write none, and neither does a served socket's member, whose server answers again on replay. The wake of a watched inbox or of reserved room is recorded the same way under its key; a replay makes no reservation and takes those wakes from here |
| posted read | the reader handle's ordinal, the register's `(home_stream, home_reg_ord)`, the read kind (`Read` 0, `ReadIfNewerSome` 1, or `ReadIfNewerNone` 2), the observed version (`>= 1`), the `BLOB_STREAM` SHA-256 digest of the snapshot's `SharedPayload` (present for `Read` and `ReadIfNewerSome`, omitted for `ReadIfNewerNone`), an inline run-length `repeat_count` (`>= 1`, coalescing consecutive identical-version polls), and any nested handle receiver ordinals |
| posted release | the `Posted` root's home stream and its register ordinal there (64-byte root refund) |

Each `TAKE` body starts with its arrival tag: item 0, close 1, seal answer 2, settlement 3,
helper end 4, shared wake 5, last release 6, shared release 7, cancel 8, refund 9, shared
take 10, shared send 11, posted read 12, posted release 13. A shared take's kind tag is bytes 0, ended 1, failed 2, and its
bytes are never empty. A shared send's kind tag is committed 0, failed 1, woke 2. A posted read's kind tag is `Read` 0, `ReadIfNewerSome` 1, `ReadIfNewerNone` 2. A
settlement's outcome tag is `Accepted` 0, `Closed` 1, `Withdrawn` 2; a helper end's is a
result 0, `Failed` 1, `Cancelled` 2. Any other tag is corrupt.

Within one capture a unit is named by its stream number, and an object's identity is
the pair (unit, object number). A process carries at most one tape per scheduler.
A unit crossing stays within one capture and cannot join two tapes. In every record a bare object number uses the enclosing
stream. A stream field supplies the unit for a qualified object or connection name.
The name remains valid after its creator exits. A provider callback allocates names
for the unit whose operation it serves, including when a seal runs at a pump.
Each stream assigns object numbers in
one sequence at creation or arrival and never reuses them. A limit ordinal numbers the
unit's limit records in creation order, root limit first.

**Handle snapshots.** A handle that moves into a unit, in an entry, an item, a returned
item or a helper's result, is written where it arrives as its kind, its new ordinal, and
what the receiving unit can observe of it without a host operation:

| handle | snapshot |
|---|---|
| `Client[T]` | the connection's identity as the inbox unit names it (that unit's stream number and its connection ordinal), its `cap` and room `b`, so a replay recomputes a send's `Bounds` failure, and its item's logical size, flat bytes and owner rows, so a replay rebuilds a connection of its layout |
| `Shared[T]` | its home unit's stream number and node ordinal, the 32-byte SHA-256 digest of its self-describing `SharedPayload` blob in `BLOB_STREAM`, and (in arriving snapshots) receiver ordinals for any nested handles in canonical pre-order |
| `Publisher[T]` | the register's `(home_stream, home_reg_ord)`, its `current_version` (`>= 1`), and `T`'s `flat_bytes` and `owners` rows so replay initializes a stand-in publisher at `current_version` without the home stream |
| `Reader[T]` | the register's `(home_stream, home_reg_ord)` and `T`'s `flat_bytes` and `owners` rows so replay binds a stand-in reader independently of the home stream |
| `Socket`, `Listener`, `UdpSocket` | its direction, the bound or peer address, the negotiated protocol, peer digest and binding where they exist, and the readiness and protocol state already observed |
| a capability | its kind and its rule list in the grant snapshot encoding above (a narrowed `Net` holds its narrowed rules) |
| a capability of virtual construction | its kind and its home unit's stream number; no rule list and no cell state. Every operation on it in the receiving unit passes the replay point there (virtual capabilities across units, above) |
| `Secret` designation | its designation (below) and its canonical policy |
| `KeyShare`, `Schedule`, `Sealer`, `Opener`, `HeaderMask` | its origin and profile; a schedule's stage, generations, retired spaces and sender ledger; a sealer's floor and highest sealed counter per domain; never key bytes |
| `Args`, `Child`, `Unique`, `Site`, `StaticFn`, a plain `fn` | as plain bytes; a function as its code descriptor |

A snapshot starts with its kind tag: `Client` 0, `Shared` 1, `Socket` 2, `Listener` 3,
`UdpSocket` 4, capability 5, virtual capability 6, `Secret` 7, `KeyShare` 8, `Schedule` 9,
`Sealer` 10, `Opener` 11, `HeaderMask` 12, homed capability 13, served Dir 14, marker
capability 15 (`Foreign` or `Telemetry`), `Publisher` 16, `Reader` 17. Any other tag is corrupt. Plain values have no
tag: the receiving type's layout says where they are. Because capabilities are plain, the
`cross` descriptor of a value lists every capability word it holds, inside list elements,
variants and `Shared` payloads included, so the recorder can snapshot each one.

A `Secret` or key object that arrives has no bytes on replay in the receiving unit, whatever
it had where it was made, so every use of it there passes the replay point with an issue
and a delivery.

Later host operations on a handle that arrived are issues in the receiving unit's stream,
checked and delivered there like any other. A replayed snapshot designates nothing on the
host, as every replayed handle does. A socket's `RETIRED` frame is in the stream of the
**refunded unit** ([UDP sockets and batches](spec/net.md#net-16-udp-sockets-and-batches)), at the
position where that unit folds it, and it names the pool by its home: the stream number
`u32` whose object ordinal it is, then the pool id (`ordinal << 1`, plus 1 for a group's
intake). That is the name its helper-end survivor carries (kinds 5 and 6 below), so a pool
an owner adopted from a helper is named the same in the owner's `RETIRED`, and replay
resolves another stream's `RETIRED` against the owner's kept survivor charge.

**Designations across units.** A designation is its origin kind (`Granted` 0, `Sealed` 1,
`Derived` 2, `Unwrapped` 3, `Fetched` 4, `GeneratedSigningKey` 5, `Prompted` 6, `Agreed` 7, `KemShared` 8), the stream
number of the unit that made it, and that kind's number in that unit's own order: a grant
ordinal, the order of a seal or ML-KEM result in the unit's seal sequence, of an unwrap among its unwraps, or
the position of the `SECRET_KDF`, credential, `MEDIA_SIGN_KEY`, `STDIN_SECRET` or, for
`secret.agree` of an opaque share, `MEDIA_AGREEMENT` delivery. No count is run-wide. A designation that arrives keeps its origin. The canonical arguments
of `SEND_SECRET`, `SECRET_MAC` and `SECRET_KDF` bind the full designation. Every field that
holds a designation, in these arguments, `SCRAM`, `TLS_ACCEPT`, a schedule import and a
`Secret` snapshot (tag 7), writes it as origin kind `u8`, stream `u32`, ordinal `varint`.

Connection send admission and withdrawal take effect at the sending unit's current
position. Replay supplies the recorded admission or waiting ID and resolves a cancellation
against the recorded settlement. A size outside the connection's room still fails locally.

**Unit operations.** These are frames of the unit that performs them. They are checked on
replay like a provider issue, and each outcome that depends on another unit's state is
supplied from the stream:

| operation | at issue (checked on replay) | at delivery (supplied on replay) |
|---|---|---|
| `UNIT_SPAWN` | canonical args = the code descriptor of `f`, `n`, and `x` by the canonical-arguments rule | the new helper's stream number, as an `OP` |
| `CONN_SEND` | client ordinal; the item by the canonical-arguments rule | `Accepted` or `Closed` at once as an `OP`; a send that waits is an `ISSUE`, and its settlement is a later `TAKE` |
| `CONN_TRY_SEND` | as `CONN_SEND` | `Accepted`, `Full` or `Closed`, as an `OP` |
| `UNIT_CANCEL` | the helper handle's ordinal | nothing |
| `POST_PUBLISH` | publisher handle ordinal; register `(home_stream, home_reg_ord)`, `new_version` (`>= 2`), and `blob_digest` (`[u8; 32]` in `BLOB_STREAM`) | `new_version`, as an `OP` |
| `CLOSE` of a client, inbox, `Publisher` or `Reader` | the ordinal and part (`0` `Publisher`, `1` `Reader`), as for every dropped host handle | the outcome |

A refused `spawn_unit` is no frame: its admissions are against the spawner's own limits,
and replay recomputes them. The helper's step bound is half the spawner's remaining steps
([MEM-30](spec/budgets.md#mem-30-step-bounds)). The helper's stream holds the bound it
received, so a helper replays from its own entry without its spawner.

### Local scheduler order

Each recorded unit has one recording owner and one stream, open from entry through
exit. Both the launcher and a helper open the stream before their root task's first
dispatch and before any guest code runs. At entry the root is the unit's only task.
It has task id zero and its children receive unit-local task ids
at spawn. Workers can run several units. A helper replays from its own entry with
only its stream's inputs, irrespective of worker placement. A scheduler-less
provider call has no dispatch.

Record a `TURN` at every selection, before the selected task runs, including the
first root dispatch, a silent checkpoint, a park and a repeated dispatch of the
same task. Continuing in place retains the turn. FIFO promotes the entire deferred
queue when the ready queue is empty, selects the ordinary head and checks its id
against `TURN`. For the commit chooser, `TURN` names the runnable task to
dispatch and `CHOOSE` checks the committer by its index among live tasks.
The selected task must be eligible to spend its step account
([MEM-30](spec/budgets.md#mem-30-step-bounds)).

A slice end is an event, so the gap of the `TURN` after it counts it, and that `TURN` has the
slice bit. The bit tells "`g` events, then the task parked" from "`g - 1` events, then a slice
end", which the gap alone does not. A replay counts its own steps and ends its own slices
([another build](#replay)). It takes a `TURN` with the slice bit only when the task that ran
ended a slice since the last `TURN`, and a `TURN` without the bit only when it did not.
Otherwise the verdict is `Diverged(Schedule)` at that `TURN`. The tape names no site for a
slice end, a step-bound stop or a refused reservation: the replaying build's count places
each.

The stream orders inputs where they first change the unit's state. At a pump,
apply consecutive pump inputs in stream order at their event gap and take-point
count where present. A `DONE` admits a completion when it makes the waiter ready.
A separate readiness or deadline admission uses `WAKE`. A refund or pool retirement
applies at the payer's `TAKE` or `RETIRED` fold, including inside an operation.
Empty polls and stale posts add no input. Recompute a synchronous local wake once
at its causing action. This also applies to a local cancellation. A helper receives
its owner's cancellation at the cancel `TAKE`. When the scheduler admits an outside
cancellation at a `CANCEL` frame, waking the cancelled task adds no readiness `WAKE`.
A pump runs after the preceding task parks, requeues or ends.
A FIFO task checks its own park, poll and slice boundaries while running. A pump
frame cannot interrupt it. During a turn, consume a frame at the operation that
produced it. Neither a dispatch witness nor a recorded admission adds a program event.

For ordinary serving the launcher uses a build without recording. At a new `Serving`
start it refuses a recording assembly without a capture destination before launching a
child. The refusal names the assembly and says that a recording image serves only
while recording.

### Observations inside replayed operations

When a transition runs again on replay, an outside decision that its existing
inputs do not fix uses an `OBSERVE` in the task's stream at the read, before the
first branch, queue change, arm or notification that uses the answer.
Replay checks the query and supplies its answer before executing that branch. This applies at
admission, wait, issue, resume, abort and delivery. Consecutive reads can disagree.
An absent deadline and a decision made entirely from replayed local state need no
input. A clock operation already recorded at the read site supplies its own answer.

The deadline query identifies a clock read inside a substituted provider or the issue
or resume of an uncrossed served call. In the latter case, a passed host deadline can return a timeout before the
port allocates a call id. A future deadline lets the port queue the call and notify its
server. If it tests again after publication, that observation can time out the queued
call in the same turn. Replay runs the ordinary port transitions for each answer.
A pending deadline has a logical arm wherever the live transition installs one.
[Local scheduler order](#local-scheduler-order) governs its later wake or completion.

Served UDP open, bind and bind-group take an admission-phase handle-reservation
observation after local grant and payer checks and before calling the port.
The request is one handle for a socket, or one plus the member count for a UDP
group. Exhaustion returns `Exhausted` and releases the pending charge without
calling the provider. A reservation continues to the provider with private replay
handles. The same replay allocator supplies the private carriers after a substituted
UDP provider delivers a successful open. Neither route consults the live allowance
or changes a delivered success into exhaustion.

The scheduler holds an installed provider behind a typed port. Its wait, issue,
resume, abort and delivery follow the same four-state operation in ordinary
execution, capture and replay.

Unit takes cross the boundary when the receiving unit applies them. The active
receiver's single-item path and an owner's last-release drain record at their
in-operation positions. The scheduler pump records at its pump position.

The payer receives foreign refund credits at its mailbox drain. At a task
bind the credit belongs to the pump. Inside an operation it belongs to the
take point reached by that operation.

At a scheduler pump the input boundary applies outside cancellations before
effective readiness and applies expired timers last. Each live ready keeps the
identity of the parked operation captured for this turn.

For a provider transition supplied in full, the first pre-issue park uses `WAIT`,
an immediate result uses `OP`, and a pending issue uses `ISSUE` and its later `DONE`.
An outside refusal returned before queueing is an immediate result. A failure after
issue belongs to the completion. The result includes the bytes, counts and errors
delivered to the program. Host polls, capacity checks and OS calls private to that
transition need no further record. If a callback also changes state observed by
recomputed code, replay applies that effect at its recorded position. For example, an
arm on an uncrossed virtual clock can change what `clock.idle` returns.

**Planned Runner entry input.** When the exclusive Runner head supplies a boot stamp
to a participating transact entry, it samples its own suspend-inclusive boot clock
once for the logical call in that writer open, after receipt and before the first body
invocation. Its `OBSERVE` supplies the inert nanosecond value at that boundary.
Every Store retry of that call reuses the value. The entry receives no clock grant.
Only an active recording captures the stamp.

### Helper step residuals and connection operations

A helper's grant is the step bound its entry holds. Its `END` and its owner's helper-end
`TAKE` both carry its **residual**, the steps of the grant it left unused (0 when it received
no bound, and for `Deadlock`). The owner returns the residual from its own `TAKE` to the bound
that granted it, at the join or the cleaning of the handle, so a replay of the owner alone
needs no other stream. The owner checks the received residual and the helper checks
its own recomputed residual at `END` under [replay verdicts](#replay-verdicts). Both checks
hold on another build of the revision, whose steps are the recording build's
([another build](#replay)).

A send is an output, so its item is checked, not stored: 16 bytes or fewer literally,
longer as a digest, as every sent buffer is. Whether a send is accepted at once, and whether
a `try_send` finds room, depends on how far another unit has received, so it is an input
and comes from the stream. A `CLOSE` of the last client or of an inbox is matched by its
ordinal and part, not by its position, as specified in
[What a recording holds](#what-a-recording-holds). A refund
a unit sends to another unit is no frame in the sender's stream: the sender's replay
recomputes it from the charges and the drops it checks, and drops it at the other unit's
mailbox as it drops published arrivals. The unit that receives it takes it as a `refund`
take.

`conn.receive`, `conn.try_receive`, `conn.new`, `conn.client`, `shared.new` and
`shared.share` are not frames. What they observe is the unit's own state after the takes
the stream supplies, so replay recomputes them: an `Empty` from `try_receive` follows from
the takes before it, and a `Capacity` from `receive` from the unit's own limit.
`conn.receive_until` uses the same takes and limit. A clock at the replay point
supplies its deadline observations and wakes as it does for `channel.receive_until`.

### Replay of a run with helpers

A replay opens every stream of the tape and starts each as its own unit, with its entry
from its stream: the root from the header, a helper from its stream's entry. It does not
wait for the parent to reach the spawn, and it may start streams in any order or in
batches, since none depends on another. A helper whose entry's code descriptor does not
resolve in the replaying build, which only `--diagnose` across revisions can meet, ends
`Diverged(Op)` at position 0 of its stream. A full replay requires a stream for every stream
number a replayed `UNIT_SPAWN` delivery names. For one the index does not hold, that unit's
verdict is `replay: Truncated at 0 in UNIT`, named from the spawner's name and spawn index,
and the spawner replays on. A stream whose parent stream is absent is named `?.<stream number>` and sorts
last. `--unit` skips the missing-stream check. Each unit replays against its own stream alone:

- every take comes from its `TAKE` frames, at their positions. Arrivals that other replaying
  units publish are dropped at the port and never taken;
- every unit operation is checked at issue and its outcome supplied, as for a provider issue;
- `UNIT_SPAWN` makes a helper handle whose end, result and causes come from the parent's
  own `TAKE` of the helper's end. It starts nothing: the child is already replaying from its
  own stream;
- `UNIT_CANCEL` and the drops of clients and inboxes are checked and reach no other unit.

So no unit's replay depends on how the others are scheduled or on how many workers run
them. A replay at any worker count of a recording made at any other worker count makes the
same observations in every unit. A program that can spawn helper units runs on
[`build.workers`](spec/tasks.md#conc-15-units) workers in ordinary runs, recording and
replay, and nothing else sets the count. The count is absent from the tape and from the
replaying build's identity, so a build that differs from the recording build only in
`build.workers` replays its tape. Each unit waits for the others' verdicts
off its worker. `hirsel tape replay app --tape PATH --unit NAME` replays one
unit's stream alone and leaves the other streams unread.

**What this build replays.** Every stream replays as above, each helper as a unit of its
own from its stream's entry, on the pool beside the root, when its entry's value, its helper ends' results, and its items hold plain bytes, lists (including lists whose elements hold handles or functions),
functions, granted capabilities, marker capabilities (`Foreign`, `Telemetry`), `Secret`s (other than derived or unwrapped), `KeyShare`s, `Client`s, `Shared` holders (plain payloads, foreign `Shared[Bytes]`, and nested-owner `Shared[T]` payloads unpacked from `BLOB_STREAM` into per-unit stand-in nodes), and TCP `Socket`s or `Listener`s. A helper's entry capability becomes an object of the helper's stream, by the
ordinal the entry gives it. Helper-end survivors are kept by their owner under their `SurvivorName` and released at the recorded `LastRelease`, `SharedRelease`, foreign `RETIRED`, or tag-9 `Refund` take (during replay, the limit forest holds real foreign refund posts and credits each refund at its take). Waiting sends (`CONN_SEND` `ISSUE`) enter a pending-send ledger resolved by their tag-3 settlement take (`Accepted`, `Closed`, or `Withdrawn`), returning detached crossing sockets on refusal. When every started stream has its verdict, the replay writes the
lines that are not `Sealed`, as below, and exits 1 if it wrote any, else 0.
The unit pumps when a scheduler take is due, even if every task waits for a helper.
What this build does not replay yet stops the replay with
`replay: refused: WHY` and exit 2 for the whole replay, as a refusal at open does: an entry, result or item holding a `Schedule`, a
`Sealer`, an `Opener`, a `HeaderMask`, a `UdpSocket`, or a `Secret` derived or unwrapped in another unit (its
designation does not say whether the program held its parent's bytes); and an entry, result or item holding a capability of
virtual construction (including a virtual-provider `Net`) or an `Env`, `Exec` or `Cred` capability, whose rules the
root's startup holds by its own ordinals. A granted or narrowed `Net` capability replays: its tag 5 snapshot carries its recorded rules and installs them under the receiving unit's arrival ordinal. Any other arriving granted capability replays as its tag 5 snapshot, numbered where it arrives and granted on the receiving unit's own cell with the kind and stored bytes the snapshot carries, so its operations are checked against that unit's stream. An arriving `Secret` replays as its designation and
policy with no bytes behind it, as one holder with no charge: its charges stay with the
unit that paid them, and only that unit's refund takes return them. An arriving `KeyShare`
replays as its snapshot, numbered where it arrives, with no key and no charge: its
agreement takes the recorded verdict, and it takes no number among the run's shares, since
the stream that made it counted it there. A replayed send or spawn delivers nothing, so the
share that left still holds its 64 bytes in the unit that paid them. When the snapshot
arrives back in that unit, the arriving share holds those bytes again, as the
recording's share did throughout, and its drop or agreement there refunds them with no
take, as the recording's did. An arriving client replays as a stand-in: a connection of its own with the `cap`, room and item layout its snapshot carries, whose inbox no unit takes from. A send through it is checked against the stream and delivers nothing, and its drop's `CLOSE` is checked as any drop's is. A client that a replayed spawn or send hands to another unit is dropped where it leaves, so its connection's close reaches its owner, whose own `TAKE` of the close takes it. A `--diagnose` replay by a build of another revision refuses an arriving client and any arriving `Shared` holder whose payload holds owners, since their recorded owner layouts need not be that build's. A failed or cancelled helper end delivers its recorded causes to
the join, and `UNIT_CANCEL` is checked against the owner's stream. A unit's own connections
replay: `CONN_SEND` and `CONN_TRY_SEND` are checked with the item at issue and deliver
nothing, the item reaches the inbox at its `TAKE`, and the drops of clients and inboxes are
checked as `CLOSE`s whose close, seal answer and last release are taken at their `TAKE`s.
A package replay (`hirsel tape replay PACKAGE`) refuses `--unit`: only the operator replay of a pinned image
replays one unit. These limits close as the helper streams' replay lands.

A **unit name** is fixed by the program and its inputs, never by a pool id: the root is
`root`, and a helper is its parent's name, a dot, and the helper's 0-based index among its
parent's `UNIT_SPAWN`s that started, so `root.2.0` is the first helper of the root's third.
A helper stream records its parent's stream number and spawn index, and replay derives each
name from those.

Replay does not compare one stream with another: it does not check that an item one unit
sent equals the item another took, or that a parent's `UNIT_SPAWN` arguments equal its
child's entry. Each unit's replay is exact for what that unit observed, which is the only
thing a replay promises, and a tape is the recorder's own file
([What a recording holds](#what-a-recording-holds)). The block check covers the tape id,
so a block from another recording is `Damaged` (format, below). That the streams of one
recording agree is a property of the recorder, verified by the stream-agreement tests below. The missing-stream
check above is not such a comparison: it checks the tape for an outcome the recorder is
specified to produce, a stream for every helper that started.

Each unit uses the [replay verdicts](#replay-verdicts). A fault stops that unit at its
position. The other units go on to their own ends. When every
stream has ended, the replay writes one line for each stream whose verdict is not
`Sealed`, ordered by spawn-index path, compared numerically (`root.2` before `root.10`):
`replay: VERDICT at N in UNIT`. N counts frames in that
stream after its entry. A replay whose streams are all `Sealed` with no opaque or pruned
units writes nothing and exits 0. Otherwise it exits 1 when any recorded unit did not seal.

**Opaque helper units and partial verdicts.** A helper unit whose static closure reaches
native foreign code ([FFI-8](spec/foreign.md#ffi-8-a-program-that-reaches-foreign-code-is-never-recorded-replayed-or-reused))
runs live with `Side::Opaque`: it writes no frames, unwraps crossed capabilities to their live
host sources, emits one single-block `OPAQUE` header (`flags = 8`, `seq = 0`, payload
`parent: u32 | spawn_index: u64 | descriptor: bytes`), and still populates crossing metadata
(`BLOB_STREAM` `Shared` payloads, connection identities, and socket snapshots) so every
recorded neighbor captures everything the opaque unit emitted in full. If an opaque helper
spawns a pure-Hirsel child unit, that child runs as a full recorded stream under the opaque
unit's path (`root.0.0`). On replay, opaque and pruned streams are never started (zero native
code runs), `UNIT_SPAWN` checks accept them without emitting `Truncated at 0`, and `--unit`
naming an opaque or pruned unit refuses (`replay: refused: --unit names an opaque unit (not recorded)`
or `--unit names a pruned unit (not recorded)`). Whenever a full replay includes at least one opaque or pruned unit,
it appends a summary line to stderr after any per-unit failure lines:

- `replay: sealed: n of m units; opaque: k` (when `pruned == 0`), or
- `replay: sealed: n of m units; opaque: k; pruned: p` (when `pruned > 0`),

exiting 0 when every recorded unit sealed (`n + k + p == m`) and 1 otherwise. In JSON output,
a partial sealed replay reports `result.verdict = {"kind": "Sealed", "sealed": n, "total": m,
"opaque": k, "pruned": p}` together with sorted `result.opaque_units` / `result.pruned_units`
arrays; a failing partial replay keeps the first failure in `result.verdict` and reports the
counts under `result.summary`.

**Truncation.** Each stream is truncated alone. A writer queue that cannot take a stream's
block truncates that stream there and no other, and a crash leaves each stream ending at
its last complete block. The launcher writes `record: truncated at N in UNIT: REASON` once
per truncated stream, ordered by spawn-index path, compared numerically. Its replay ends `Truncated` at that position.

**Credentials.** A taken item, a helper's entry and its result are received plaintext, so
they are stored in full and the recording stays credential-bearing. A `Secret` that moves
between units moves as its designation, never as bytes.

### Offline verification

`hirsel tape verify TAPE [--json]` checks a recording's structural integrity and cross-unit
history consistency offline via `hirsel_tape_format::verify`, without executing guest code,
requiring a compiler or binary, or printing payload bytes. It accepts both raw `.tape` files
and sealed `.htseal` recordings (using `HIRSEL_TAPE_KEY_FILE` when sealed) and requires no
`--include-credentials` flag because every violation witness is redacted.

Checks performed in one linear index/stream pass plus graph verification (`C1`–`C7`):

- **C1 (Block & index integrity):** Every block header, sequence number, and `xxh3` check
  passes; stream `0` is present; no parent cycles or orphan streams with missing parents; no
  `TRUNCATED` or unended recorded streams or truncated `BLOB_STREAM`. `OPAQUE` and `PRUNED`
  blocks are valid single-block stream tombstones.
- **C2 (`BLOB_STREAM` integrity & acyclicity):** Every blob hashes to its 32-byte `SHA-256`
  digest, every `BlobKind::SharedPayload` decodes cleanly, every digest referenced by an
  `Entry`, `Arrival::Item`, `Settlement::Closed`, `Arrival::HelperEnd`, `Frame::HelperEnd`,
  `POST_PUBLISH`, `Arrival::PostedRead`, or nested `SharedPayload` exists in `BLOB_STREAM`
  (even when the blob's home unit is `Opaque` or `Pruned`), and the nested blob graph is
  acyclic.
- **C3 (`UNIT_SPAWN` ↔ `Entry` ↔ `HelperEnd` parity):** Every recorded `UNIT_SPAWN` matches a
  child stream with matching `(parent, spawn_index)` (and every child of a `Recorded` parent
  has a matching `UNIT_SPAWN`). For `Recorded` children, `Args::of(entry_spawn_args)` matches
  `UNIT_SPAWN.args`, and matched `Arrival::HelperEnd` takes agree with the child's
  `Frame::HelperEnd` on outcome kind, residual steps, and canonical outcome body. For `Opaque`
  children, `(parent, spawn_index)` (and literal descriptor when present) are checked while
  `HelperEnd` outcomes are unconstrained; `Pruned` children check `(parent, spawn_index)` only.
  Children spawned by an `Opaque` or `Pruned` parent are admitted without a parent `UNIT_SPAWN`.
- **C4 (Per-sender FIFO `CONN_SEND` ↔ `Arrival::Item`):** For every `Arrival::Item` in a
  recorded stream whose `sender_stream` is `Recorded`, `send_seq` advances strictly
  `0, 1, 2, ...` per `(sender_stream, receiver, conn_ordinal)`, matches an accepted
  `CONN_SEND` / `CONN_TRY_SEND` (`OP` with outcome `0` or `ISSUE` settled with
  `Settlement::Accepted`), and matches the canonical payload digest (`Args::of`). Items from
  `Opaque` or `Pruned` senders are unconstrained external peers (blob digests still verified by
  C2); items naming an absent stream ID fail with `UnmatchedTake`.
- **C5 (Release uniqueness & survivor adoption):** Across `LastRelease`, `SharedRelease`, and
  `PostedRelease` (`SurvivorKind::Posted` = tag 8), each `(kind, home_stream, home_ordinal)`
  releases at most once across the entire tape, and any release by a unit other than
  `home_stream` must follow an earlier `Arrival::HelperEnd` survivor adoption in that unit.
- **C6 (Cross-unit causal acyclicity):** Intra-stream program order plus `spawn`, `helper_end`,
  `conn_send`, and `posted_read` edges across recorded streams must form a DAG (verified by
  Kahn's topological sort, emitting a shortest-cycle witness on failure). Edges incident to
  `Opaque` or `Pruned` streams are omitted.
- **C7 (`RegisterVerifier` / `PostedRegisterVerifier`):** Every `Arrival::PostedRead` has
  `repeat_count >= 1`, is monotonic per `(reader_stream, reader_ordinal, home_stream,
  home_reg_ord)`, matches a recorded `POST_PUBLISH` (or initial version 1, or an
  `Opaque`/`Pruned` publisher), has no duplicate publish versions, and satisfies
  happens-before linearizability (`publish(v1)` happens-before `read(v2)` implies `v2 >= v1`).

**Exit codes and output:**

- Exit `0` (consistent): prints `verify: consistent (sealed: n, opaque: k, pruned: p, blobs: b)`
  on stdout (or JSON envelope with `outcome.kind = "Consistent"`, `result.consistent = true`,
  counts, and empty `violations`).
- Exit `1` (inconsistent or damaged/truncated): prints one `verify: <witness>` line per
  violation on stderr (or JSON envelope with `result.consistent = false` and structured
  redacted `result.violations` entries carrying `kind`, `message`, and structural fields).
- Exit `2` (refused): missing/unreadable file, missing tape key for `.htseal`, or
  `UnsupportedFormat`, printing `verify: refused: <reason>` on stderr (or invalid-input JSON
  envelope).

### Bounded epoch-unit recordings

Long-running programs structured as sequential or periodic child units ("epochs") can bound
recording size both offline and live without breaking replay or offline consistency verification:

- **`PRUNED` tombstones (`flags = 16`):** Any finished non-root child stream (`stream != 0`,
  `stream != BLOB_STREAM`) may be replaced by a single 40-byte tombstone block (`flags = PRUNED`,
  `seq = 0`, payload = `parent_stream: u32 | spawn_index: u64`). `Index::paths()` preserves
  descendant naming (`root.k.0` under a pruned `root.k`), `Index::is_complete()` treats `Pruned`
  as complete, and replay skips `Pruned` streams without emitting `Truncated at 0`, printing
  `replay: sealed: n of m units; opaque: k; pruned: p` (and reporting `pruned` + `pruned_units`
  in the JSON envelope). Standalone `hirsel tape replay --unit` on a pruned unit refuses with
  exit `2` (`--unit names a pruned unit (not recorded)`).
- **Offline pruning (`hirsel tape prune TAPE --out FILE [--drop-unit UNIT]... [--keep-last-epochs N] [--json]`):**
  Replaces the selected finished child streams (`--drop-unit UNIT` and/or older finished direct
  children of `root` outside the last `N` epochs via `--keep-last-epochs N`) with `PRUNED`
  tombstones and performs transitive `BLOB_STREAM` garbage collection — walking every surviving
  recorded stream (`Entry`, `TAKE`, `POST_PUBLISH`, `HelperEnd`) and following nested
  `SharedPayload` references so dead blobs exclusive to pruned epochs are dropped while live
  blobs still referenced by `root` or surviving siblings (even when allocated by a pruned epoch)
  are retained and re-numbered `seq = 0, 1, ...`, ending with stream `0`'s `END` block last.
  Accepts raw `.tape` and sealed `.htseal` inputs and stages output atomically without clobbering
  `FILE`. Refuses to drop `root`, opaque streams, unknown units, or unfinished/truncated streams
  (exit `2`).
- **Live bounded flight recorder (`HIRSEL_RECORD_KEEP_EPOCHS=K`):** Read and removed from the
  environment alongside `HIRSEL_RECORD` before any `Env` grant snapshot (invisible to the guest
  per `CAP-9`; unset keeps all streams). When set to a nonnegative integer `K`, active streams
  and root spool into a private staging directory beside `PATH` while finished child streams
  enter a FIFO ring of capacity `K`. When finished child `#(K+1)` completes (`END`), finished
  child `#1`'s spool file is unlinked immediately and recorded as a `(stream_id, parent,
  spawn_index)` tombstone. On flush/exit, the writer runs transitive blob GC, assembles the final
  single-file tape atomically onto `PATH`, and deletes the staging directory.
- **Law P6-EPOCH:** For 16 sequential epoch units `root.0` .. `root.15` where `root.0` allocates
  a 256 KiB `Shared[Bytes]` passed to `root.15` and another returned to `root`, both
  `hirsel tape prune --keep-last-epochs 2` and live `HIRSEL_RECORD_KEEP_EPOCHS=2` produce tapes
  that pass `hirsel tape verify` (`Consistent`, `sealed: 3`, `pruned: 14`), drop dead blobs from
  `root.0` .. `root.13` while retaining live blobs referenced by `root` and `root.15`, seal full
  replay with `replay: sealed: 3 of 17 units; opaque: 0; pruned: 14` (exit `0`), and seal
  standalone `--unit root.15` (exit `0`).

### Unit stream format

The reader admits the current format under the [replay admission rules](#replay).

The layouts below use the encodings in `crates/hirsel-tape-format`: `u8`, `u16`,
`u32` and `u64` are little-endian fixed-width integers; `varint` is canonical unsigned LEB128
(at most 10 bytes, no overlong final `0x00`, a 10th byte of at most 1); `bytes` is a `varint`
length followed by that many bytes. A field that breaks its layout, a tag outside its table,
or a byte string with bytes left after its last field is `Corrupt`.

**Blocks.** Every block, in every stream, is:

| field | width | value |
|---|---|---|
| flags | `u8` | 0, `END` 2, `TRUNCATED` 4, `OPAQUE` 8 or `PRUNED` 16 (`OPAQUE` and `PRUNED` are single-block non-root stream tombstones); any other value is `Damaged` |
| magic | 3 bytes | `HTB` |
| stream | `u32` | the stream number: 0 for the root; `1..=u32::MAX-1` for helpers (allocated when a spawn starts, unique in the file, not part of the unit's name); `BLOB_STREAM = u32::MAX` (`0xffff_ffff`) is reserved for content-addressed deduplicated blobs |
| seq | `u64` | this block's index among its own stream's blocks, from 0 |
| len | `u32` | payload length, at most 1 MiB |
| payload | `len` bytes | |
| check | `u64` | xxh3-64, seed 0, over the 16-byte tape id, then the 20 head bytes (flags to len), then the payload |

The head is 20 bytes. The check covers the stream number, so a
block moved between streams fails its check. Each stream's block 0 is its **header block**,
with flags 0 (or `OPAQUE`/`PRUNED` for a tombstone stream); its later blocks hold frames. The
root's header block payload starts with the format word 36 (`u16`, `0x0024`) and holds the
tape id every check uses. Replay checks the word at open and refuses any other value with
`UnsupportedFormat`.

**Offline verification (`hirsel tape verify`, C1–C7).** See [Offline verification](#offline-verification) below for the CLI contract, peer semantics, and redacted violation witnesses.

**Blob stream (`BLOB_STREAM = u32::MAX`).** Large content-addressed payloads (starting with
`Shared` payloads) are stored once inside the same tape file under the reserved stream
`u32::MAX`, keyed by `SHA-256(kind_byte || body_bytes)`:

- `BlobStart` (`0x01`): `digest: [u8; 32]`, `kind: u8` (`RawBytes` 0, `SharedPayload` 1),
  `total_len: varint`, `first_chunk: bytes` (up to 64 KiB).
- `BlobChunk` (`0x02`): `chunk: bytes` (continues the open blob in `BLOB_STREAM` sequence order
  until `total_len` bytes are received).

A duplicate digest in `BLOB_STREAM`, an unexpected `BlobChunk`, or a blob left incomplete when
stream 0 has ended is `Damaged`. Every blob read re-verifies its SHA-256 digest. A
`BlobKind::SharedPayload` body is self-describing: `flat_bytes: varint`,
`owner_row_count: varint`, `[offset, kind, elem_size, elem_align]` (`4 × varint` per row),
and the payload's `CanonicalValue`. Keeping per-receiver nested handle ordinals in the
referencing `Shared` snapshot means N-way fan-out writes one blob.

**Helper stream header.** A helper stream's header block payload is:

| field | width |
|---|---|
| parent | `u32`: the parent's stream number |
| spawn index | `u64`: the helper's 0-based index among its parent's `UNIT_SPAWN`s that started |
| entry | a carrier (below) holding the entry |

The length-prefixed first chunk ends the header payload. Any remaining entry bytes
occur in `DATA` frames at the start of the stream's following blocks, before any other frame. The joined entry is:

| field | width |
|---|---|
| descriptor | `bytes`: `f`'s [code identity bytes](spec/programs.md#prog-9-code-descriptors), version byte `0x03` first |
| `n` | `u64` |
| bound | `u8` 0 when the helper received no step bound; `u8` 1 followed by the bound as a `u64` |
| `x` | a value (below) |

**Carriers.** A field that can outgrow one chunk is a **carrier**, laid out as an `Exec`
`GRANT` frame lays out its profile snapshot: a `varint` total length `T`, then a `bytes`
first chunk of 1 to `min(T, 65536)` bytes. Each `DATA` frame (head `0x09`, then a `bytes`
chunk of 1 to 65536 bytes) that follows adds its chunk, until `T` bytes are held; no other
frame comes between, and a chunk that passes `T` is `Corrupt`. The writer fills every chunk
to 64 KiB but the last. The carrier's fields are read from the joined `T` bytes, never from a
chunk. The carriers are a helper's entry, every `TAKE` body and a helper's `END` outcome. A
helper end's survivor list is inside its `TAKE` body, so it continues with the body.

**Values.** A value that crosses units, `x`, an item, a returned item, a helper's result
or a `Shared` payload, is:

| field | width |
|---|---|
| plain | `bytes`: the value's inline bytes at the receiving type's layout, with padding and every owner word (each sequence carrier, handle word, capability word and function word) written as zero bytes |
| part count | `varint` |
| parts | each a part tag `u8`, then: 0 **sequence**: `bytes`, the elements in index order at their layout, their padding and owner words zeroed; 1 **handle**: a snapshot (below); 2 **function**: `bytes`, the function's identity bytes |

Parts come in owner order: the value's owner words by ascending offset, and each sequence's
part is followed at once by the parts of the owner words inside its elements, element by
element, before the next owner word of the value that holds the sequence. Padding crosses
as zero, including any bytes outside a variant's tag and active fields. A variant is its tag,
in the plain bytes where its layout puts it, then its active case as a record of that case's
fields: each owner word of that case (a sequence, client, socket, `Shared` holder, `Secret`,
capability or function word) gets a part, and nothing of another case does. The `cross`
descriptor lists each case's owner words and padding behind a guard row that names the case
by its tag word, both inline and in sequence elements. A variant laid out in the niche of one
of its owner words keeps its case in the plain bytes: a sequence's capacity is written as
zero, which is outside its niche, and a `Shared` holder word of the case that holds it is
written as 1, the first value past the null niche, so that zero still names the other case.
A Media row names the owned word of a `KeyShare`, `Schedule`, `Sealer`, `Opener` or
`HeaderMask`. It gets one handle part, and the native word is zeroed in the inline bytes.
The format reads a
value without its type. Matching the parts to the receiving type's owners, their kinds and
each sequence's length as a multiple of its element size, is the replay's: a mismatch is
`Diverged(Take)` in a `TAKE` and `Diverged(Op)` at position 0 in an entry, as for a
descriptor that does not resolve.

A value's **canonical form** is its bytes as above with each snapshot's ordinal field left
out, at every depth. The sender cannot know the ordinals the receiving stream allocates, so
the arguments of `UNIT_SPAWN`, `CONN_SEND` and `CONN_TRY_SEND` hash the canonical form, and
stream-agreement checks compare a sent item with the canonical form of the item taken.

**Snapshots.** A snapshot is its kind tag `u8` (above), its object ordinal in the
receiving stream as a `varint`, then:

| tag | body |
|---|---|
| 0 `Client` | inbox stream `u32`; connection ordinal `varint`; `cap` `u64`; room `b` `u64`; item logical size `u64`; item flat bytes `u64`; owner row count `varint`, then per row its offset, kind, length and stride as 4 `varint`s |
| 1 `Shared` | home stream `u32`; node ordinal `varint`; `blob_digest` `[u8; 32]` (SHA-256 of a `BlobKind::SharedPayload` entry in `BLOB_STREAM`); outside canonical form, `nested_count` `varint` followed by `nested_count` receiver ordinals (`varint`) in canonical pre-order DFS for any handles nested inside the payload |
| 2 `Socket` | direction `u8` (0 made by `CONNECT`, 1 by `ACCEPT`); peer address, 19 bytes as a `LISTEN` delivery writes one; local port `u16` little-endian, the bound port of the listener that accepted it ([TLS-9](spec/tls.md#tls-9-server-handshake)'s `TlsClient` rules read it), 0 for a `CONNECT`'s socket and nonzero there `Corrupt`; TLS `u8` 0, or 1 followed by the `TLS_CONNECT` success payload as `bytes`; state `u8`, bit 0 end of stream received and bit 1 reset received, as the sending unit's stream showed them (sockets that cross, above), other bits `Corrupt`; peer address for `CONNECT` the address it named |
| 3 `Listener` | direction `u8`, always 0, any other value is `Corrupt`; bound address, 19 bytes |
| 4 `UdpSocket` | direction `u8`, always 0, any other value is `Corrupt`; bound address, 19 bytes; peer `u8` 0, or 1 followed by the connected address, 19 bytes |
| 5 capability | grant kind `u8` as the `GRANT` frame writes it (`Dir` 0, `Net` 1, `Clock` 2, `Random` 3, `Stdout` 4, `Stderr` 5, `Stdin` 6, `Env` 7, `Process` 8, `Tasks` 9, `Exec` 13, `Cred` 14; a `random_tape` cell is `Random`; any other kind is `Corrupt`); then `bytes`: for `Net` its rule count `varint` and rules as the header's grant snapshot writes them after the `Net` kind byte, where the count may be 0 (a narrowing can keep no rule); for `Env` its record as the header writes it after the `Env` kind byte; for `Cred` its record after its kind byte; for `Exec` the profile snapshot; for `Dir` its read-only byte; for `Stdin`, `Stdout` and `Stderr` the terminal byte; for every other kind nothing |
| 6 virtual capability | grant kind `u8`, as for tag 5; home stream `u32` |
| 7 `Secret` | designation: origin kind `u8`, stream `u32`, ordinal `varint`; canonical policy text `bytes` |
| 8 `KeyShare` | media origin (below); group `u8` (`X25519` 0, `P256` 1) |
| 9 `Schedule` | media origin; profile; side `u8` (`Client` 0, `Server` 1, imported send 2, imported receive 3); stage `u8` (handshake 0, `Application` 1); send generation `u64`; receive generation `u64`; retired spaces `u8`, bit `i` for space `i`; exported `u8` (1 once `srtp` was called on it); ledger count `varint`, then per issued domain of a current send epoch its space `u8` and domain `u64`, sorted by space then domain. An SFrame sending schedule continues with the first KID `u64` and the width of the KID block in bits `u8` |
| 10 `Sealer` | media origin; profile; space `u8`; domain `u64`; `floor` `u64`; sealed `u8` 0, or 1 followed by the highest sealed counter `u64` |
| 11 `Opener` | media origin; profile; space `u8` |
| 12 `HeaderMask` | media origin; profile; space `u8`; `local` `u8` |
| 13 homed capability | grant kind `u8`, currently 2 (`Clock`); home stream `u32`; nonzero home object ordinal `varint` bounded by `u32` |
| 14 served Dir | home stream `u32`; nonzero mount ordinal `varint`; name: `u8` 0 for the mount's root, 1 followed by the nonzero server handle id `varint` of a Dir the home derived through the port before the mount crossed, or 2 followed by the stream `u32` and nonzero object ordinal `varint` that derived it through a crossed Dir (`OPEN_DIR` or `MKDTEMP`), other values `Corrupt`; access byte 0 for writable or 1 for read-only |
| 15 marker capability | grant kind `u8` (`Foreign` 11 or `Telemetry` 15); entry requirement slot index `varint` |
| 16 `Publisher` (`POSTED_PUBLISHER`) | home stream `u32`; nonzero home register ordinal `varint`; nonzero `current_version` `varint`; `flat_bytes` `varint`; owner row count `varint`, then per row 4 `varint`s |
| 17 `Reader` (`POSTED_READER`) | home stream `u32`; nonzero home register ordinal `varint`; `flat_bytes` `varint`; owner row count `varint`, then per row 4 `varint`s |

A **profile** is two bytes: the family `u8` (`Quic` 0, `Dtls13` 1, `Tls13` 2,
`QuicMultipath` 3, `dtls12` 4, SRTP 5, `quic_initial` 6, SFrame 7), then the suite `u8`, the case's
index in its declared order in `Suite13`, `Suite12`, `SrtpProfile` or `SframeSuite`, and 0 for
`quic_initial`. A space is its case index in `Space`'s declared order (`Initial` 0 to
`Rtcp` 4). The stage is 0 for Initial and handshake schedules and 1 once the application
space is installed, or for SRTP and SFrame. SFrame uses the Application space and uses its
KID as the ledger domain and the sealer's domain. Its generation advances by the number
of ratchet steps, in the imported direction. The sending block is part of the schedule
snapshot because it determines which KIDs the receiver can issue.

A **media origin** is the creating stream `u32` followed by its delivery position
`varint`, counted as verdicts count it. If there was no delivery, position zero is
followed by the primary kind 3 charge ordinal `varint`. This names a virtual Random's
`KeyShare`, a `quic_initial` schedule and other locally derived objects without a made-up
delivery. For a sealer, the primary charge is the cipher charge. The object's origin
and the names of its charges remain the same across crossings.

An arriving media object gets a new object ordinal in the receiving stream. Subsequent
media capture arguments refer to it as the ordinal `u64` followed by byte 3, disjoint
from a delivery position and the two members of a sealer pair. An agreement's share
operand uses origin kind 2 and the receiving ordinal `u64`. This applies even if the
object was constructed virtually. A refused send keeps its sending unit's name. A key object made outside a recorded unit has no origin to write and cuts the recording that encounters it.

A capability (tag 5) that arrives gets its new ordinal in the receiving unit, and its later
operations there belong to that unit, on that ordinal. If the same word arrives again, the
latest ordinal is the one used. An `Env` is read through the run's own grant wherever it is
used, so it gets an ordinal but no operation names it. A `Cred` is rebound to the receiving
unit's ordinal, so a fetch through it is written in that unit's stream. A `Net` that arrives
on replay checks its operations against the rules its snapshot holds. A narrowed `Exec`,
whose profile no snapshot holds, is a capability of virtual construction (tag 6) whose home
is the unit that narrowed it; a unit it reaches keeps that home when it sends it on. The
recording unit that takes it gets its profile from the cell that recorded the narrowing,
so its spawns and further narrowings there are checked against the narrowed profile; a
`SPAWN` through it is an issue and a delivery as through any `Exec`. A narrowing is
recomputed, not written, and tag 6 holds no profile, so replay refuses an arriving
capability of virtual construction.

Each successful `provide.clock` assigns a home object ordinal to the cell generation
it created. Capture checks that generation before the Clock crosses. The first
arrival of that home identity in a Unit assigns its next object ordinal. Later
arrivals of the same identity reuse that binding, including a return to the
home Unit. The snapshot contains neither clock values nor timer tokens. During
capture every alias uses the same cell and its registration order. A replay
binds arrivals to the receiving Unit's tape provider. Reads, sleeps, channel
deadlines and the home hand's idle query use their local stream's outcomes and
ordered wakes. An uncrossed served operation with a clock made in its own Unit
recomputes its deadline arm from the local hand's advances. A wait already
parked when an alias crosses stays registered with its original task and
follows that task's stream. The snapshot grants no
`ClockHand`, OS clock or other live provider. A value holding any other
unsupported capability of virtual construction ends the stream at that value.

**`TAKE` frames.** Kind 14 uses the pump bit for the take-point kind and clears the
task bit. The head is followed by these fields in order:

| field | width |
|---|---|
| gap | `varint` event gap, as for `WAKE` |
| count | `varint`: the take point's count |
| body | a carrier holding the arrival tag `u8` and the fields below |

| tag | arrival | fields after the tag |
|---|---|---|
| 0 | item | inbox ordinal `varint`; sender stream `u32`; per-`(sender, inbox)` FIFO `send_seq` `varint`; the item as a value |
| 1 | close | inbox ordinal `varint` |
| 2 | seal answer | connection ordinal `varint` |
| 3 | settlement | the send's `ISSUE` position `varint`; outcome `u8`: 0 `Accepted` followed by `send_seq` `varint`, 1 `Closed` and the returned item as a value, 2 `Withdrawn` and nothing |
| 4 | helper end | helper ordinal `varint`; outcome `u8`: 0 a result and the result as a value, 1 `Failed` and its causes, 2 `Cancelled` and its causes; residual `varint`, at most the grant the owner took; run grants `varint`, the bytes of the helper's run grants the owner keeps charged through its own end; survivor count `varint`, then the survivors in ascending (kind, origin kind, stream, ordinal, amount) order |
| 6 | last release | making stream `u32`; connection ordinal `varint` in that stream; retained header `u64`; unused room `u64` |
| 7 | shared release | home stream `u32`; node ordinal `varint` |
| 8 | cancel | nothing |
| 9 | refund | counted `u8`: 0 a plain refund, 1 the release of a counted charge, any other `Corrupt`; limit ordinal `varint`; amount `u64` |
| 12 | posted read | nonzero reader ordinal `varint`; home stream `u32`; nonzero home register ordinal `varint`; kind `u8` (`Read` 0, `ReadIfNewerSome` 1, `ReadIfNewerNone` 2); nonzero `version` `varint`; `blob_digest` `[u8; 32]` (omitted for `ReadIfNewerNone`); nonzero `repeat_count` `varint`; nested handle count `varint` and receiver ordinals `varint` (omitted for `ReadIfNewerNone`) |
| 13 | posted release | home stream `u32`; nonzero home register ordinal `varint` |

- **Causes** are a count `varint` of at least 1, then each cause of the chain, primary
  first: its kind `u8` in `CauseKind`'s declared order (`Overflow` 0 to `Stack` 8), its
  site `u64`, then for `Fail` its message as `bytes` and the message's `String` capacity
  as a `varint` (0 for static text, which no limit pays for; the owner's join admits a
  message of that capacity, so its replay charges what the run did), for `Capacity` its requested and
  available bytes as two `u64`s, and nothing for the others.
- A **survivor** is its kind `u8` (connection 0, `Shared` node 1, `Secret` designation 2,
  key object 3, agreement registry entry 4, `UdpSocket` pool 5, group queue 6, sealed bytes
  7, `Posted` register root 8), then for kinds 2 and 7 the designation's origin kind `u8`, then the stream `u32` that
  names it, its ordinal `varint` and its amount `u64`. The stream is the one that made the
  survivor, or its home: for kinds 0, 1, 5, 6 and 8 the stream whose object ordinal it is, for
  kinds 2 and 7 the designation's stream, and for kinds 3 and 4 the stream of the unit that
  admitted the charge. A helper passes up charges it kept from its own helpers, so that
  stream need not be the helper's. The ordinal is the object ordinal in that stream, for
  kinds 2 and 7 the designation's ordinal there, and for kinds 3 and 4 the charge's number
  among the key object and registry entry charges that unit admitted, from 0 in its own
  order. Each charge of [packet ciphers and key
  agreement](spec/tls.md#tls-8-packet-ciphers-and-key-agreement)'s table is numbered, so a
  sealer's cipher and domain ledger are two names, and a charge admitted for a construction
  later refused takes its number too. The count is taken in record and replay alike, as a
  unit's seal count is. A delivery position would not do: a key object of a virtual
  `Random`, a `quic_initial` schedule and every object derived from a schedule of one have
  no delivery, and one delivery can admit several charges. A later `last release`, `shared
  release`, `RETIRED` or refund then names one survivor, however many helper levels it
  passed through. Any other kind is `Corrupt`. The owner that keeps a kind 2, 3, 4 or 7
  survivor is its paying unit from then on, and takes its refund as above. Every designation
  narrowed from sealed bytes keeps their origin, so two narrowed designations of the same
  bytes are two kind 2 survivors with one name, each with its own amount. A kind 5 survivor
  is a socket's pool (a group's intake included) and a kind 6 survivor a group member's
  queue; the owner that keeps one records its later `RETIRED`. A survivor lists only the
  charges the owner took over at the end take: one released between the helper's end and the
  take is not a survivor.
- A settlement's position must name a `CONN_SEND` `ISSUE` of this stream that is still
  outstanding. The settlement completes it, as a `DONE` would, and its task may issue
  again. Any other position is `Corrupt`.

**Ordered frames.** Each unit orders `ISSUE`, `DONE`, immediate operations
(including the host-issued UDP close), `WAKE`, `CANCEL`, each expanded `CHOOSE`, `GRANT`, `OBSERVE`, `END`,
`WAIT`, `RETIRED`, `TAKE` and `TURN`. Each has its own logical position.
The [independent handle drops](#what-a-recording-holds) are the exception among
immediate operations. Each matches once by operation, object and part.
A `DATA` chunk continues its carrier. A `REPEAT` expands only consecutive choices.

The low nibble of the frame head is the kind. Bit `0x40` marks an input applied at
a scheduler pump. It is clear on a dispatch, an independent drop, `REPEAT` or
`DATA`. Bits outside the kind, pump and task (`0x10`) fields are invalid. For
`TAKE` and `RETIRED`, a clear pump bit denotes an in-operation fold and a set bit
denotes a scheduler pump. A `RETIRED` appends the current in-operation take-point
count as a `varint` after its pool id. A `WAKE` names the task's current arm.
After its gap and optional task id it carries a reason byte, readiness 0 or
deadline 1. A deadline wake expires the arm. An operation result uses its own frame.

**`OBSERVE` frames.** Kind 8 carries an event gap `varint`, optional task id as
for `TURN`, phase `u8` (admission 0, wait 1, issue 2, resume 3, abort 4,
delivery 5, stamped entry 6), and query `u8`. Its remaining fields are below.
The task is the operation's owner, including at a pump. A pump observation on a
pending call selects that call's indicated callback at that stream position. A callback
already entered for a recorded input consumes its observations in place. A turn
observation matches only when the task reaches the read. The pump bit identifies
whether the scheduler applied the input between turns. Each observation updates
the stream's ordered-frame gap base and consumes no program event or take point.
It opens no pending issue. For a head stamp the entry descriptor is the operation
identity.

| Query | Fields in wire order | Supplied answer |
|---|---|---|
| 0, deadline | Enclosing operation code `u8`, clock object ordinal `varint`, deadline in the clock's domain `u64`, answer `u8` | 0 passed, 1 pending on a timer, 2 pending on provider readiness. Replay never converts a host epoch or polls a host clock. |
| 1, handle reservation | Enclosing operation code `u8`, requested handle count `varint`, answer `u8` | 0 exhausted, 1 reserved. Replay gives a successful reservation private handles and uses the tape's object ordinals for their recorded operations. |
| 2, buffer alignment | Enclosing operation code `u8`, required alignment in bytes `varint`, answer `u8` | 0 unaligned, 1 aligned. The tested address stays outside the tape. |
| 3, head boot stamp (PLANNED) | Entry code descriptor as `bytes`, head boot nanoseconds `u64` | The value belongs to the participating call received by this task at this position. Only phase 6 carries query 3, and phase 6 requires query 3. |
| 4, local clock registration inside a supplied provider | Enclosing operation code `u8`, clock object ordinal `varint`, deadline `u64`, action `u8` | 0 install, 1 retire. Apply the indicated change to the task's local clock arm. An implicit removal in the ordinary local clock transition consumes no frame. |

Both clock rows use the local object number allocated at construction or arrival.
A clock registration in an opaque callback can precede its enclosing `OP`, `ISSUE` or
`DONE`. Match it against the operation being evaluated or resumed. Undefined tags,
answers or phase 6 combinations are `Corrupt`.

**`TURN` frames.** Kind 15 carries the event gap as a `varint`. A block's first
task id or a changed id sets bit `0x10` and writes the task id as a `varint`
after the gap. A repeated id takes no bytes. Bit `0x20` is the **slice bit**: the task that
ran before this selection gave up its turn at a slice end. The bit on any other kind is
`Corrupt`.

**Unit operations.** `UNIT_SPAWN`, `CONN_SEND`, `CONN_TRY_SEND` and `UNIT_CANCEL` are
operation codes 164, 165, 166 and 167 of `ISSUE`, `DONE` and `OP`, in
`hirsel_core_ids::host_op`, whose table refuses a duplicate code (162 and 163 are
`SCHEDULE_SPACE_INFO` and `SCHEDULE_SEALER_PAIR`). Their frames use the standard `ISSUE` and
`OP` encoding, task bit included. Their `Out` holds only the status, which is `OK` (0), and the
`value` `varint`: no error, written count or payload. Any other status or value is
`Corrupt`.

| code | operation | frame | object | args | `Out` value |
|---|---|---|---|---|---|
| 164 | `UNIT_SPAWN` | `OP` | 0 | `Args` over the length-prefixed descriptor `bytes`, `n` as a `u64` and `x` in canonical form | the helper's stream number |
| 165 | `CONN_SEND` | `OP`, or `ISSUE` for a send that waits (followed by `inbox_stream u32` and nonzero `conn_ordinal varint`) | client ordinal | `Args` over the item in canonical form | 0 `Accepted`, 1 `Closed`, followed by `inbox_stream u32`, nonzero `conn_ordinal varint`, and `send_seq varint` (0 when value != 0) |
| 166 | `CONN_TRY_SEND` | `OP` | client ordinal | as 165 | 0 `Accepted`, 1 `Full`, 2 `Closed`, followed by `inbox_stream u32`, nonzero `conn_ordinal varint`, and `send_seq varint` (0 when value != 0) |
| 167 | `UNIT_CANCEL` | `OP` | the helper handle's ordinal | the empty literal | 0 |

A virtual clock's `CLOCK_IDLE` follows a wait for quiescence. Its `OP` outcome
stores `written` as a presence `varint`: 0 for `None` with `value` 0, or 1 for
`Some(value)` with the next monotonic deadline. A failed operation has no deadline.

A served Dir's `PORT_NEXT` is an `ISSUE` and a `DONE`. The issue's literal arguments
are empty for a parked wait and hold byte 1 for a synchronous take whose `DONE`
immediately follows. A `DONE` at quiescence holds status `OK` and zero `value`,
`written` and total payload length. Cancellation uses `ABORTED` and the same three
zeros. A withdrawn mount uses `ERROR` tag 255, code 0 and the same three zeros.
Delivery of a call or a released notice holds status `OK`, the call id as `value`,
and `written` 1. The carrier starts with nine little-endian `u64` call words.
The operation determines the lengths of its two caller input fields. The fields
follow the words in order. Rename's separator and uninitialized spare room are
absent. The carrier stores a total length `varint`, the first `bytes` chunk, and any
`DATA` continuations. The first chunk holds all nine words whenever a call is present.

Replay keeps the words and input bytes in a private held call. `CALL_WORD` reads
the words without a frame. A payload read, fill, reply or drop checks an `OBSERVE`
at its operation point, phase `Issue`. Observation kind 5 holds the mount's home
object ordinal and call id as varints, then an action byte (payload 0, fill 1,
reply 2, drop 3), `Args`, and a result. The arguments cover the payload field,
maximum and spare room, the fill input and port match, or the reply tag, six
words and port match. A drop uses empty arguments. Result 0 means settled.
Result 1 is success and carries one varint, nonzero only for the fill byte count.
Result 2 is a Capacity refusal and carries the requested and available room as
varints. Result 3 means the reply failed the server. An observation of settlement
invalidates the call's input fields and keeps its operation words until reply or
drop consumes the call.

An explicit close of a recorded served File uses `CLOSE` with literal byte
`0x70`. It stays in the sequential stream and may park. Dropping a served File
or Entries issues `RELEASE`. The mount's stream delivers its Released notice
through `PORT_NEXT` in port order.

Any Dir of a mount crosses, the root or a derived one. When the mount first
crosses, its home binds the root, then each live File, listing and derived Dir
of the port in server handle id order, each to the next object ordinal of its
stream. A Dir a Unit derives through a crossed Dir is named by that Unit's
stream and the new object's ordinal, and binds to that object, so it returns
to that Unit like any bound Dir. A Dir that arrives at its own home stream
unbound is `Layout`.

**`END`.** The root stream's `END` uses kind 10, the gap `varint`, the status `u8` 0,
the kind `u8` (`Returned` 0, `Failed` 1, `Cancelled` 2, `Deadlock` 3), the root outcome in
argument encoding, and the charge `varint`: the bytes the root unit's limit holds when it
ends (0 for `Deadlock`). A helper stream's `END` (any stream number
other than 0) uses kind 10, the gap `varint`, the status `u8` 0, the kind `u8`
(`Returned` 0, `Failed` 1, `Cancelled` 2, `Deadlock` 3), then a carrier holding, for
`Returned`, the result in canonical form (the owner's helper-end take holds it as a
value, with the owner's ordinals); for `Failed` and `Cancelled`, the causes; for `Deadlock`,
the event count `varint`; and after it, in the same carrier, the residual `varint` and the
charge `varint`: the bytes the helper's limit holds when it ends, before its owner takes
its survivors over (0 for `Deadlock`). Replay compares the whole `END` of both root and
helper streams, so a unit replay
that releases a charge the recording did not, or misses one it did, ends
`Diverged(Outcome)` there. In either kind of stream, the block that holds the frame
completing the `END`, the `END` itself or its last `DATA` frame, is flagged `END` and holds
no frame after it.

**The index.** Blocks of different streams interleave in the file in whatever order the
writer took them. A replay indexes the file in one sequential pass at open and then reads
each stream from its own blocks. Discovery never resynchronises. The reader numbers blocks
`B` = 0, 1, 2, … in file order, across all streams; `B` is the number in
`replay: Damaged at block B`: B counts the complete blocks before the faulty one, so a
trailing partial block is numbered by the complete blocks before it. Block 0 must be stream
0's header block, with flags 0; anything else there is `Damaged` at 0. Each later block is
read whole and its head and check verified; then:

- a block of `BLOB_STREAM` (`u32::MAX`) appends to the content-addressed blob index (`BlobStart`/`BlobChunk`);
- a block whose stream number is not yet indexed and whose sequence number is 0 opens a new
  stream, with a helper stream header and flags 0, or a single-block `OPAQUE`/`PRUNED` tombstone;
- a block of an indexed stream that has not ended, with that stream's next sequence number,
  continues that stream;
- anything else is `Damaged` at `B`. By name:
  - a failed check, a length over 1 MiB, a bad magic, a flags byte other than 0, `END`
    alone, `TRUNCATED` alone, or `OPAQUE`/`PRUNED` on a non-root stream block 0, or a `TRUNCATED` block with a non-empty payload;
  - a repeated sequence number: a block of an indexed stream whose number that stream already
    holds, a second header for one stream number included, stream 0's among them;
  - reordered blocks: when two blocks of one stream are swapped, the first of them in file
    order skips its stream's next number, so it is `Damaged` as a sequence gap, at its own B;
  - a sequence gap: a number above the stream's next;
  - a block of a stream that already ended, with `END` or `TRUNCATED`;
  - a helper stream's block before its header: the first block of a stream number not yet
    indexed whose sequence number is not 0;
  - a helper stream header block whose payload is shorter than the parent and spawn
    index (12 bytes). A fault in its entry carrier is `Corrupt` at 0 in that stream;
  - a helper stream header whose parent is its own stream number, or whose parent and spawn
    index equal those of a stream already indexed: the two would get one unit name.

So a stream may begin anywhere in the file before the root's `END` block, and the reader
tells a new stream from trailing bytes by these tests alone, never by position. A parent
may be indexed later than its child. A parent chain that returns to a stream already on
it is `Damaged`, at the `B` of the header of the lowest-numbered stream of the cycle, when
the pass finds no other `Damaged`; with several cycles, the least such `B`. A chain that ends at an absent stream is an orphan,
not damage.

The writer writes the block flagged `END` of stream 0 last, after every other stream's
blocks, so a partial block can follow every `END` only in a damaged file.

At the end of the file, a trailing partial block is `Truncated` for each stream without
`END` when stream 0 has no `END`. Any block or byte after stream 0's `END` block, a partial
block included, is `Damaged` at its block number. A `Damaged` index writes
its one file line and exits 1, whatever the stream verdicts. A `TRUNCATED` block, with an
empty payload, ends its own stream `Truncated` and no other. Each stream is decoded with its
own state: its previous task, its outstanding issues and its open carrier.

`tape inspect` prints the header, then each stream under its unit name, ordered by
spawn-index path, compared numerically.

**Wire example.** At its initial scheduler pump the root stream has a plain refund of
48 bytes to limit ordinal 0, with gap and count zero. Its `TURN` witnesses the
root task's first dispatch. The root returns exit status 0. The tape id is the bytes `00` to `0f`. The header has an
empty identity, a zero revision, charge policy 0, limit 65536, bound 0, the FIFO chooser,
an empty `arg` and no grants. A recorder writes the run's launch metadata in `arg`; the
example leaves it empty to stay short. Checks are xxh3-64 with seed 0, written little-endian.

Block 0 (stream 0, seq 0, flags 0, 75-byte payload), 103 bytes:

```text
00                         flags
48 54 42                   magic "HTB"
00 00 00 00                stream 0
00 00 00 00 00 00 00 00    seq 0
4b 00 00 00                len 75
23 00                      format version
01                         kind Run
00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f   tape id
00                         identity: empty bytes
00 × 32                    revision
00 00 00 00                charge policy 0
00 00 01 00 00 00 00 00    limit 65536
00 00 00 00 00 00 00 00    bound 0
00                         chooser FIFO
00                         arg: empty bytes
00                         grants: empty bytes
ac 18 f5 b8 f6 3c 1b c9    check
```

Block 1 (stream 0, seq 1, flags `END`, 29-byte payload), 57 bytes:

```text
02                         flags END
48 54 42                   magic "HTB"
00 00 00 00                stream 0
01 00 00 00 00 00 00 00    seq 1
1d 00 00 00                len 29
4e                         TAKE (kind 14, pump bit set)
00                         gap 0
00                         count 0
0b                         body carrier: total length 11
0b                         first chunk: 11 bytes
09                           arrival tag 9: refund
00                           plain
00                           limit ordinal 0
30 00 00 00 00 00 00 00      amount 48
1f 00 00                   TURN, gap 0, explicit task 0
0a                         END (kind 10)
00                         gap 0
00                         status complete
00                         kind Returned
04 00 00 00 00             outcome: literal args, 4 bytes, exit status 0 as u32
00                         charge 0
85 94 a8 3f e2 16 57 95    check
```

### Prior art

| system | what it does for many actors | taken? |
|---|---|---|
| rr and its chaos scheduler | Each trace frame names a thread and a global trace time. Chaos mode varies priorities during capture. [TraceFrame.h](https://github.com/rr-debugger/rr/blob/master/src/TraceFrame.h), [Scheduler.cc](https://github.com/rr-debugger/rr/blob/master/src/Scheduler.cc) | **ADAPTED.** The stream names the dispatched task. Each unit has its own dispatch order. |
| Mozilla Chaos Mode | Gecko perturbs thread dispatch, task execution, timers and network scheduling. [ChaosMode.h](https://github.com/mozilla/gecko-dev/blob/master/mfbt/ChaosMode.h) | **NOT TAKEN** as a replay mechanism. Perturbation can exercise either arrival order without identifying which one occurred. |
| FoundationDB simulation | The simulated network advances its clock, processes timers and drains a common ready queue. [sim2.cpp](https://github.com/apple/foundationdb/blob/main/fdbrpc/sim2.cpp) | **ADAPTED.** The point where a task becomes ready matters across simulated processes. A live provider supplies outcomes a simulator could generate. |
| Shuttle | Its replay scheduler reads the next task from the recorded schedule and checks it against the runnable set. [replay.rs](https://github.com/awslabs/shuttle/blob/main/shuttle-schedulers/src/replay.rs) | **ADAPTED.** Check selection against the shared queue. Hirsel must also reproduce how each waiter got there. |
| loom | One execution branches over the state of its threads and tracks accesses to shared objects. [execution.rs](https://github.com/tokio-rs/loom/blob/master/src/rt/execution.rs) | **ADAPTED.** The shared scheduler determines the scope of a choice. Searching alternative interleavings belongs to model checking. |
| [TigerBeetle VOPR](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/internals/vopr.md) | Records nothing. The whole cluster, replicas and network alike, is a deterministic function of one seed, and the network is a simulator drawing loss, replay and partitions from that seed's PRNG | **NOT TAKEN** for recordings: a live Hirsel run's inputs come from the host, so they cannot be regenerated from a seed. It stays the model for `hirsel test --sim`, which already plays that part. Win noted: replaying a single actor needs only its own inputs, which is what per-unit streams give. |
| Antithesis | A deterministic hypervisor controls the whole environment around ordinary software. [Deterministic simulation testing](https://antithesis.com/docs/resources/deterministic_simulation_testing/) | **NOT TAKEN** for a unit capture. The tape supplies the inputs crossing that unit's boundary so a helper can replay alone. |
| [Goose](https://github.com/aardappel/goose/blob/master/README.md#threads-with-no-shared-memory) | Threads share no mutable memory and meet only through typed queues of flat values; it has no record or replay | **ADOPTED** as confirmation of the input model: when actors meet only through queues, each actor's queue takes are its whole outside input, and that is the `TAKE` frame. |

### Unit-recording verification properties

Each verification property runs in an existing harness: the tape tests (`crates/hirsel-core-rt/src/tape/tests.rs`)
for frames, the unit ledger trace (`crates/hirsel-core-rt/src/units_ledger_law.rs`) for
take order, and `hirsel test --replay` for whole programs.

| property | bug caught | verification setup |
|---|---|---|
| **Stream framing and corruption** | a stream number outside the block check, a `TAKE` that decodes to another arrival, or an earlier-format tape admitted | Hand-built byte strings verify that changing a block's stream number fails its check, each `TAKE` body decodes to its expected arrival, earlier-format tapes are refused at open, structural errors (sequence gaps, duplicate headers, repeated or swapped blocks, post-`END` blocks, missing helper headers, duplicate `(parent, spawn index)`, parent cycles, flipped bytes, trailing bytes) report `Damaged` at the exact block, and invalid tags or payloads report `Corrupt`. |
| **Per-unit standalone replay** | a helper's input missing from its stream (an unrecorded take path, or an entry stored only as a digest) | A program whose root spawns two helpers exchanging items over connections (with host randomness and crossed virtual capabilities) is recorded and each unit is replayed alone with `--unit` and every other helper stream removed. Each replay ends `Sealed` with zero host provider calls and matching outputs. |
| **Exact take positions** | a take applied at another point in the unit's order than recorded | Scripted delivery positions verify that recorded `TAKE` gaps, point kinds (in-operation vs scheduler pump), and counts match hand-counted positions across `try_receive`, parked `receive`, `release_take`, `Shared` snapshots, and `shared release` takes on both Cranelift and LLVM. |
| **Cross-stream agreement** | a recorder writing a sent item differently from what the receiver took, or a helper entry unlike its spawn | A test reader pairs every `CONN_SEND` with the `TAKE` it reached and every `UNIT_SPAWN` with its child's entry, checking that canonical arguments, `Shared` snapshots, survivor lists, settlements, and crossed capabilities (including granted and narrowed `Net` and `Env`, and `Cred`) agree across streams, and that a `Cred` moved into a helper is fetched there on the helper's own ordinal. |
| **Worker-count independence** | a replay depending on scheduling across units | Building the program with `build.workers=1` and with `build.workers=8`, recording with each build and replaying each tape with both builds yields `Sealed` with identical outputs. The two builds have one identity. |
| **Per-helper divergence reporting** | a divergence stopping other units, going unreported, or printing in timing-dependent order | Replaying with edited helper code verifies that each diverged helper reports `Diverged(Arg)` or `Diverged(Take)` at its exact position in deterministic unit-name order while other streams still finish `Sealed`, and a missing helper stream reports `Truncated at 0 in UNIT`. |
| **Zero overhead on observations** | unit recording adding a charge, step, poll, or event | Running a multi-unit program across an uninstrumented build, a recording build with recording off, and a recording build with recording on produces identical outputs, `Capacity` refusals, step counts per unit, and provider call logs. |

## Format

A recording file is a **tape** owned by `crates/hirsel-tape-format`. The current tape layout
includes per-stream blocks, terminal flags on stream grants, SCRAM frames
([SCRAM-SHA-256](spec/tls.md#tls-6-scram-sha-256)), canonical `Secret` grant policies
([secrets](spec/tls.md#tls-5-secrets)), `SEND_SECRET` designation lists, `Cred` grant and
fetch frames ([credential grants](spec/tls.md#tls-7-credential-grants)), and the 32-byte
build digest at the end of launch metadata. The launch metadata starts with a flags byte:
1 describe, 2 managed, 4 wake, 8 explicit `n_place`, 16 witness, 32 caller birth. With the
other bits clear, the low three bits are 0, 1, 2, 4 or 6; 16 requires 4 and 32 requires 2.
A managed launch then holds the length-prefixed `Metadata::serving_fields()` bytes, the
only place its digest, target, `n_place`, idle time and witness appear; replay decodes
them with `Metadata::from_serving_fields` and requires the wake, explicit and witness bits
to match them. An unmanaged launch holds the digest, target, `n_place` and, when flagged,
the idle time and witness version. Bit 32 adds the 41-byte calling PlaceKey, checked with
`exchange::valid_birth`. Immediately before the digest, a little-endian
`u64` records the effective contained Wasm stack allowance in bytes. Root and helper replays
use this value when they create their engine. A replay refuses tapes written by earlier
formats. The format is not part of the language and a replay reads only tapes its own build
admits; its pinned executable reads that layout, and the host uses the checked block-zero
prefix through the launch arguments to find and verify the pin.

- The header holds no Map hash key. Every run, a replay included, draws its own key from
  host entropy at entry, and no observable depends on it
  ([maps](spec/semantics.md#sem-5-maps), [the replay point](spec/capabilities.md#cap-8-the-replay-point)),
  so a replay supplies nothing for it and compares nothing with it.
- The header has no mode byte. Its grant snapshot stores the run's root Net rules in order
  and with duplicates; each address rule occupies 23 bytes, preceded by the byte 9 when
  its reach is `Public` ([public-only connects](spec/net.md#net-18-public-only-connects)).
  A run without a root Net writes no `Net` kind byte, so a count of 0 after that byte is
  `Corrupt`. An isolated launch (prepare, install or a Store operation) grants a Net with no
  rule; a recording refuses that launch before it opens the tape.
- The `Tls` rule record holds the direction byte 2; the trust byte, followed by 32 bytes of
  roots digest when the trust is `Roots`; the port interval; and a `u16` count of patterns,
  each a length byte followed by its bytes. A `TlsClient` rule
  ([TLS-9](spec/tls.md#tls-9-server-handshake)) is the same record with the direction
  byte 8; its trust byte is always 1 (`Roots`).
- A `Secret` grant record holds the parameter name, the source label and the canonical
  policy text ([secrets](spec/tls.md#tls-5-secrets)), all length-prefixed.
- A `Cred` grant record, after the `Secret` grant records, holds the parameter name, the
  source text and the canonical policy text
  ([credential grants](spec/tls.md#tls-7-credential-grants)), all length-prefixed. A fetch's issue holds
  the spare capacities of `key_id` and `token` and its deadline. A successful delivery holds its own tape position as `value` (the designation
  the key gets) and, as the payload, the key id and the session token, each
  length-prefixed, then the expiry as a little-endian `u64`. The key is never in a frame.
- Buffered issue arguments start with tag 18 and two varint spare capacities. The
  second is zero for single-buffer operations. The remaining operands follow in the
  usual literal or digest encoding.
- An unordered handle drop is an immediate `OP` with task zero. Its frame keeps its
  position for diagnostics and frame references. The host-issued `UdpSocket` close
  carries the literal argument byte `03` and the issuing task.
- The `GRANT` frame of a `Stdin`, `Stdout` or `Stderr` grant holds its terminal byte.
- The `GRANT` frame of a `Dir` grant holds its read-only byte: 0 for writable, 1 for
  read-only.
- The `GRANT` frame of an `Args` grant holds the argument vector as `bytes`. Every other
  kind's frame holds nothing after its kind, and a kind no tape grants (`Foreign`,
  `Compiler`, `Loader`, `Telemetry`, `TelemetrySource`) is `Corrupt`.
- The `GRANT` frame of a `Places`, `Hub` or `ChildCall` grant (a call slot) holds the exact
  canonical `launcher.Binding` the provider verified at start: `kind`, `slot`, `param`,
  `values`, `policy` and `hub`, in the platform's value codec. It is a carrier like the
  `Exec` snapshot: the total length, the first chunk, then `DATA` frames. A binding that
  does not decode, carries trailing bytes, or names a kind other than the frame's is
  `Corrupt`. Replay rebuilds the designation from it and the entry's compiled
  requirement flags (`called_places`, `manager_places`, `bound_hub`, `bound_child_call`).
  A call slot never crosses a unit, so a unit snapshot that carries one, or a `Seed`, is
  `Corrupt`.
- A `Seed` grant's frame holds nothing. Its three parts (seed bytes, application key,
  PlaceKey text) reach the guest only through `SEED_READ` deliveries, whose payload is the
  part's bytes. Like a `CRED_FETCH` answer, the payload is protected input.
- `PLACES_CALL`, `HUB_CALL` and `CHILD_CALL` are ordinary per-call issues and deliveries,
  with the grant as object and the call's `exchange::Message::Issue` tail (`slot`,
  `timeout_ms`, target and argument, never `exchange_id`) as canonical arguments. The
  delivery's `value` is 0 and its payload is the answer: `00` followed by the reply, or one
  status byte, exactly as `exchange::valid_reply` admits it, and replay checks it with that
  function. `PLACE_LINK_OPEN`
  answers `00` followed by the link ordinal and stamped peer, or one refusal byte;
  `PLACE_LINK_SEND` answers one status byte and its arguments are the frame's digest;
  `PLACE_LINK_RECV` answers `00` followed by the full frame. A failed delivery carries no
  payload. Answers longer than one chunk continue in `DATA` frames.
- Recording and replay of call-slot and `Seed` grants are unavailable until their
  providers record through the tape; until then a recording run that requires one stops
  before `main`.
- The `GRANT` frame of an `Exec` grant holds the total profile snapshot length, then its
  first payload chunk. `DATA` frames carry the remaining bytes.
- An `Env` grant record holds the pattern list and the sorted name and value pairs. Values
  retain their OS bytes, including when they are not UTF-8.
- REPEAT stores periodic CHOOSE frames, and a replay expands them to their original
  positions. `tape inspect` prints REPEAT once, at the position of the first CHOOSE it
  represents.

## Testing with recordings

A test written in Hirsel makes ordinary assertions and never starts a replay. `hirsel test
app --set tests.root_limit=N --replay` adds the replay check to each selected test: the runner runs the
test live in the recording build with recording on and requires its assertions to pass, then
replays that recording and requires `Sealed`. A test fails on a failed assertion, a verdict
other than `Sealed`, or a truncated recording. `--expect-verdict VERDICT` makes a selected
test pass only when its replay ends with that verdict.

`--replay --tape TAPE` replays an existing tape of the selected test, such as one
`hirsel test --debug` kept ([test debugging](spec/cli.md#test-debugging)), and records
nothing. The row passes when the replay ends `Sealed`: the run reached the recorded
outcome, so a kept failure that replays `Sealed` has reproduced. `--tape` requires `--replay`, and `--seed S` names the seed of
the run the tape recorded; otherwise `--replay` refuses `--sim` and `--seed`.

A test that wants a fake clock, a scripted directory or a failing service does not use a
recording. It runs against a controlled provider that the run's configuration chooses
([provider operations](spec/capabilities.md#cap-5-provider-operations)).

## Laws

| property | bug caught | verification setup |
|---|---|---|
| **Recording changes nothing** | recording machinery that adds a charge, a step, a poll or a second read, or leaks into a build without recording | For a corpus of small programs with scripted providers and ordered senders, run the build without recording, the recording build with recording off and the same build with recording on, on both engines. Their outputs, outcomes, cause sites and chains, `Capacity` refusals, step counts and provider call logs are equal. |
| **Divergence ends replay at its position** | a replay that continues past a mismatch, or reports it to the program | Record a run, then replay it with the program edited to keep a dropped handle open, omit its last send, send different bytes, or read into a buffer too small for a recorded delivery. Each replay ends `Diverged` at the exact frame position, exits 1, and records zero provider calls. Replays that move an independent unordered drop or read into a larger buffer still end `Sealed`. |
| **FIFO completion and silent checkpoint** | a completion crosses a silent dispatch | Start with A ready and B waiting on a request. A checkpoints before sending its label. B sends on completion. Both labels fit in one local channel. Admit B's `DONE` before A's checkpoint dispatch in one capture and at the following pump in the other. Offline replay must receive B,A and A,B respectively and seal both streams. |
| **FIFO dispatch witness** | a silent turn disappears or replay skips a ready head | Check the first root dispatch and each selected id. Have A drop an independent handle and requeue without an event before B's clock operation. Move the drop to A's resumption and require `Sealed`. A `TURN` naming a runnable task behind the FIFO head gives `Diverged(Schedule)`. |
| **Competing admissions** | readiness order changes the channel winner | With both local senders waiting, admit their completions in one pump in each order. Both try to send into one free slot. Check the corresponding winner and `Full` on replay. Put a deadline wake on either side of a competing send and check the queue result in each replay. |
| **Supervisor cancellation and refund** | cancellation wakes a provider twice or a refund reaches the wrong reservation | Capture from the supervisor's entry. Cancel its child's provider wait and check one effective cancellation with no readiness wake. Refund the parent's block while the child is live. Require the child's available bytes and failed allocation to match on replay. |
| **Credit at a capacity check** | a credit moves between folds at the same event gap | Visit two folds with one capacity check between them. Record a refund or pool retirement at the first fold and then at the second in a separate capture. With only that credit sufficient, require success in the first replay and the recorded `Capacity` in the second. |
| **Standalone helper** | replay needs a parent or reuses the creator's name after exit | Replay a helper from its entry alone at a different worker count. Require its first root `TURN`, its own result and `Sealed`. In its owner's stream check the release of the helper's surviving object after its exit. |
| **Served-call deadline** | replay queues an expired call or loses a notification | On uncrossed served Net and Exec, expire before publication, then in another capture expire after publication. Require timeout without a call id or server wake in the first case and timeout with the recorded publication and wake in the second. Cover a pending call through resume and a local clock arm visible to `clock.idle`. Replay without a host clock. |
| **Callback seal designation** | a seal at a pump aliases the root's first seal | Seal once in the root task, then seal inside a provider callback for that root with no guest task running. Check that the second designation names the root stream and its next seal number. Use both designations in recorded operations and require offline replay to seal. |
| **Pre-provider decisions** | replay consults the live handle counter or spends a refused import | Replay exhausted and reserved served UDP creation in a helper alone. Check provider entry only on reservation. Race two eligible import aliases. Replay each unit alone and check the winner's schedule and the loser's retained holder. Compare with a consumed registry `Spent` for a duplicate SFrame send key. |
| **Replay verdict precedence** | position and receiver failures compete | Pass a `TAKE` count with the wrong receiver, then reach the count with that receiver. Require `Diverged(Schedule)` and `Diverged(Take)` respectively at the frame. Check an invalid tag for `Corrupt`, a missing continuation for `Truncated`, and the first mismatching observation phase, kind, query, object or arguments. |
| **Ordinary serving cost** | recording work leaks into the ordinary build | Compare retired instructions in the ordinary build on either side of the format change for the same serving entry, dispatch, readiness probes, drains and served issue. Each path must incur zero additional recording work. |
| **Serving image admission** | the launcher starts a recording image without a tape | In `supervision_laws`, request a fresh `Serving` start of a recording assembly without capture. Require refusal before child launch, naming the assembly and stating that a recording image serves only while recording. The targeted-capture host law exercises the operator verb, compares both assembly recipes and the ordinary image before and after the handoff, checks the decrypted tape for the Secret, and replays the returned ciphertext on the pinned image. |
| **The debugger replays what replay replays** (PLANNED) | the tape host answers an operation differently from the native replayer, so a session shows a run that did not happen | Add the evaluator as a replayer to the "Recording changes nothing" corpus and to the edited-program cases of "Divergence ends replay at its position". The oracle is the native replayer on the recording build: for a run in which neither engine refuses an admission or an activation and no step bound stops a task, the verdict and position are equal. For a run near its limit where only the evaluator refuses an admission, for one where both refuse with different `Capacity` values, and for one stopped by a step bound, the session's exactness bound is the moment of that failure and never later. |
| **Any path to a moment is the same state** (PLANNED) | a checkpoint clone aliases or drops a page, a cursor or a task; a reverse step lands on the wrong hit; an expression changes state or consumes a frame | One property over random navigation sequences on the same corpus, comparing state digests against a straight replay from the unit's entry. Reverse moves are checked against the forward list of stops, last-write against a brute-force write log, and each expression against the digest and position before it. |
| **A slice end replays on another build** | an engine adds, drops or moves a step, so a slice ends or a bound stops elsewhere than on the recording build; or a replay takes a `TURN` after a park where the run ended a slice | In the tape replay harness, one fixture under step bounds: tasks that pass slice ends with writes between them, a task stopped by its bound, refused nested reservations with a write at each, and children sharing an account. Record it on Cranelift, on LLVM and on optimised LLVM: the three record equal frames and print the same, and each tape is `Sealed` on the other engine. In the shared-turns case, clear the slice bit of one `TURN`: `Diverged(Schedule)`. In the helper-residual case, both engines record the same grant and residual. The capture build and the evaluator join as replayers when they exist (PLANNED). |
| **A hand-off is invisible** (PLANNED) | a native exporter drops or mistranslates state, or counts a step the recording build did not | "Start from the capture build's image at a random eligible `TURN`" is one more move in the navigation property. The oracle is evaluator replay from the unit's entry: equal images at the `TURN`, then the same verdict, position and later digests. One parity case walks every type and task object kind, enumerated from their definitions, through both image writers. |
| **Nothing reaches serving** (PLANNED) | the debug map changes the code revision or an image, or capture code links into an ordinary or a recording build | Build one fixture before and after the change in one run. The ordinary image and the recording image are byte-equal across the two and the code revisions of the ordinary, recording and capture builds are equal. "Ordinary serving cost" does not move. |
| **No secret, no plaintext in a session** (PLANNED) | a secret's bytes reach debugger output, or a sealed tape leaves a readable cache | "Secrets never reach a recording", extended to the piped JSON output, a DAP transcript and the cache directory of a session on a sealed tape. |
| **Head boot stamp** (PLANNED) | a Store retry resamples time or replay uses the caller's clock | In the participating Runner entry harness force a Store retry. Check one head read and one stamp frame for the call, identical values in both executions of the body, and a fresh stamp for the next call. Replay with no host clock. |
| **Complete Place transfer replay** | a later schedule divergence escapes a prefix replay | In the tape replay harness, freshly record the `keynote2` Place workload through account setup, concurrent transfers, balance verification and shutdown. Replay the whole recording and require `Sealed` at its natural end. |
| **Replay is offline** | replay reaching the host or needing keys | Record an HTTPS GET against a loopback server. Replay it with a refuse-all inner provider, the server stopped, and the roots file removed. The response bytes, the protocol and the peer digest equal the recorded run's, and the inner provider records zero calls. |
| **Replay without the secret** | replay reading the secret's source | Replay a recorded run that sent a `Secret` ([TLS verification](spec/tls.md#laws)) with the environment variable unset. The run starts, its outputs match byte for byte, and the inner provider records zero calls. |
| **Secrets never reach a recording** | a secret's bytes appearing in a frame or digest | Search a recording of a `Secret`-sending run for the secret value, its base64 encoding, and its raw bytes: there are no hits. |
