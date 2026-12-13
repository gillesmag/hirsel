# Core & stdlib vs SOTA baselines

45 cases compare Hirsel's `core`/`std` against the strongest pure-Rust or C-backed
crate already in the root `Cargo.lock`. Each case runs as a child process per arm, with the
same corpus and the same fold over the outputs:

- `hirsel/`: the Hirsel arm (`core-std-hirsel`), built `--backend llvm --release` by the pinned
  compiler.
- `rust/`: the SOTA arm (`core-std-sota`), built with cargo from vendored crates. CRC32C and the
  WebSocket mask are short inline Rust, as the audit specifies.
- `cases.json`: lists each case with its baseline, starting `iters`, target ratio, tradeoff tag
  and parity oracle.
- `corpora.py`: writes the corpus files into the kit. `fixtures/crypto.json` holds the signature
  and key fixtures.

Every case prints `READY`, waits on a gate byte, runs `iters` iterations, prints `DONE <ns>`, and
ends with `RESULT <iters> <bytes> <checksum> <extra>`.

Before a pair is parity-checked or scored, each arm must time exactly one positive READY/DONE
region, print all four RESULT fields, and run the configured `iters`, and both arms must report the
same RESULT bytes. A pair that fails invalidates its own row only.

The kit build (`root//bench/perf-canary:board-core-std`) refuses a kit whose arms disagree.
Checksum cases must match exactly. A case whose output bytes differ by design is checked against
an independent decoder:

- zstd and gzip output must decode with libzstd or Python `gzip` back to the corpus.
- JSON writer output must be `json.loads`-equal.
- WebSocket frames must be equal byte for byte.
- Float text must round-trip through Python `float`.

The nightly perf board times both arms in each pair. It reports Hirsel/SOTA as `wall` and
renders the head ratios on PERF.md under "Core & Stdlib vs SOTA Baselines".

To run locally against a built kit:

    python3 bench/core-std/core_std_bench.py check KIT
    python3 bench/core-std/core_std_bench.py measure KIT --out WORK --samples 5

Both take `--only ID...`; an empty, unknown or partly unknown list is refused. `check` and `measure`
print the executed count and every invalid row, and exit nonzero when any row is invalid.
