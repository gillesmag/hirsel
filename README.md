<p align="center">
  <a href="https://hirsel.ai"><img src="docs/assets/banner.png" alt="Hirsel" width="720"></a>
</p>

Hirsel is a vertically integrated programming system: one compiled, GC-free language, capability runtime, and embedded ACID store that scales from a single binary to a distributed Fleet, with no cloud lock-in. A Place keeps its tables and live queries beside the code, and Fleet deploys Places across hosts.

**Good fences make fast systems.**

[Install](#install) · [Why Hirsel](docs/WHY.md) · [Status](docs/STATUS.md) · [Primer](docs/PRIMER.md) · [Cookbook](docs/COOKBOOK.md) · [Docs](docs/index.md) · [Spec](docs/spec/index.md)

- Rust-class runtime speed, fast compiles and low memory use. Development builds compile with Cranelift, and `hirsel check` reuses every body check whose inputs did not change. Release builds use LLVM, and compute entries also target Wasm32. Values are freed at a known point with no garbage collector or lifetime annotations. Checked Hirsel has no undefined behavior and no data races, provided native foreign code honors its contract. [Benchmarks](#benchmarks) · [Foreign code](docs/spec/foreign.md)
- Capabilities enter through parameters and grants. Byte and step budgets bound execution. Run `hirsel audit` to see which authority your dependencies can reach. [Capabilities](docs/spec/capabilities.md) · [Budgets](docs/spec/budgets.md) · [Audit](docs/spec/cli.md#auditing-dependencies)
- A Place pairs an actor with an embedded B+tree database. Store keeps typed tables with secondary indexes, including spatial keys the application defines, and supports S3-backed archival and point-in-time restore. Search and Vector add BM25 and vector indexes. Runner serves live query diffs, Rooms and scheduled jobs. [Store](core/programs/store/STORE-SPEC.md) · [Search](https://github.com/hirsel-lang/search) · [Vector](https://github.com/hirsel-lang/vector) · [Runner](core/programs/runner/RUNNER-SPEC.md)
- Test under deterministic simulation and replay recorded runs. Lean 4 proves properties of the CoreIR ownership model. TLA+ models check Store, Runner and Fleet protocol invariants. [Replay](docs/recording.md) · [Proofs and models](proofs/)
- Deploy Places across hosts and cut over to new builds with Fleet. Generate self-contained TypeScript and Swift SDKs for clients. Find versioned packages at [pkg.hirsel.ai](https://pkg.hirsel.ai). [Fleet](docs/spec/fleet.md) · [SDKs](docs/spec/sdk.md)
- Hirsel is for humans and coding agents. Complete signatures let both read a function on its own. Run `hirsel explain primer` for the rules your installed compiler uses. [Signatures](docs/spec/language.md#lang-8-signatures) · [Agent tools](#for-agents)

## From one binary to a Fleet

A Place is a durable service written in ordinary Hirsel: typed tables, transactions and live queries, kept in a local directory by one native process. You build and test it on your own machine, then run it on any server you control or across a Fleet, with no separate database and no cloud service behind it.

### Standalone CLI

This program counts the files below the current directory and their bytes on disk.

```hirsel
// Counts the files below the current directory and their bytes on disk.
const FAILED: Exit = Exit(status: 1u8)

pub fn main(out: Stdout, here: Dir) -> Result[(), Exit] waits {
    let mut walk = std.dir.walk(here, None)
    let mut files = 0u64
    let mut size = 0u64
    while let Some(entry) = std.dir.next(mut walk) ?=> |_| FAILED {
        if let File = entry.kind {
            files += 1u64
            size += (host.stat(here, entry.name) ?=> |_| FAILED).size
        }
    }
    Ok(stdout.write(out, "\(files) files, \(size) bytes\n") ?=> |_| FAILED)
}
```

`hirsel build --release` makes this a 1.9 MB (1,897,488 byte) static-pie executable with no garbage collector. It can reach only what `hirsel.hcfg` grants: standard output and the current directory.

Record a run of a program like this, edit one of its input files, and replay the tape offline: the replay reproduces the recorded standard output byte for byte and leaves the edited file as it is. [Record, edit, replay](docs/recording.md#example-replay-keeps-the-recorded-inputs)

### Durable Place

A typed table, a transaction through `store.Tx`, and a live query.

```hirsel
type Note: codec + send {
    text: String,
    until_ms: u64,
}

pub type Notes = store.Table[u32, Note]

pub fn save(mut tx: store.Tx, notes: Notes, _who: runner.Caller, take note: (u32, Note)) -> Result[
    (), String] {
    Ok(store.put(mut tx, notes, note.0, note.1) ?=> |_| "could not save the note")
}

fn all_notes(_tx: store.Tx, notes: Notes, take _input: ()) -> Result[runner.Answer[()], Capacity] {
    runner.table_answer("notes", notes, Unbounded, Unbounded)
}

pub fn place(mut reg: runner.Registry[(), Notes]) -> Result[(), runner.RegisterError] {
    runner.transact_recovered(mut reg, code.describe(save), 65536u64, runner.DEFAULT_STEPS)?
    let slots = runner.table_slot("notes", code.describe(notes_table))?
    runner.query(mut reg, code.describe(all_notes), take slots, 1048576u64, runner.DEFAULT_STEPS)
}

fn notes_table(notes: Notes) -> Notes {
    clone(notes)
}
```

A deterministic test that saves a note, survives a power cut, and watches it expire.

```hirsel
@test
fn a_note_survives_a_power_cut_then_expires(tasks: Tasks) -> Result[(), store.Error] waits {
    let (time, take control) = provide.clock(0u64, 1000u64)
    let mut hand = take control
    let (d, disk) = mount(tasks, time, std.sim.fs.new())
    save_and_sync(tasks, d, time, Note(text: "buy milk", until_ms: 61000u64))?
    let (root, _server) = mount(tasks, time, power_cut(take d, take disk, 42u64))
    let (take db, notes) = open(tasks, root, time, Open)?
    let mut after = take db
    assert(text(after, notes)? == Some("buy milk"))
    clock.set_wall(mut hand, 61000u64)
    let swept = store.sweep_expired(mut after, store.Limits(rows: 10u64, byte_limit: 65536u64, postings: 4096u64))?
    assert(swept.rows == 1u64)
    assert(text(after, notes)? == None)
    store.close(take after)
}

// The Place above and the helpers the test calls.
type Note: codec + send {
    text: String,
    until_ms: u64,
}

pub type Notes = store.Table[u32, Note]

pub fn save(mut tx: store.Tx, notes: Notes, _who: runner.Caller, take note: (u32, Note)) -> Result[
    (), String] {
    Ok(store.put(mut tx, notes, note.0, note.1) ?=> |_| "could not save the note")
}

fn all_notes(_tx: store.Tx, notes: Notes, take _input: ()) -> Result[runner.Answer[()], Capacity] {
    runner.table_answer("notes", notes, Unbounded, Unbounded)
}

pub fn place(mut reg: runner.Registry[(), Notes]) -> Result[(), runner.RegisterError] {
    runner.transact_recovered(mut reg, code.describe(save), 65536u64, runner.DEFAULT_STEPS)?
    let slots = runner.table_slot("notes", code.describe(notes_table))?
    runner.query(mut reg, code.describe(all_notes), take slots, 1048576u64, runner.DEFAULT_STEPS)
}

fn notes_table(notes: Notes) -> Notes {
    clone(notes)
}

fn expires(_id: u32, note: Note) -> Option[u64] {
    Some(note.until_ms)
}

pub fn schema(mut d: store.Declare) -> Result[Notes, store.Error] {
    let mut notes: store.TableDecl[u32, Note] = store.declare_table(mut d, "notes")?
    store.expire_rows(mut d, mut notes, code.describe(expires))?
    store.finish(mut d, take notes)
}

fn open(tasks: Tasks, d: Dir, time: Clock, mode: store.Mode) -> Result[(store.Db, Notes),
    store.Error] waits {
    let options = store.writer_opening(Directory, 67108864u64, store.default_settings())
    let mut db = store.open(tasks, d, time, provide.random(7u64), options)?
    let notes = store.bind_declaration(mut db, mode, schema)?
    Ok((take db, notes))
}

// Saves a note as note 1 and waits until the commit is on disk.
fn save_and_sync(tasks: Tasks, d: Dir, time: Clock, take note: Note) -> Result[(),
    store.Error] waits {
    let (take opened, notes) = open(tasks, d, time, Migrate)?
    let mut db = take opened
    let saved = store.run(mut db, None, (notes, take note), fn(mut tx, env) -> Result[(),
        store.Error] {
        let local = store.Caller(issuer: 2u8, subject: b"local")
        Ok(result.unwrap(save(mut tx, env.0, local, (1u32, clone(env.1)))))
    })?
    let Committed(done) = saved else {
        fail("the save did not commit")
    }
    store.durable(mut db, done.ticket)?
    drop(take db)
    Ok(())
}

fn text(db: store.Db, notes: Notes) -> Result[Option[String], store.Error] waits {
    match store.get(store.reader(db)?, store.snapshot(db), notes, 1u32)? {
        Some(note) => Ok(Some(clone(note.text))),
        None => Ok(None),
    }
}

type Mount: send {
    image: std.sim.fs.Fs,
    clock: Clock,
    ready: Sender[Dir],
}

fn serve(take served: Mount) -> std.sim.fs.Fs waits {
    let Mount(image: take saved, clock, ready: take ready) = take served
    let (d, port) = provide.dir(bytes 131072u64)
    let _ = channel.try_send(ready, d)
    drop(take ready)
    let mut image = take saved
    let mut plan = std.sim.world.plan(1u64)
    std.sim.fs.serve(mut image, mut plan, clock, take port)
    take image
}

fn mount(tasks: Tasks, clock: Clock, take image: std.sim.fs.Fs) -> (Dir, Task[
    std.sim.fs.Fs]) waits {
    let (ready, wait_ready): (Sender[Dir], Receiver[Dir]) = channel.new(1u64)
    let server = task.spawn(tasks, bytes 16777216u64,
        Mount(image: take image, clock: clock, ready: take ready), serve)
    (result.unwrap(channel.receive(wait_ready)), take server)
}

// Unmounts the disk and cuts its power: only synced writes, and a seeded
// prefix of the rest, survive.
fn power_cut(take d: Dir, take server: Task[std.sim.fs.Fs], seed: u64) -> std.sim.fs.Fs waits {
    drop(take d)
    let mut image = result.unwrap(task.join(take server))
    let mut plan = std.sim.world.plan(seed)
    std.sim.fs.crash(mut image, mut plan)
    take image
}
```

The test saves a note and waits until it is on disk, cuts power to a simulated disk at a seeded point, reopens the Store, then moves a simulated clock past the note’s expiry. With this build and these limits, the test repeats the same simulated disk failure for a given seed.

### Know what a dependency can reach

`hirsel audit` lists the kinds of authority each non-toolchain dependency can reach. All reported kinds for `hirsel.ai/decimal@1.0.2` are empty, so this audit reports `pure`. Use the report to review dependency authority.

```text
  carried authority
  reached kinds
    decimal/Fixed: []
  verdict: pure
```

### The Verification Loop

1. `hirsel check`: 0.14 s for the CLI example, 0.60 s for the Place. Types, ownership and capabilities, checked before anything runs.
2. `hirsel audit`: 0.25 s for the Decimal example. The authority each locked non-toolchain dependency can reach.
3. `hirsel test`: 0.26 s for the CLI example, 4.7 s for the Place. Deterministic simulation: a seeded power cut, and a clock that moves only when the test moves it. The Place test itself runs in 0.06 s; the rest builds its test binary.
4. `hirsel build`: 0.34 s for the CLI example. `hirsel build --release` produces a binary for the selected target. To host a Place, install a compatible host with `sudo hirsel up` and follow [Deploy a Place for `v0.4.4-pre`](https://github.com/hirsel-lang/hirsel/blob/v0.4.4-pre/docs/DEPLOY.md) for its operator context and plan.

> Wall time, median of 7 runs with a source edit before each, hirsel 0.4.4-pre on an AMD Ryzen 9 5950X (16 cores, Linux 7.0, load average about 7, warm shared Hirsel cache), 2026-12-04.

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

Use the documentation from your installed binary as the authority for that version.

- On installations with the signed docs bundle, run `hirsel docs search OWN-7` to find the rule and related examples. Run `hirsel docs show guide/primer` to read the installed primer or `hirsel docs dump ./hirsel-docs` to export the bundle to a new directory. These commands work offline. Pass an ID from `search` to `show` to read a subsection.
- On earlier releases, read the language primer offline with `hirsel explain primer` or look up a rule with `hirsel explain RULE`.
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
