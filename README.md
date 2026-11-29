<p align="center">
  <a href="https://hirsel.ai"><img src="docs/assets/banner.png" alt="Hirsel: Good fences make fast systems." width="720"></a>
</p>

<p align="center">
  Collapse your backend and database into one native binary.<br>
  Durable tables, explicit capabilities, deterministic tests, and S3-only durability beyond local disk.
</p>

<p align="center">
  <a href="https://hirsel.ai"><b>hirsel.ai</b></a>
  &nbsp;·&nbsp;
  <a href="https://pkg.hirsel.ai">Packages</a>
  &nbsp;·&nbsp;
  <a href="docs/PRIMER.md">Primer</a>
  &nbsp;·&nbsp;
  <a href="docs/COOKBOOK.md">Cookbook</a>
  &nbsp;·&nbsp;
  <a href="docs/spec/index.md">Spec</a>
  &nbsp;·&nbsp;
  <a href="core/std/API-INDEX.md">Std API</a>
  &nbsp;·&nbsp;
  <a href="docs/building.md">Building</a>
  &nbsp;·&nbsp;
  <a href="https://hirsel.ai/llms.txt">llms.txt</a>
</p>

<p align="center">
  <sub>Pre-release · Install on Linux x86_64 or macOS arm64 (Apple Silicon)</sub>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme-hero-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/readme-hero-light.svg">
  <img alt="Hirsel hello world example showing explicit Stdout capability, mutable List and String, and waits effect" src="docs/assets/readme-hero-dark.svg" width="100%">
</picture>

<details>
<summary>View / copy source (<code>main.hirsel</code>)</summary>

```hirsel
pub fn main(out: Stdout) -> Result[(), WriteError] waits {
  let mut names: List[String] = list.new()
  list.push(mut names, "ada")
  list.push(mut names, "grace")
  let mut line = string.new()
  for n in names {
    string.push(mut line, n)
    string.push(mut line, " ")
  }
  string.push_u64(mut line, list.len(names))
  string.push(mut line, "\n")
  stdout.write(out, line)
}
```

</details>

Collapse your backend and database into one native binary. Write durable tables, typed endpoints, live queries, scheduled jobs, and authority checks in one compiled program, test the full stack deterministically in milliseconds, and back durability beyond local disk with S3 alone.

Host access enters only through explicit capability parameters such as `Stdout`, `Dir`, `Clock`, `Net`, `Secret`, and `Tasks`. Logical byte and step budgets bound memory and loops at runtime, turning runaway inputs into catchable `Capacity` or `OutOfTime` errors. Type checking reads only a function's body and the signatures it calls, with no imports, no methods, no garbage collector, and no lifetime annotations. These rules hold across checked Hirsel code; uncontained in-process `Foreign` C code runs outside the checker and must be trusted or isolated with OS controls, while contained `Foreign` code runs isolated.

## Install

The installer runs on **Linux x86_64** (glibc 2.28+) and **macOS arm64** (Apple Silicon,
macOS 26+). Linux aarch64 is a build target. Re-run the installer to upgrade, or set
`HIRSEL_VERSION` to pin a release. Use the shell installer for the ad-hoc signed macOS
bundle. If you download the tarball in a browser, run
`xattr -dr com.apple.quarantine <dir>` after unpacking.

```sh
curl -fsSL https://hirsel.ai/install.sh | sh
```

### Start a Runner Place

The Place starter includes a notes table, a live browser view, a local JWT
issuer, and a simulated S3 bucket. With Node.js 22 or later installed, run:

```sh
hirsel new app --place
cd app
hirsel check
hirsel test --test-timeout 300
hirsel sdk ts . --output .bindings
npm run web
hirsel dev
```

Open the address printed by `hirsel dev`. In another terminal in the project
directory, run `node login.mjs` and paste the token into the sign-in form. Sign
in from a second tab to see notes update as you save them. Use the blob controls
to upload and download a sample file. The notes persist in the dev Store. The
simulated bucket starts empty each time the Place starts.

For a private deployment, copy the built `web/` directory to the group workdir
and set its paths and listener in `group.hcfg`. With the host context selected,
run `hirsel deploy . --create group.hcfg --wait` and approve the creation and
admission plans.
Keep `.dev-issuer.jwk` private and local. The starter's listener and issuer are
for local development. Configure your own issuer and object storage before
using the Place publicly.

### Start a project with the installed binary

```sh
hirsel new app && cd app
hirsel check
hirsel test
hirsel run
```

See [docs/PRIMER.md](docs/PRIMER.md) for the language in one page,
[docs/COOKBOOK.md](docs/COOKBOOK.md) for tested recipes, and
[docs/building.md](docs/building.md) for CLI options, capabilities, recording/replay, and
installed-toolchain details.

## For agents

> **Authority rule:** Always run `hirsel explain primer` from your installed binary as the exact
> authority for your installed version.

Hirsel's CLI is a self-contained feedback loop for agents:

- `hirsel explain primer` — prints the exact language primer matching your installed compiler.
- `hirsel explain RULE` (`--list`, `--json`) — prints a rule such as `OWN-7` and its examples when available.
- `hirsel inspect --core --interface` / `hirsel inspect --std --interface` — lists every public `core` and `std` declaration with exact parameter modes (`mut`, `take`).
- `hirsel check --json` — machine-readable diagnostics with rule IDs, spans, and causal sites.
- `hirsel fmt --check .` / `hirsel fmt .` — canonical zero-config formatting.
- `hirsel audit --json` — reports the resolved dependencies and their [authority](docs/spec/packages.md#11-dependency-authority).
- [hirsel.ai/llms.txt](https://hirsel.ai/llms.txt) — concise agent index.
- [hirsel.ai/llms-full.txt](https://hirsel.ai/llms-full.txt) — single-file agent bundle (intro, primer, cookbook, std API index, and skill).
- [skills/hirsel/SKILL.md](skills/hirsel/SKILL.md) — ready-to-use agent skill for editing, checking, and fixing Hirsel packages.

## Core and toolchain packages

The Hirsel toolchain ships `std` and the [package archives](core/programs/toolchain-packages.hcfg)
in `core-packages/`. Bind them by major version in `hirsel.hcfg`:

```hcfg
dependencies: [
    ("std", Toolchain(package: "std", major: 1, authority: [])),
    ("store", Toolchain(package: "store", major: 1, authority: [])),
    ("runner", Toolchain(package: "runner", major: 1, authority: [])),
],
```

### Tier 1: verified core

Store, runner, platform, search, and registry have dedicated correctness suites in
`core/programs/`. The registry server lives in the source workspace as
`hirsel.ai/registry`.

- [std](core/std/API-INDEX.md) — standard library for files, directories, HTTP, JSON, codecs, simulation, property testing, and cryptography.
- [store](core/programs/store/) — durable copy-on-write B+tree with typed tables, secondary, unique, and aggregate indexes, TTL expiry, transactions, snapshots, and point-in-time archival and restore.
- [runner](core/programs/runner/) — durable calls, live diff subscriptions, Rooms, and Place hosting. The CLI generates TypeScript and Swift bindings and exports a JSON schema manifest. [SDK docs](sdk/client/README.md)
- [platform](core/programs/platform/) — deployed place management, cutovers, and recovery.
- [search](core/programs/search/) — BM25 full-text search over a `store` table, callable from a transaction.
- [registry](core/programs/registry/) — package registry server with admission, signed checkpoints, and a publication and status log.

### Secondary toolchain packages

- [mcp](core/programs/mcp/) — Model Context Protocol client and server over Streamable HTTP.
- [cli](core/programs/cli/) — argument parsing, help, tables, and shell completion.
- [quic](core/programs/quic/) — QUIC v1 endpoint and UDP driver.
- [webtransport](core/programs/webtransport/) and [moq](core/programs/moq/) — WebTransport sessions over HTTP/3 and a Media over QUIC endpoint and relay.
- [dtls](core/programs/dtls/), [srtp](core/programs/srtp/), and [sframe](core/programs/sframe/) implement the DTLS 1.2, SRTP/SRTCP, and RFC 9605 SFrame protocol state machines in Hirsel. They call the toolchain's crypto APIs, including `packet` and `schedule`, for cryptographic operations backed by the Rust runtime.
- Real-time media and networking include [webrtc_sfu](core/programs/webrtc_sfu/), [rtp](core/programs/rtp/), [rtp_jitter](core/programs/rtp_jitter/), [turn](core/programs/turn/), [stun_ice](core/programs/stun_ice/), [media_bits](core/programs/media_bits/), [media_container](core/programs/media_container/), and [media_record](core/programs/media_record/).

## Secondary workspace packages

These libraries live under `core/programs/` with scoped names such as `hirsel.ai/<name>`. Bind members of the same workspace in `hirsel.hcfg` using `Path(package: "...", major: 1, path: "...", authority: [])`. Run `hirsel pack` to build an archive and `hirsel add` to verify and bind it by its SHA-256 content root. The compiler checks dependency `authority` ceilings declared in `hirsel.hcfg`, and `hirsel.lock` v2 records the resolved graph.

### Libraries

- [vector](core/programs/vector/) — exact and IVF-RaBitQ top-k nearest neighbours over a `store` table, read from a transaction.
- [spatial](core/programs/spatial/) — Hilbert-curve spatial indexing over a `store` table.
- [jwtbind](core/programs/jwtbind/) — JWT verification and runner caller binding.
- [toml](core/programs/toml/) — TOML parser and serializer.
- [yaml](core/programs/yaml/) — YAML parser and serializer.
- [tz](core/programs/tz/) — IANA time zones and instant/local-time conversion.
- [xml](core/programs/xml/) — streaming and tree XML parser and UTF-8 serializer.

### Simulator-tested

- [postgres](core/programs/postgres/) — PostgreSQL client with TLS and streaming query results. Its [protocol laws](core/programs/postgres/sim_tests.hirsel) use a simulated peer. Live PostgreSQL coverage in CI is pending.

### C bindings (`Foreign`)

- [sqlite](core/programs/sqlite/) — SQLite bindings with explicit `Foreign` capabilities.

### Applications

- [checkbox](core/programs/checkbox/) — shared board of one million checkboxes.

Internal verification harnesses and benchmarks (`m1`, `m2b`, `ffi_laws`, `store-crash`,
`wire`, `omap`, `sha256`) also live under [core/programs/](core/programs/) for compiler
and runtime testing.

## Packages and registry

Public libraries live at [`https://pkg.hirsel.ai`](https://pkg.hirsel.ai), a signed catalog written in Hirsel. Every release records its SHA-256 content root, its checked public API, and the exact host kinds it reaches.

```sh
hirsel add hirsel.ai/archive@1
hirsel audit
```

You add dependencies by scoped name with `hirsel add`, check the full dependency graph and authority ceilings with `hirsel audit`, and publish enrolled scopes with `hirsel registry publish`. Read the [registry specification](docs/spec/registry.md) and [packages specification](docs/spec/packages.md) for route pins, scope enrollment, and log verification.

## Separate repositories

These live in their own repositories under [hirsel-lang](https://github.com/hirsel-lang) and
build against an installed toolchain.

- [analytics](https://github.com/hirsel-lang/analytics) (`hirsel.ai/analytics`) — typed event analytics and Parquet writing.
- [llm](https://github.com/hirsel-lang/llm) (`hirsel.ai/llm`) — LLM provider wire protocols and schema-aligned parsing.
- [archive](https://github.com/hirsel-lang/archive) (`hirsel.ai/archive`) — reads and writes TAR and ZIP archives with explicit safety limits.
- [decimal](https://github.com/hirsel-lang/decimal) (`hirsel.ai/decimal`) — exact fixed-point decimal arithmetic with explicit rounding and canonical text codecs.
- [dns](https://github.com/hirsel-lang/dns) (`hirsel.ai/dns`) — a bounded DNS wire codec and a UDP resolver client with TCP fallback.
- [nats](https://github.com/hirsel-lang/nats) (`hirsel.ai/nats`) — a bounded wire codec and a NATS client with TLS, NKey authentication, reconnect, and JetStream support for publishing, pulling, and acknowledging messages.
- [proto](https://github.com/hirsel-lang/proto) (`hirsel.ai/proto`, `hirsel.ai/protoc_gen`) — bounded proto3 wire codecs and a descriptor-driven protoc plugin.
- [smtp](https://github.com/hirsel-lang/smtp) (`hirsel.ai/smtp`) — submits MIME messages over STARTTLS and implicit TLS.
- [search](https://github.com/hirsel-lang/search) (`hirsel.ai/hybrid`) — fuses ranked lists by exact reciprocal rank fusion.
- [snapshot](https://github.com/hirsel-lang/snapshot) (`hirsel.ai/snapshot`) — exact byte snapshot fixtures with a bounded pure unified byte-line diff.
- [codecs](https://github.com/hirsel-lang/codecs) (`hirsel.ai/av1`, `hirsel.ai/opus`, `hirsel.ai/video_yuv`, `hirsel.ai/h264`, `hirsel.ai/image_core`, `hirsel.ai/image_jpeg`, `hirsel.ai/image_webp`, `hirsel.ai/video_packager`, `hirsel.ai/image_pipeline`, `hirsel.ai/video_thumb`, `hirsel.ai/video_transcode`) — libraries for audio, video and image codecs, processing and media packaging.
- [websocket](https://github.com/hirsel-lang/websocket) (`hirsel.ai/websocket`) — an RFC 6455 client for external feeds.
- [redis](https://github.com/hirsel-lang/redis) (`hirsel.ai/redis`) — Redis client and binary-safe RESP2 and RESP3 codec with explicit resource limits.
- [formats](https://github.com/hirsel-lang/formats) (`hirsel.ai/cbor`) — public data-format libraries, starting with bounded CBOR decoding and deterministic encoding.
- [math](https://github.com/hirsel-lang/math) (`hirsel.ai/math`) — double-precision geometry, linear algebra, FFTs, statistics, and probability distributions.
- [lash-hirsel](https://github.com/hirsel-lang/lash-hirsel) — durable LLM agent harness and its notes example app.
- [hirsel-gallery](https://github.com/hirsel-lang/hirsel-gallery) — showcase apps and examples.
- [hirsel-site](https://github.com/hirsel-lang/hirsel-site) — the hirsel.ai website, written in Hirsel.
- [unicode](https://github.com/hirsel-lang/unicode) (`hirsel.ai/unicode`) — Unicode 17 grapheme segmentation and bounded normalization.

## Runnable examples

Standalone recipes that work in any fresh project (`hirsel new app`) are in
[docs/COOKBOOK.md](docs/COOKBOOK.md).

Repository examples (run from a checkout of this repo):

- [Subscription cache](sdk/client/tests/subscription-cache.ts) reads a `store` row from a `runner` subscription, observes cache changes, and applies an optimistic edit ([run the SDK check](sdk/client/README.md#run-the-subscription-example)).
- [PostgreSQL](core/programs/postgres/example.hirsel) reads a typed column and drains the cursor. The test runs against a simulated peer.
- [SQLite](core/programs/sqlite/example.hirsel) binds a customer ID and reads the total from an in-memory database.
- [MCP](core/programs/mcp/example.hirsel) decodes a tool-list reply and reads the tool name.
- [Search](core/programs/search/example.hirsel) declares search on a `store` table of recipes and queries it in the writing transaction for the published match.

Run the package examples from the repository root with the `hirsel` binary:

```sh
hirsel test core/programs/postgres --libraries core --filter select_answer
hirsel test core/programs/sqlite --libraries core --filter sum_orders
hirsel test core/programs/mcp --libraries core --filter read_tool_catalog
hirsel test core/programs/search --libraries core --filter find_document
```

## Benchmarks

- [AWFY](bench/awfy/README.md) checks common inputs and expected outputs. The community Rust port in Resid uses different collections on some workloads, including Havlak, so its measurements include those implementation differences.
- [HTTP B1](bench/micro/http/README.md) measures server instructions on one serial keep-alive connection. The oracle checks Hirsel and Hyper replies against the same format with a live Date. The servers differ in request validation and budget accounting. The smaller Tokio+httparse baseline sends a static reply without Date.
- [HTTP service benchmarks](bench/http/README.md) measure throughput and latency under concurrent load. B1 instruction counts do not establish either metric. The service storage route uses Hirsel's Place store on one side and SQLite for the peers.

## License

[MIT](LICENSE) © 2026 Sam Galanakis
