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
  <sub>Pre-release · Linux x86_64 (glibc 2.28+) and macOS arm64 (Apple Silicon, macOS 26+)</sub>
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

Host access enters only through explicit capability parameters (`Stdout`, `Dir`, `Clock`, `Net`, `Secret`, `Tasks`). Logical byte and step budgets turn runaway inputs into catchable `Capacity` or `OutOfTime` failures. Type checking is strictly local to each function body, with no imports, no methods, no garbage collector, and no lifetimes. Checked Hirsel code and contained WebAssembly `Foreign` modules stay isolated and replayable; uncontained native `Foreign` code runs outside the checker.

## Install

```sh
curl -fsSL https://hirsel.ai/install.sh | sh
```

Re-run to upgrade, or set `HIRSEL_VERSION` to pin a release. Start a minimal project or a full-stack Place (durable table, live UI, local JWT, simulated S3):

```sh
hirsel new app && cd app
hirsel check && hirsel test && hirsel run
```

For a Place starter, run `hirsel new app --place` (see [docs/PRIMER.md](docs/PRIMER.md), [docs/COOKBOOK.md](docs/COOKBOOK.md), [docs/building.md](docs/building.md), and [docs/spec/launch.md](docs/spec/launch.md)).

## What's included

- **[std](core/std/API-INDEX.md)** — files, HTTP, JSON, codecs, crypto, simulation, and property testing.
- **[store](core/programs/store/)** — durable copy-on-write B+tree with typed tables, indexes, TTLs, snapshots, tiered pages, and S3 archival/restore.
- **[runner](core/programs/runner/)** — durable calls, live diff subscriptions, Rooms, and generated TypeScript/Swift SDKs ([SDK docs](sdk/client/README.md)).
- **[platform](core/programs/platform/)** — Place hosting, cutovers, and recovery.
- **[search](core/programs/search/)** & **[registry](core/programs/registry/)** — transactional BM25 search and the signed package registry server.

Browse public libraries (HTTP/2, realtime media, Datastar, codecs, NATS, Redis, math, and more) at **[pkg.hirsel.ai](https://pkg.hirsel.ai)** or under [github.com/hirsel-lang](https://github.com/hirsel-lang), and showcase apps at [hirsel.ai/gallery](https://hirsel.ai/gallery/). `pkg.hirsel.ai` is currently an unwitnessed preview registry — trust its pinned route once in `~/.config/hirsel/config.hcfg` (shown on each package page), then run `hirsel add <scope>/<pkg>@1` and `hirsel audit`.

## For agents

Always run `hirsel explain primer` from your installed binary as the authority for that version.

- `hirsel explain primer` / `hirsel explain RULE` — language primer and compiler rules.
- `hirsel inspect --core --interface` / `hirsel inspect --std --interface` — exact public signatures and parameter modes.
- `hirsel check --json` / `hirsel fix` / `hirsel audit --json` / `hirsel fmt .` — machine-readable diagnostics, applying their safe fixes, authority graph, and formatting.
- [hirsel.ai/llms.txt](https://hirsel.ai/llms.txt) · [hirsel.ai/llms-full.txt](https://hirsel.ai/llms-full.txt) · [skills/hirsel/SKILL.md](skills/hirsel/SKILL.md)

## Benchmarks

> **Provisional:** The benchmark suites and peer ports are pre-release engineering harnesses and are still changing — treat numbers as provisional rather than authoritative.

- [AWFY](bench/awfy/README.md) (compute vs Rust/Goose) · [HTTP B1](bench/micro/http/README.md) (serial keep-alive) · [HTTP service](bench/http/README.md) (concurrent throughput/latency)

## License

[MIT](LICENSE) © 2026 Sam Galanakis
