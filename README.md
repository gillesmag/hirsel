<p align="center">
  <a href="https://hirsel.ai"><img src="docs/assets/banner.png" alt="Hirsel" width="720"></a>
</p>

**Good fences make fast systems.**

Hirsel unifies the language, database, actor runtime, deterministic simulator and deployment fleet under one compiler and one capability model. It compiles fast, runs at Rust-class speed and frees memory without a garbage collector.

[Install](#install) · [Primer](docs/PRIMER.md) · [Cookbook](docs/COOKBOOK.md) · [Docs](docs/index.md) · [Spec](docs/spec/index.md)

- Rust-class runtime speed, fast compiles and low memory use. Development builds compile with Cranelift, and `hirsel check` reuses every body check whose inputs did not change. Release builds use LLVM, and compute entries also target Wasm32. Values are freed at a known point with no garbage collector or lifetime annotations. Checked Hirsel has no undefined behavior and no data races, provided native foreign code honors its contract. [Benchmarks](#benchmarks) · [Foreign code](docs/spec/foreign.md)
- Capabilities enter through parameters and grants. Byte and step budgets bound execution. Run `hirsel audit` to see which authority your dependencies can reach. [Capabilities](docs/spec/capabilities.md) · [Budgets](docs/spec/budgets.md) · [Audit](docs/spec/cli.md#auditing-dependencies)
- A Place pairs an actor with an embedded B+tree database. Store keeps typed tables with secondary indexes, including spatial keys the application defines, and supports S3-backed archival and point-in-time restore. Search and Vector add BM25 and vector indexes. Runner serves live query diffs, Rooms and scheduled jobs. [Store](core/programs/store/STORE-SPEC.md) · [Search](https://github.com/hirsel-lang/search) · [Vector](https://github.com/hirsel-lang/vector) · [Runner](core/programs/runner/RUNNER-SPEC.md)
- Test under deterministic simulation and replay recorded runs. Lean 4 proves properties of the CoreIR ownership model. TLA+ models check Store, Runner and Fleet protocol invariants. [Replay](docs/recording.md) · [Proofs and models](proofs/)
- Deploy Places across hosts and cut over to new builds with Fleet. Generate self-contained TypeScript and Swift SDKs for clients. Find versioned packages at [pkg.hirsel.ai](https://pkg.hirsel.ai). [Fleet](docs/spec/fleet.md) · [SDKs](docs/spec/sdk.md)
- Hirsel is for humans and coding agents. Complete signatures let both read a function on its own. Run `hirsel explain primer` for the rules your installed compiler uses. [Signatures](docs/spec/language.md#lang-8-signatures) · [Agent tools](#for-agents)

## A Place that saves notes

Runner registers `save` as a recoverable call with byte and step limits. The test writes to the same table schema using an in-memory Store, a fixed clock and seeded randomness.

```hirsel
pub type Notes = store.Table[u32, String]

fn schema(mut d: store.Declare) -> Result[Notes, store.Error] {
    let value: std.codec.Codec[String] = std.codec.of()
    let table = store.declare_table(mut d, "notes", std.codec.key_u32(), value)?
    store.finish(mut d, take table)
}

fn save(mut tx: store.Tx, notes: Notes, _who: runner.Caller, take note: (u32, String)) -> Result[(),
    String] {
    Ok(store.put(mut tx, notes, note.0, note.1) ?=> |_| "could not save note")
}

pub fn place(mut reg: runner.Registry[(), Notes]) -> Result[(), runner.RegisterError] {
    runner.transact_recovered(mut reg, code.describe(save), 65536u64, runner.DEFAULT_STEPS)
}

@test
fn saves_a_note() -> Result[(), store.Error] waits {
    let (clock, take _clock_hand) = provide.clock(0u64, 0u64)
    let options = store.writer_opening(Memory, 16777216u64, store.default_settings())
    let mut db = store.memory(clock, provide.random(7u64), options)?
    let notes = store.bind_declaration(mut db, Migrate, schema)?
    let saved = store.run(mut db, None, notes, fn(mut tx, t) -> Result[Option[String],
        store.Error] {
        let caller = store.Caller(issuer: 2u8, subject: b"local")
        let _ = result.unwrap(save(mut tx, t, caller, (1u32, "buy milk")))
        store.fetch(tx, t, 1u32)
    })?
    let Committed(done) = saved else {
        fail("note transaction did not commit")
    }
    assert(done.value == Some("buy milk"))
    store.close(take db)
}
```

## Install

Hirsel is in pre-release. `v0.4.4-pre` ships Linux x86-64 and ARM64 builds for glibc 2.28 or later. The Apple Silicon build of that release is still in qualification.

Install `v0.4.4-pre` on Linux.

```sh
curl -fsSL https://github.com/hirsel-lang/hirsel/releases/download/v0.4.4-pre/install.sh | env HIRSEL_VERSION=v0.4.4-pre sh
```

On Apple Silicon with macOS 26 or later, use the [`v0.4.2-pre` installer](https://github.com/hirsel-lang/hirsel/releases/tag/v0.4.2-pre). For Windows 11, see the [Ubuntu WSL2 install steps](docs/FAQ.md#ubuntu-on-wsl2). WSL2 is pending a desktop smoke test.

Open a new terminal and start a minimal project.

```sh
hirsel new app && cd app
hirsel check && hirsel test && hirsel run
```

The Place quickstart needs `v0.4.4-pre` or later. Dev generates the browser SDK and prints a local sign-in link.

```sh
hirsel new app --place && cd app
hirsel dev
```

Open the loopback sign-in link and save a note.

`hirsel new mylib --lib` creates a library. The [first-day guide](docs/FIRST-DAY.md) walks through adding a library, developing a Place and deploying it. Deploy with `hirsel deploy .` ([CLI spec](docs/spec/cli.md)).

### Publish a library

Give the package a scoped name in `hirsel.hcfg`, such as `github.com/acme/json`.
From the package directory, run `hirsel publish --json`. Use `--dry-run` to print
the plan before signing. See the [CLI contract](docs/spec/cli.md#agent-contract)
for scope enrollment, recovery files, and the verified release receipt.

## Editor setup

The editor starts `hirsel lsp` over standard input and output. See the [editor setup guide](docs/EDITORS.md)
to install Hirsel support in VS Code, Cursor, Neovim, or Zed.

## What's included

- [std](core/std/API-INDEX.md) provides files, HTTP, JSON, codecs, crypto, simulation and property testing.
- [Store](core/programs/store/) provides durable tables, indexes, TTLs, snapshots and tiered pages.
- [Runner](core/programs/runner/) serves durable calls, live queries and Rooms.
- [Platform](core/programs/platform/) hosts Places and manages cutovers and recovery.
- [Fleet](core/programs/fleet/) connects hosts and places work across them. [Compute](core/programs/compute/) dispatches tasks to remote workers.

For web UIs, use [React](https://github.com/hirsel-lang/react) or [Svelte](https://github.com/hirsel-lang/svelte) with the generated SDK. Places can also serve [HTML](https://github.com/hirsel-lang/html) with [Datastar](https://github.com/hirsel-lang/datastar) SSE.

Libraries at [github.com/hirsel-lang](https://github.com/hirsel-lang) include:

- Networking and media. [h2](https://github.com/hirsel-lang/h2), [h3](https://github.com/hirsel-lang/h3), [QUIC](https://github.com/hirsel-lang/quic), [gRPC](https://github.com/hirsel-lang/grpc), [codecs](https://github.com/hirsel-lang/codecs), [real-time protocols](https://github.com/hirsel-lang/realtime) and [ACME](https://github.com/hirsel-lang/certs).
- Data and storage. [PostgreSQL](https://github.com/hirsel-lang/postgres), [SQLite](https://github.com/hirsel-lang/sqlite), [formats](https://github.com/hirsel-lang/formats), [search](https://github.com/hirsel-lang/search), [vectors](https://github.com/hirsel-lang/vector), [documents](https://github.com/hirsel-lang/doc), [durable effects](https://github.com/hirsel-lang/durable) and [blob upload and download](https://github.com/hirsel-lang/blob).
- Tools and text. [LLM clients](https://github.com/hirsel-lang/llm), [MCP clients and servers](https://github.com/hirsel-lang/mcp), [math](https://github.com/hirsel-lang/math), [regex](https://github.com/hirsel-lang/regex), [Markdown](https://github.com/hirsel-lang/markdown) and [CLI tools](https://github.com/hirsel-lang/cli).

Apps written in Hirsel include [Lash](https://github.com/hirsel-lang/lash), [Fank](https://github.com/hirsel-lang/fank), [One Million Checkboxes](https://github.com/hirsel-lang/checkboxes) and [Brownout](https://github.com/hirsel-lang/brownout).

The toolchain ships a pinned Global route for the unwitnessed preview registry at [pkg.hirsel.ai](https://pkg.hirsel.ai). Run `hirsel add <scope>/<pkg>@1` to add a package, then `hirsel audit` to inspect its authority.

## For agents

Always run `hirsel explain primer` from your installed binary as the authority for that version.

- Read the language primer with `hirsel explain primer` or look up a rule with `hirsel explain RULE`.
- Read signatures and parameter modes with `hirsel inspect --core --interface` or `hirsel inspect --std --interface`.
- Run `hirsel check --json` for machine-readable diagnostics, `hirsel fix` to apply safe fixes, and `hirsel fmt .` to format code.
- Run `hirsel audit --json` for dependency authority and witness paths. Use `hirsel audit --since REV` to find gains since a revision. It exits 2 on a gain.
- Get the schema of any command with `hirsel help check --json`, substituting its name for `check`.
- [hirsel.ai/llms.txt](https://hirsel.ai/llms.txt) · [hirsel.ai/llms-full.txt](https://hirsel.ai/llms-full.txt) · [skills/hirsel/SKILL.md](skills/hirsel/SKILL.md)

## Benchmarks

Across 30 matched [Structures](bench/structures/README.md) cases on Zen 5 at revision `0716aa78`, the median Hirsel/Rust ratio was 0.95× for retired user instructions and 0.94× for operation time. The instruction counts cover the gated operation loops at 100,000 inputs. The timings cover the operation loops at full workload size.

[AWFY](bench/awfy/README.md) compares compute workloads, compile and check times, and peak memory with Rust and Goose. [HTTP B1](bench/micro/http/README.md) measures serial keep-alive, and the [HTTP service suite](bench/http/README.md) measures throughput and latency under concurrent load.

## License

[MIT](LICENSE) © 2026 Sam Galanakis
