# Embedding verification

[EMB-1 through EMB-9](../../../docs/spec/embed.md) define the embedding contract.

## Simulator and macOS oracles

The [Mac workflow](../../../.github/workflows/mac-ci.yml) generates a Swift package,
archives, headers and the symbol reference fixture. These are the qualification criteria.

1. **Check the XCFramework against Apple's tools.** Run `xcodebuild -create-xcframework`
   over the same three archives and headers. Compare its `Info.plist` with the driver's,
   field by field: for each library, `LibraryIdentifier`, `LibraryPath`, `HeadersPath`,
   `SupportedArchitectures`, `SupportedPlatform` and `SupportedPlatformVariant`. Apple's
   tool is the independent oracle for the driver's assembly. Read the archive architecture
   with `lipo`, the export member's build record with `vtool` and `otool`, and compare the
   C ABI headers across the slices.
2. **Check the symbol lists and two-library Swift link.** Probe 12 uses `nm --no-llvm-bc -gU` to require
   the eight EMB-4 operations and their product anchor as the complete unprefixed public
   inventory, read from the Mach-O symbol tables that ld links: Rust's compiler_builtins
   members also embed LLVM bitcode newer than Xcode's reader. It also rejects obsolete ABI
   symbols and callback thunks. Link the EMB-6 symbol reference
   fixture against the iOS SDK for the device and the simulator. Also compile two generated
   Swift packages with equal binding projections in release mode (`-O`) and link both
   against both lazy archives in both link orders (`A, B` and `B, A`), asserting a
   duplicate `hirsel_embed_v3_*` link error in both orders (EMB-1, EMB-5).
3. **Prepare a simulator.** Run `xcrun simctl list runtimes`, pin the simulator runtime it
   found (never a version written blind), and create a disposable simulator. Add the TLS
   test CA to that simulator's trust store (`xcrun simctl keychain <udid> add-root-cert`).
4. **Run the test.** Build a minimal SwiftUI host with an XCTest target that depends on the
   **generated package as SwiftPM resolves it**. Run it with `xcodebuild test` on the
   simulator and on macOS with ASan and TSan in separate builds. The test checks:
   - the start path, including the anchor and the projection fingerprint: the SHA-256 of
     the shipped `projection.json` equals the generated `manifest_fp` and the projection
     the linked library's `hirsel_embed_v3_manifest` gives;
   - a Hirsel call's decoded result, a call of each entry kind, and a subscription with
     two changes;
   - a room with a state, a mixed-Part message-then-leave, a first-`Full` Part, and a
     leave, matching `crates/hirsel-sdk/client/room.ts` / `the SDK specification`;
   - host close and the Frame Pipe cases named in the table below;
   - the EMB-7 TLS rows:
     - **on every executing host (simulator, macOS and signed device):** a `Trust.System`
       handshake to a public HTTPS host succeeds and an unanchored test CA gives
       `UnknownIssuer`; under `Trust.Roots` matching the test CA, the leaf succeeds and a
       wrong name, expired leaf and not-yet-valid leaf give their named variants; a `Roots`
       grant with another digest is `Denied`;
     - **on hosts deliberately provisioned with the private test CA** (the disposable
       simulator above, and macOS only when the CI job explicitly provisions trust for that
       test CA): the test CA's leaf also succeeds under `Trust.System` and gives
       `NameMismatch`, `Expired` and `NotYetValid` against it;
   - a stop and a second start, after which the old session handle returns
     `HIRSEL_STOPPED` and a new call succeeds;
   - the `Welcome.target` each slice reports.

   The same XCTest runs on the macOS slice without a simulator (with the private-CA-under-
   `Trust.System` assertion scoped to whether the macOS host provisioned that CA).

## Frame Pipe probes

| Probe | Required result | Case |
|---|---|---|
| 1. Wait/register | A frame staged between the empty receive and wait wakes it immediately. The host forces the gap in each of 1,000 sessions. | `testPipe01StagedBeforeWaitRegistersWakesAtOnce` |
| 2. Stop with parked waiters | Stop drains promptly and all parked waiters return ended or stopped. | `testPipe02StopWithParkedWaiters` |
| 3. Hangup against receive | An admitted receive copies a whole frame or the hangup record. A receive after revocation returns STOPPED without touching its output. | `testPipe03HangupAgainstReceive` |
| 4. Undersized receive | A short copy leaves the output and the queued bytes intact. An exact retry consumes the frame once. | `testPipe04UndersizedReceiveRetainsHead` |
| 5. Stale handles | After restart every operation through the old generation or its session returns stopped. The new generation serves requests. | `testPipe05StaleHandlesAfterRestart` |
| 6. Backpressure | A paused Place forces AGAIN within the declared charge. Releasing the Place makes send ready. | Pending |
| 7. Slow host | With a staged frame and 16 KiB of small frames behind it, reads pause, the Place sees backpressure and accounting stays bounded. | Pending |
| 8. Close causes | Peer Close 1008, 1012 and 1013 beat EOF. Dial refusal, Place failure and decoder error each preserve their cause and code. | `testPipe08CloseCausesKeepPeerCode` covers connect refusal (4403) and a malformed Hello (protocol Close). Place-initiated 1012/1013, Place failure and decoder error are pending fixture controls. |
| 9. Terminal progress | Hangup and stop deliver end readiness while the receive slot is full. | `testPipe09TerminalProgressAtCapacity` |
| 10. Suspension | Suspend the process with a staged frame and parked waiter, then verify delivery and monotonic timeout behavior after resume. | `testPipe10SuspendedHostKeepsFrameAndCountsTimeout`: `test.py` stops the host for 6 s across a 3 s wait, which must return TIMEOUT within 1 s of resume with the frame still staged. Runs on macOS and the simulator; a signed device is not run. |
| 11. Buffer lifetime | Caller-owned bytes remain readable after hangup and stop. | `testPipe11CopiedBufferOutlivesHangupAndStop` |
| 12. Symbol inventory | Each archive has exactly the public v2 operations and anchor verified above. | `link.py` |
| 13. Swift transport | Idle receives leave Swift cooperative workers available. Cancelling an awaiting task releases its reader. | `testPipe13IdleReadersReleaseOnCancellation` |

The workflow publishes the Apple tool output, host OS and SDK builds, and
XCTest results with counts and names in `ios-simulator-gate-test-results`.

| Target | Qualification |
|---|---|
| macOS arm64 ASan and TSan | Awaiting the Frame Pipe qualification run |
| iOS arm64 simulator | Awaiting the Frame Pipe qualification run |
| iOS arm64 signed device | not run: no named signed device |

## Signed device qualification criteria

**First law: confinement.** The test runs inside the signed app's own writable container,
so the OS sandbox cannot be what refuses:

1. The test creates `root/` and a sibling `outside/` in the same container, with a file in
   each. It first proves that the host itself can read and write `outside/` directly.
2. It grants `root/` as a `Dir`. Through the grant, a file inside `root/` opens.
3. A relative symlink inside `root/` that points inside `root/` is followed, where the
   operation follows links.
4. Through the grant, three legal relative names (passing Hirsel's public path check) whose
   symlink targets lead outside `root/` are refused with `Denied`, with the confined open
   reaching the kernel (`O_RESOLVE_BENEATH`) each time:
   - a legal relative name whose symlink inside `root/` has a relative `..` target pointing
     to `outside/`'s file;
   - a legal relative name traversing a symlink directory inside `root/` whose relative
     `..` target points to `outside/`;
   - a legal relative name whose symlink inside `root/` has an absolute target pointing to
     `outside/`'s file.

   On the kernel path, `ENOTCAPABLE` maps to `EXDEV` and then to `Denied`
   (`crates/hirsel-rt-host/src/host/darwin/path.rs`).
5. `outside/`'s file is unchanged afterwards.

The three public-boundary `Denied` assertions of the macOS law (a literal `..` parent
component, an absolute path, and a symlink escape) are kept as well; the language boundary
continues to reject literal `..` and absolute paths before any syscall, while the three
symlink cases above prove kernel `O_RESOLVE_BENEATH` enforcement on legal relative names.
A blanket symlink refusal, a sandbox `EACCES` or a lexical refusal does not pass the
kernel law.

A device that behaves otherwise stops the iOS track. The floor's premise (kernel
enforcement of `O_RESOLVE_BENEATH`) is then false, and the confinement design is reopened.
No userspace walk is built.

**Then** the same simulator test runs on device (using the unprovisioned-host TLS suite
above: public HTTPS `Trust.System` success, unanchored test CA `UnknownIssuer`, and
`Trust.Roots` leaf-variant checks, without installing a private test CA on the user's
device), followed by the runtime qualification that the simulator cannot give:

- **Stack depth.** A recursion of a stated depth runs on the A12, and the guard page is
  observed one frame past the bound.
- **Faults.** The host survives a guard fault (EMB-3), and debugger attachment does not
  break stack growth.
- **The floor and interfaces.** The floor's `O_RESOLVE_BENEATH` holds, and NET-18 works
  against the device's interfaces.
- **Clocks.** A deadline spans a suspension: the test records whether the clock counts
  suspended time (continuous) or only uptime.
- **Memory.** The virtual reservation that `n_place` takes is recorded, with the resident
  memory.
- **Recovery.** An app suspends and resumes with a call in flight. A relaunch in the same
  container finds every acknowledged commit.
