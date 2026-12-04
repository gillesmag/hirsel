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
  <a href="docs/index.md">Docs</a>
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
  <sub>Pre-release · Linux x86_64 and aarch64 (glibc 2.28+) · macOS arm64 (Apple Silicon, macOS 26+)</sub>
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

Host access enters only through explicit capability parameters: files, directories, network,
processes, clocks, randomness, standard streams, environment variables, tasks, credentials
(`Secret`), credential sources (`Cred`), native code (`Foreign[I]`), and child processes
(`Exec`). See [capabilities](docs/spec/capabilities.md). Logical byte and step budgets turn runaway inputs into catchable `Capacity` or `OutOfTime` failures. Type checking is strictly local to each function body, with no imports, no methods, no garbage collector, and no lifetimes. Checked Hirsel code and contained WebAssembly `Foreign` modules stay isolated and replayable; uncontained native `Foreign` code runs outside the checker.

One Place serves its own UI: server-rendered HTML with Datastar SSE, or React and Svelte over generated TypeScript and Swift SDKs. Across machines, [Fleet](docs/spec/fleet.md) runs Places on many hosts with the same launcher and platform host — no Kubernetes, no second daemon — and [`compute`](docs/spec/compute.md) dispatches elastic remote work to admitting workers.

## Install

```sh
curl -fsSL https://hirsel.ai/install.sh | sh
```

Re-run to upgrade, or set `HIRSEL_VERSION` to pin a release. Start a minimal project or a full-stack Place (durable table, live UI, local JWT):

```sh
hirsel new app && cd app
hirsel check && hirsel test && hirsel run
```

```sh
hirsel new app --place && cd app
hirsel check
hirsel test
hirsel sdk ts . --output web/dist/sdk/main   # or hirsel sdk swift for Apple clients
hirsel dev -- --origin '{origin}'       # open the loopback address dev prints
```

In another terminal in `app`, run `hirsel dev token` and paste the token into the page.

`hirsel new mylib --lib` creates a library. Follow the [first-day guide](docs/FIRST-DAY.md) to add a library, develop a Place and deploy it. See [docs/PRIMER.md](docs/PRIMER.md), [docs/COOKBOOK.md](docs/COOKBOOK.md), [docs/building.md](docs/building.md), and [docs/spec/launch.md](docs/spec/launch.md). Deploy with `hirsel deploy .` ([CLI spec](docs/spec/cli.md)).

### Publish a library

Give the package a scoped name in `hirsel.hcfg`, such as `github.com/acme/json`.
From the package directory, run `hirsel publish --json`. Use `--dry-run` to print
the plan before signing. See the [CLI contract](docs/spec/cli.md#agent-contract)
for scope enrollment, recovery files, and the verified release receipt.

## Editor setup

The editor starts `hirsel lsp` over standard input and output. See the [editor setup guide](docs/EDITORS.md)
to install Hirsel support in VS Code, Cursor, Neovim, or Zed.

## What's included

- **[std](core/std/API-INDEX.md)** — files, HTTP, JSON, codecs, crypto, simulation, and property testing.
- **[store](core/programs/store/)** — durable copy-on-write B+tree with typed tables, indexes, TTLs, snapshots, tiered pages, and S3 archival/restore.
- **[runner](core/programs/runner/)** — durable calls, live diff subscriptions, Rooms, and generated TypeScript/Swift SDKs ([SDK docs](sdk/client/README.md)).
- **[platform](core/programs/platform/)** — Place hosting, cutovers, and recovery.
- **[fleet](core/programs/fleet/)** & **[compute](core/programs/compute/)** — multi-host controller, host links and seeded simulator; elastic remote compute.

Highlights from [github.com/hirsel-lang](https://github.com/hirsel-lang):

- **Web and UI** — [`@hirsel/react`](https://github.com/hirsel-lang/react) and [`@hirsel/svelte`](https://github.com/hirsel-lang/svelte) over the generated SDK; HTML-first with [html](https://github.com/hirsel-lang/html) and [datastar](https://github.com/hirsel-lang/datastar) SSE.
- **Libraries** — [h2](https://github.com/hirsel-lang/h2), [h3](https://github.com/hirsel-lang/h3) (`hirsel.ai/h3`), [quic](https://github.com/hirsel-lang/quic) (`hirsel.ai/quic`), [grpc](https://github.com/hirsel-lang/grpc), [llm](https://github.com/hirsel-lang/llm), [codecs](https://github.com/hirsel-lang/codecs) (AV1, Opus, H.264, images), [realtime](https://github.com/hirsel-lang/realtime) (RTP/DTLS/ICE, WebTransport, MoQ, TURN and a WebRTC SFU), [formats](https://github.com/hirsel-lang/formats) (`cbor`, `csv`, `toml`, `tz`, `xml`, `yaml`), [math](https://github.com/hirsel-lang/math), [regex](https://github.com/hirsel-lang/regex), [markdown](https://github.com/hirsel-lang/markdown), [cli](https://github.com/hirsel-lang/cli) (command-line parsing and terminal output), [search](https://github.com/hirsel-lang/search), [vector](https://github.com/hirsel-lang/vector), [doc](https://github.com/hirsel-lang/doc), [certs](https://github.com/hirsel-lang/certs) (ACME certificate issuance and renewal), [mcp](https://github.com/hirsel-lang/mcp) (Model Context Protocol clients and servers).
  - **[postgres](https://github.com/hirsel-lang/postgres)** — PostgreSQL client with TLS and streaming query results.
  - **[sqlite](https://github.com/hirsel-lang/sqlite)** — SQLite bindings with explicit `Foreign` capabilities.
  - [durable](https://github.com/hirsel-lang/durable) provides durable effects, message delivery, authentication, coordination, and tenant lifecycle.
  - [blob](https://github.com/hirsel-lang/blob) provides HTTP upload and download routes for Store blob collections.
- **Apps** — [lash](https://github.com/hirsel-lang/lash) (durable LLM agent harness), [js](https://github.com/hirsel-lang/js) (JavaScript/TypeScript VM), [fank](https://github.com/hirsel-lang/fank) (Fleet-native CI/CD), [checkboxes](https://github.com/hirsel-lang/checkboxes) (One Million Checkboxes), [brownout](https://github.com/hirsel-lang/brownout) (3D robot arena).

Browse the full catalog at **[pkg.hirsel.ai](https://pkg.hirsel.ai)** and [github.com/hirsel-lang](https://github.com/hirsel-lang). The toolchain ships a pinned Global route for the unwitnessed preview registry at `pkg.hirsel.ai`. Run `hirsel add <scope>/<pkg>@1` and `hirsel audit`.

## For agents

Always run `hirsel explain primer` from your installed binary as the authority for that version.

- `hirsel explain primer` / `hirsel explain RULE` — language primer and compiler rules.
- `hirsel inspect --core --interface` / `hirsel inspect --std --interface` — exact public signatures and parameter modes.
- `hirsel check --json` / `hirsel fix` / `hirsel fmt .` — machine-readable diagnostics, applying their safe fixes, and formatting.
- `hirsel audit --json` / `hirsel audit --since REV` — authority reached by dependencies with witness paths, and the authority your own packages gained since a revision (exits 2 on a gain).
- `hirsel help check --json` — the exact schema of a command (any command name works).
- [hirsel.ai/llms.txt](https://hirsel.ai/llms.txt) · [hirsel.ai/llms-full.txt](https://hirsel.ai/llms-full.txt) · [skills/hirsel/SKILL.md](skills/hirsel/SKILL.md)

## Benchmarks

> **Provisional:** The benchmark suites and peer ports are pre-release engineering harnesses and are still changing — treat numbers as provisional rather than authoritative.

- [AWFY](bench/awfy/README.md) (compute vs Rust/Goose) · [HTTP B1](bench/micro/http/README.md) (serial keep-alive) · [HTTP service](bench/http/README.md) (concurrent throughput/latency)

## License

[MIT](LICENSE) © 2026 Sam Galanakis
