# Fleet Formal Specifications and Proofs

Verification artifacts for the Hirsel Fleet per-Place move-authorization protocol
(`docs/spec/fleet.md`, `core/programs/fleet`). The nightly laws stage replays the
fresh three-host SM1 capture. Run the bounded exploration and other proofs on demand
via `python3 proofs/fleet/check_proofs.py`.

## Artifacts

- **`FleetMove.tla` + `FleetMove.cfg`**: Bounded TLA+ model of `ClaimAuth`, `ORIGIN` (O1–O4),
  Rule F1 (single predecessor per open set), concurrent `Permit` and `Continue` opens, and
  read-only settlement, checked exhaustively with TLC.
- **`FleetMoveWitness.cfg`**: TLC must reach a successful Permit CAS through `Next`
  while both permits for the predecessor are open and the losing contender is still
  in flight. **`FleetMoveNegative.cfg`** keeps the old ORIGIN epoch on a successful CAS.
  TLC checks the full negative state graph and must find only `OriginEpochMatchesHead`
  violated.
- **`FleetControl.tla` + `FleetControl.cfg`**: Bounded TLA+ model of shared controller
  election (FLT-3): the observer window and its reset rule, the progress-conditioned Adopt
  CAS, beats racing the Adopt, lost replies and deposed writers. TLC checks that at most one
  controller acts per progress epoch, that a deposed controller's write never lands after its
  successor's, and that every Adopt replaces exactly the head its window watched.
  **`FleetControlWitness.cfg`** must reach a successful Adopt. **`FleetControlNegative.cfg`**
  checks the pair alone (`expect_progress = None`) and must violate only
  `AdoptReplacesWatchedHead`. The law `fleet_control_election_laws.hirsel` drives the
  same election loop against the S3 simulator.
- **`TraceFleetMove.tla` + `TraceFleetMove.cfg`**: TLC NDJSON trace-validation wrapper checking
  SM1 traces (e.g., `sample_trace.ndjson` or traces exported from `std.sim.trace`) against
  `FleetMove`.
- **`fleet_move.qnt`**: Quint model of the same protocol for randomized invariant verification
  and ITF model-based test generation (`quint run --mbt --out-itf=...`).
- **`FleetMoveVeil.lean`**: Veil (Lean 4) all-`N`, unbounded-epoch inductive fencing proof over
  uninterpreted `type node`, discharging all 7 safety properties and 8 inductive invariants via
  `#check_invariants` and cross-checked against bounded TLC.

Hirsel and TLC cap the open permit set at two. Veil allows an unbounded open
permit set and checks fencing without relying on that cap.

## Running

External tools live outside the repository (`~/.local/opt/fleet-formal` for TLC/CommunityModules/Quint
and `/tmp/ref-veil` or `$VEIL_DIR` for Veil). `proofs/formal_tools.py` pins each: the TLC and
CommunityModules jars by sha256, Quint by version and npm integrity, Veil by commit. The nightly
`fleet-proofs` board job runs `--only all`:

```sh
python3 proofs/fleet/check_proofs.py --only all
python3 proofs/fleet/check_proofs.py --only tlc
python3 proofs/fleet/check_proofs.py --only trace
python3 proofs/fleet/check_proofs.py --only trace --trace-from-tests tests.json
python3 proofs/fleet/check_proofs.py --only quint
python3 proofs/fleet/check_proofs.py --only veil
```
