<p align="center">
  <a href="https://hirsel.ai"><img src="docs/assets/banner.png" alt="Hirsel: Good fences make fast systems." width="720"></a>
</p>

<p align="center">
  Your backend, database, queues, realtime, and auth compile into one native binary.<br>
  Explicit capabilities, bounded memory and steps, deterministic replay, and S3-only durability beyond local disk.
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
  &nbsp;·&nbsp;
  <a href="https://x.com/hirselai">X</a>
</p>

<p align="center">
  <sub>Pre-release · Linux x86_64 and macOS arm64 (Apple Silicon)</sub>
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

Write durable tables, typed endpoints, live queries, scheduled jobs, and authority checks in one compiled program, test the full stack deterministically in milliseconds, and back durability beyond local disk with S3 alone.

Host access enters only through explicit capability parameters such as `Stdout`, `Dir`, `Clock`, `Net`, `Secret`, and `Tasks`. Logical byte and step budgets bound memory and loops at runtime, turning runaway inputs into catchable `Capacity` or `OutOfTime` failures. Type checking reads only a function's body and the signatures it calls, with no imports, no methods, no garbage collector, and no lifetime annotations. These guarantees hold across checked Hirsel code; uncontained native `Foreign` code runs outside the checker and must be trusted or isolated with OS controls, while contained WebAssembly `Foreign` modules stay isolated and replayable.

## Install

The installer runs on **Linux x86_64** (glibc 2.28+) and **macOS arm64** (Apple Silicon, macOS 26+). Linux aarch64 is a build target. Re-run the installer to upgrade, or set `HIRSEL_VERSION` to pin a release. If you download the ad-hoc signed macOS tarball in a browser instead of using the shell installer, run `xattr -dr com.apple.quarantine <dir>` after unpacking.

```sh
curl -fsSL https://hirsel.ai/install.sh | sh
```

### Quickstart

```sh
hirsel new app && cd app
hirsel check
hirsel test
hirsel run
```

### Start a Runner Place

The Place starter includes a durable notes table, a live browser view, a local dev JWT issuer, and a simulated S3 bucket (requires Node.js 22+):

```sh
hirsel new app --place
cd app
hirsel check
hirsel test --test-timeout 300
hirsel sdk ts . --output .bindings
npm run web
hirsel dev
```

Open the address printed by `hirsel dev`, run `node login.mjs` in another terminal to sign in, and open a second tab to watch notes sync live. Configure your own issuer, listener, and S3 bucket before deploying publicly; see [docs/spec/launch.md](docs/spec/launch.md) for deployment and [docs/building.md](docs/building.md) for CLI options, capabilities, and recording/replay.

## For agents

> **Authority rule:** Always run `hirsel explain primer` from your installed binary as the exact authority for your installed version.

Hirsel's CLI is a self-contained feedback loop:

- `hirsel explain primer` — prints the exact language primer matching your installed compiler.
- `hirsel explain RULE` (`--list`, `--json`) — prints a rule such as `OWN-7` and its examples.
- `hirsel inspect --core --interface` / `hirsel inspect --std --interface` — lists every public `core` and `std` declaration with exact parameter modes (`mut`, `take`).
- `hirsel check --json` — machine-readable diagnostics with rule IDs, spans, and causal sites.
- `hirsel fmt --check .` / `hirsel fmt .` — canonical zero-config formatting.
- `hirsel audit --json` — reports resolved dependencies and their [authority](docs/spec/packages.md#11-dependency-authority).
- [hirsel.ai/llms.txt](https://hirsel.ai/llms.txt) / [hirsel.ai/llms-full.txt](https://hirsel.ai/llms-full.txt) — concise index and single-file agent bundle.
- [skills/hirsel/SKILL.md](skills/hirsel/SKILL.md) — ready-to-use skill for editing, checking, and fixing Hirsel packages.

## What's in the box

The toolchain ships `std` and the [core package archives](core/programs/toolchain-packages.hcfg) in `core-packages/`. Bind them by major version in `hirsel.hcfg`:

```hcfg
dependencies: [
    ("std", Toolchain(package: "std", major: 1, authority: [])),
    ("store", Toolchain(package: "store", major: 1, authority: [])),
    ("runner", Toolchain(package: "runner", major: 1, authority: [])),
],
```

### Core stack

- [std](core/std/API-INDEX.md) — standard library for files, directories, HTTP, JSON, codecs, simulation, property testing, and cryptography.
- [store](core/programs/store/) — durable copy-on-write B+tree with typed tables, secondary/unique/aggregate indexes, TTL expiry, transactions, snapshots, tiered pages, and S3 archival/restore.
- [runner](core/programs/runner/) — durable calls, live diff subscriptions, Rooms, and Place hosting, with generated TypeScript and Swift SDKs ([SDK docs](sdk/client/README.md)).
- [platform](core/programs/platform/) — deployed Place management, cutovers, and recovery.
- [search](core/programs/search/) — BM25 full-text search over a `store` table, callable from a transaction.
- [registry](core/programs/registry/) — package registry server with admission, signed checkpoints, and a publication and status log.

### Additional workspace packages

- **Indexes & auth:** [vector](core/programs/vector/) (exact and IVF-RaBitQ top-k over `store`), [spatial](core/programs/spatial/) (Hilbert-curve spatial index over `store`), [jwtbind](core/programs/jwtbind/) (JWT verification and caller binding).
- **Protocols & media:** [mcp](core/programs/mcp/) (Streamable HTTP client/server), [cli](core/programs/cli/), [quic](core/programs/quic/), [webtransport](core/programs/webtransport/), [moq](core/programs/moq/), [dtls](core/programs/dtls/), [srtp](core/programs/srtp/), [sframe](core/programs/sframe/), [webrtc_sfu](core/programs/webrtc_sfu/), [rtp](core/programs/rtp/), [rtp_jitter](core/programs/rtp_jitter/), [turn](core/programs/turn/), [stun_ice](core/programs/stun_ice/), and [media_bits](core/programs/media_bits/) / [media_container](core/programs/media_container/) / [media_record](core/programs/media_record/).
- **Data, database drivers & demos:** [toml](core/programs/toml/), [yaml](core/programs/yaml/), [tz](core/programs/tz/), [xml](core/programs/xml/), [postgres](core/programs/postgres/) (TLS client with simulated-peer laws), [sqlite](core/programs/sqlite/) (`Foreign` C binding), and [checkbox](core/programs/checkbox/) (shared board of one million checkboxes).

## Packages and registry

Public libraries live at [`https://pkg.hirsel.ai`](https://pkg.hirsel.ai), a signed catalog written in Hirsel. Every release records its SHA-256 content root, checked public API, and the exact host capabilities it reaches.

Because `pkg.hirsel.ai` is currently an unwitnessed preview registry, Hirsel ships no built-in key for it:

1. Trust the preview route once in `~/.config/hirsel/config.hcfg` (copy the pinned route snippet from any package page on [`pkg.hirsel.ai`](https://pkg.hirsel.ai)).
2. Add and audit the package:

```sh
hirsel add hirsel.ai/archive@1
hirsel audit
```

See [docs/spec/registry.md](docs/spec/registry.md) and [docs/spec/packages.md](docs/spec/packages.md) for route pins, scope enrollment, and log verification.

## Separate repositories

Standalone packages and sites under [hirsel-lang](https://github.com/hirsel-lang) build against an installed toolchain:

- **Protocols & clients:** [h2](https://github.com/hirsel-lang/h2) (`hirsel.ai/h2` — HTTP/2 framing, HPACK, sans-IO connection engine), [realtime](https://github.com/hirsel-lang/realtime) (real-time media transport cohort), [datastar](https://github.com/hirsel-lang/datastar) (`hirsel.ai/datastar` — SSE HTML from Place queries), [nats](https://github.com/hirsel-lang/nats) (`hirsel.ai/nats` — NATS + JetStream), [smtp](https://github.com/hirsel-lang/smtp) (`hirsel.ai/smtp` — MIME over STARTTLS/TLS), [dns](https://github.com/hirsel-lang/dns) (`hirsel.ai/dns` — DNS codec + UDP/TCP resolver), [redis](https://github.com/hirsel-lang/redis) (`hirsel.ai/redis` — RESP2/RESP3 client), [websocket](https://github.com/hirsel-lang/websocket) (`hirsel.ai/websocket` — RFC 6455 client), [proto](https://github.com/hirsel-lang/proto) (`hirsel.ai/proto`, `hirsel.ai/protoc_gen` — proto3 codecs + protoc plugin), [llm](https://github.com/hirsel-lang/llm) (`hirsel.ai/llm` — LLM provider wire protocols).
- **Data, media & math:** [codecs](https://github.com/hirsel-lang/codecs) (11 audio/video/image packages: `av1`, `opus`, `h264`, `video_yuv`, `image_core`, `image_jpeg`, `image_webp`, `video_packager`, `image_pipeline`, `video_thumb`, `video_transcode`), [archive](https://github.com/hirsel-lang/archive) (`hirsel.ai/archive` — bounded TAR/ZIP), [formats](https://github.com/hirsel-lang/formats) (`hirsel.ai/cbor`), [decimal](https://github.com/hirsel-lang/decimal) (`hirsel.ai/decimal`), [math](https://github.com/hirsel-lang/math) (`hirsel.ai/math` — geometry, linalg, FFTs, stats), [unicode](https://github.com/hirsel-lang/unicode) (`hirsel.ai/unicode` — Unicode 17 graphemes + normalization), [analytics](https://github.com/hirsel-lang/analytics) (`hirsel.ai/analytics` — event analytics + Parquet), [search](https://github.com/hirsel-lang/search) (`hirsel.ai/hybrid` — reciprocal rank fusion), [snapshot](https://github.com/hirsel-lang/snapshot) (`hirsel.ai/snapshot` — fixture snapshots + unified diff).
- **Sites & examples:** [hirsel-site](https://github.com/hirsel-lang/hirsel-site) (the `hirsel.ai` website, written in Hirsel), [hirsel-gallery](https://github.com/hirsel-lang/hirsel-gallery) (showcase apps and examples).

## Runnable examples

Standalone recipes that work in any fresh project (`hirsel new app`) are in [docs/COOKBOOK.md](docs/COOKBOOK.md).

Repository examples (run from a checkout of this repo):

- [Subscription cache](sdk/client/tests/subscription-cache.ts) — reads a `store` row from a `runner` subscription, observes cache changes, and applies an optimistic edit ([run the SDK check](sdk/client/README.md#run-the-subscription-example)).
- [PostgreSQL](core/programs/postgres/example.hirsel) — reads a typed column and drains a cursor against a simulated peer.
- [SQLite](core/programs/sqlite/example.hirsel) — binds a customer ID and reads the total from an in-memory database.
- [MCP](core/programs/mcp/example.hirsel) — decodes a tool-list reply and reads the tool name.
- [Search](core/programs/search/example.hirsel) — declares BM25 search on a `store` table and queries it in the writing transaction.

```sh
hirsel test core/programs/postgres --libraries core --filter select_answer
hirsel test core/programs/sqlite --libraries core --filter sum_orders
hirsel test core/programs/mcp --libraries core --filter read_tool_catalog
hirsel test core/programs/search --libraries core --filter find_document
```

## Benchmarks

> **Provisional:** The benchmark suites and peer ports are pre-release engineering harnesses and are still changing — treat any numbers as provisional rather than authoritative.

- [AWFY](bench/awfy/README.md) — cross-language compute benchmarks against Rust and Goose, checked for identical outputs (note: the community Rust port in Resid uses different collections on a few workloads such as Havlak).
- [HTTP B1](bench/micro/http/README.md) — server instruction counts on a serial keep-alive connection against Hyper and Tokio+httparse (verified against the same HTTP format with a live `Date`).
- [HTTP service benchmarks](bench/http/README.md) — concurrent throughput and latency comparisons, using Hirsel's Place store against SQLite-backed peers.

## License

[MIT](LICENSE) © 2026 Sam Galanakis
