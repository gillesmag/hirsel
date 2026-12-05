# Browser compute worker

Serve `index.mjs` as an app asset. Import the app's generated compute SDK
`index.js` in the dedicated worker and await its digest-checked `load` before
calling `openComputeWorker`. Pass a synchronous `open(time, entropy)` that calls
the selected typed open entry with explicit `bigint` limits. The worker takes
ownership of the returned machine. When an entry returns a domain `Result`,
unwrap its machine in the adapter and handle a domain error there. The shell
passes SDK open refusals, failures and stops through unchanged.

The worker supplies `performance.now()` as `monotonicMs` and `Date.now()` as
`wallMs`. Use the monotonic value for local deadlines. Validate online ticket
expiry at the authoritative server. The worker generates the requested
`entropyBytes` with Web Crypto immediately before open and clears that buffer
when the synchronous call finishes. Take any guest-owned seed through a typed
argument during open.

Call `clockEpoch(id)` in each realm producing timestamps. Establish the ID over
the owning page's trusted dedicated-worker connection and share it only across
realms known to use that browser's monotonic clock. Issue a new ID when clock
comparability is lost. With matching IDs and finite timestamps and origins,
`translateMonotonicMs` converts a source-relative timestamp to target-relative
milliseconds using the two time origins. A timestamp can precede the target's
origin. An unavailable comparison returns `undefined`. Keep the capture epoch
and tie-breaking sequence alongside the timestamp.

A wake runs `step(machine, wake)` synchronously. The first deadline is due
immediately. Later wakes occur when a deadline is due or an accepted packet is
pending. The wake carries both clocks, the current deadline and a batch of
packets in arrival order. `lateByMs` gives deadline lateness and is
`undefined` for a packet-only wake. Return the next absolute deadline or
`undefined` to wait for packets. To keep an upcoming deadline after a packet
wake, return `wake.deadlineMs`. The app chooses whether and how to recover
missed ticks. It also handles the full typed SDK step outcome, including
`Held` refusals. The shell closes a retired machine and cancels all future wakes.

Call `receive(Uint8Array)` from the worker's transport or local queue. The shell
copies each accepted datagram and caps the pending batch by the required
`ingressCapacity` and `maxPacketBytes`. A full batch reports `overrun`. An
oversized datagram reports `oversize`. A page-to-worker transport needs its own
credits when it posts datagrams across a message port.

Forward the app's lifecycle signals to `suspend()` and `resume()`. Suspension
cancels the timer, preserves accepted packets and refuses further datagrams
with `suspended`. Resume shifts the deadline by the paused monotonic duration.
Clock samples remain in the worker's original time domain. The app owns capture
reset, virtual ticks, and any online reconnect. An unannounced browser stall
appears as deadline lateness when the worker runs again.

`close()` cancels the timer and discards queued packets. It runs the optional
synchronous `shutdown(machine)` for a live guest, then closes the machine even
if shutdown throws. A later `receive()` reports `closed`.

To run the Chrome law, generate a TypeScript compute SDK for `tests/fixture`
with `hirsel sdk ts --target wasm32 --output <sdk> tests/fixture`, then run
`python3 tests/chrome.py <sdk>` using the host's Chrome for Testing pair. It
also loads and opens a copy of the fixture padded past 8 MB on the page's main
thread, where Chrome refuses a synchronous instance.
