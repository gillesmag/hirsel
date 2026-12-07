# Lean proofs

`hirsel lean extract MODULE --inputs MANIFEST --store DIRECTORY -o FILE -- FUNCTION...`
checks a CorpusManifest and emits Lean for the listed functions and their explicitly
listed, same-file dependencies, with the types they name from any file of the module.
Constructors resolve only to the extracted file's types. `noalloc` is accepted and
ignored: it is an allocation property, and the model does not track allocation.
The extractor joins syntax spans with checked CoreIR.
Unsupported instructions, finalizers, indirect calls and unmodelled host operations
refuse extraction before it replaces the output.

Use the same arguments with `hirsel lean status` to compare the current extraction with
a saved file. Different bytes or a missing file report `stale` with exit status 0.
`hirsel lean probe` takes one or more full definition paths after `--` and runs the same extraction over each
function and the functions of its file it calls. It lists every refusal, not just the first:
excluded operations, types with no Lean type, and calls with no Lean binding. Extraction's
report lists them the same way. A probe with no refusals extracts.

Pass the built `hirsel` and `hirsel-core-contract-eval` binaries to the opt-in suite.

```sh
python3 -I -B tools/lean/check.py --hirsel PATH --evaluator PATH
```

The suite uses the Lean and Lake version in `lean-toolchain`, the same as `proofs/core-ir`, and
`lakefile.toml` turns every warning into an error. `Statements.lean` restates the full type of each
headline theorem below and proves it by the theorem, so a weakened or removed theorem fails the build. `.github/workflows/lean-extract.yml` runs it on the built `hirsel` and evaluator: in Linux CI when an extracted source, the extractor, the evaluator or these proofs change since TESTED, and in Linux full every night regardless. It generates the Lean
definitions in scratch space under `~/.cache/hirsel/lean` by default. Use `--scratch`
to choose another directory outside the checkout. The suite requires Lean, Lake,
and evaluator output for all three comparisons.

The proofs apply to the extracted definitions. The evaluator comparisons test the
extractor and its prelude against Hirsel:

- **Triggers.** Five theorems cover stale attempts, the next issued attempt, and
  stability of terminal outcomes over arbitrarily long committed histories. They
  cover the trigger operations exercised by `check_trigger_model`. `Store.lean` names
  the transaction and codec assumptions. `request_cancel` is `read`, the client queue's
  `withdraw` and the extracted `mark_cancel` (`TriggersCancel.lean`). `withdraw` scans the
  ready table in key order, which the store model lacks, so it stays outside; assumption
  Q1 is that it writes only that table. The simulator, scheduler, and host effects
  stay outside the proof.
- **Ordered maps.** The extracted read-only operations preserve the projected root
  across any number of snapshots. The model retains the tree contents and root
  metadata. Holder counts, allocation charges, capacity and ownership-sensitive
  update operations are outside this projection.
- **History register.** The extracted `store@1/history/history_claim_same` predicate
  requires the candidate length when there is no saved origin. A saved origin adds
  the 65-byte frame to that length. The no-origin proof also checks the prefix.
  The evaluator compares the saved spans, slices, tail, and a single-byte edit
  to the saved origin. Object transport and retries stay outside the proof.
