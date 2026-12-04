# Structures

Five data structures, each written natively in Hirsel and as a matched
safe-Rust twin, driven through the same operations:

| Structure | Design | Cases | Full size |
|---|---|---|---|
| `hashmap` | open addressing, linear probing, multiplicative hash, max load 7/8, backward-shift delete | `get_hit` `get_miss` `insert` `mixed` `churn` | 2,000,000 |
| `heap` | array binary min-heap, hole sifts, Floyd build | `hold` `replace` `push_random` `pop_all` `merge` | 3,000,000 |
| `unionfind` | one i32 array (root holds -size), union by size, path halving | `find_deep` `random_unions` `percolation` `kruskal_small` `mixed_small` | 4,000,000 |
| `btree` | CLRS B-tree, minimum degree 16, inline entries, arena nodes with a free list | `get_hit` `insert_random` `range_short` `delete_random` `mixed` | 4,000,000 |
| `radix` | path-compressed byte trie, sorted child arrays, subtree counts, arena with free list | `insert` `get_hit` `get_miss` `longest_prefix` `prefix_count` `autocomplete` `scan` `remove` `mixed` `churn` | 1,500,000 |

The specifications and the workload generators (key streams, operation mixes,
checksum and verify folds) follow the demodin-eval upstream prompts and driver;
both programs reimplement them, nothing is vendored, and neither uses FFI,
`unsafe`, SIMD or prefetch hints.

- `hirsel/`: `support` (driver helpers and the gate), one module per structure
  with its cases, `main` dispatching `<structure> <case> <n> <gate>`.
- `rust/`: the twin, `structures.rs` plus one module per structure; same CLI
  (`<gate>` is a path or `free`).
- `structures_bench.py`: `prepare`, `check` and `measure`.

## Correctness

Each case returns `RESULT <ops> <checksum> <verify>`: the checksum folds every
operation's result and `verify` walks the final structure (full scan, sampled
lookups, edge keys, structure-specific probes). `check` runs every case at
n = 1, 17 and 100000 and requires Hirsel and Rust to agree. Radix also compares
both arms to signatures generated independently by the upstream C reference.
Use `check --only radix` to run just these cases.

Radix accepts keys of 0–255 bytes, including embedded zeroes. The cases exercise
shared-prefix misses, prefixes ending inside compressed labels, listing in
unsigned byte order, subtree counts after splits and merges, and caller-owned
buffers. Autocomplete returns at most eight values. Churn seeds at most 16,384
keys and draws operations from a pool of at most 32,768 keys.

```
python3 bench/structures/structures_bench.py prepare --out <dir>
tools/capped python3 bench/structures/structures_bench.py check --out <dir>
```

## Rows

`measure` runs from `<dir>` alone, so the directory is what goes to a Boat VM;
both arms of every row run on the same VM.

- `structures/<structure>/<case>/100k`: `instructions:u`, gated. Each timed
  region prints `READY`, waits for a gate byte, runs only the operation loop,
  prints `DONE <ns>` and waits again; perf counts only between the two bytes.
  Pass `--cycles` to collect user cycles alongside instructions.
  Most cases time one region per run. Cases that rebuild their structure
  between timed rounds time several (`MULTI_ROUND` in `structures_bench.py`,
  e.g. 20 for `unionfind/kruskal_small`); `check` and every consumer refuse a
  run with any other region count.
- `structures/<structure>/<case>/full`: summed op-loop wall time at full size,
  median of interleaved samples. A trend row, not gated.
- `structures/<structure>/layout`: bytes per entry at full size. Hirsel counts
  logical sizes from `bytes[T]` and `charge.seq` (no padding); Rust counts
  `size_of::<T>() * capacity` (including padding). Radix includes the node
  arena, free list, and retained capacities of owned labels and child arrays.
  These are layout counts, not RSS or allocator overhead.

Every row reports its own Hirsel/Rust ratio; there is no geomean.

The performance controller uses the Structures producer in
`bench/awfy/perf_suites.py` to acquire the expected workloads and publish each
qualified result.

Set `HIRSEL_BRIEFS` to the operations checkout to dispatch a remote run.

```sh
"$HIRSEL_BRIEFS/tools/boat-dispatch" --ttl 3600 structures <dir> \
  "python3 structures_bench.py measure --out . --perf 'sudo -n perf' --cpu 1" --fetch structures.json:<local>
```
