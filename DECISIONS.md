# Hirsel decisions

- **2026-12-08 · 01-F2.** `f::[T](args)` fixes a named function's type slots; `f[i](args)` indexes and calls.
  Explicit and inferred calls to the same instance share a key. PROG-9 `0x03` encodes header-occurring slots first,
  then phantom slots in declaration order, and only dictionaries for written bounds. Readers refuse `0x02`.

- **2026-12-08 · 01-F4.** Value names are lexical: a later local may hide an earlier binding, module value or prelude function.
  Its initializer sees the old environment; simultaneous parameter and pattern bindings remain unique.
  Shadowing changes lookup, not the identity, loans, destruction or debugger location of either binding.

- **2026-12-08 · 01-F5.** A type declaration may assert `plain`, `inert`, `noalloc_drop`, `packed` or `streamable`.
  The compiler proves each from the independently derived type summary for every instantiation its written constraints allow.
  A true assertion changes no bound, layout or dictionary; a false one refuses the declaration.

- **2026-12-06, lane 9387 (V-04).** A collection removes every asset generation that is not named by the host's root set (`catalog_roots` names each deploy's `assets`, and also its `old_assets` while recovery may still select OLD: Preparing, ColdInstalling, Pending, Undecided), not held by a live child of this launcher (dedicated while its process lives, or packed while the pack host starts or serves it), and not staged since the fence. It also removes every blob that no kept generation or pending staging names, and every `.stage-*` and `.part-*` temporary that no pending staging writes. Deleting a group's asset roots on Delete is moot: nothing is written into a workdir. Reversible by reverting the sweep; no persisted format changes.
- **2026-12-06, lane 9387 (VC-04).** A start serves its staged assets by the launcher handing the child its own generation's `tree` directory (dedicated children at fd 12 via `HIRSEL_ASSETS`, packed children by `SCM_RIGHTS` on the pack host's Start), and a read-only Dir grant whose first component the tree holds opens only in that tree (never the workdir); with a tree, a relative grant naming `..` is refused, and an absolute path skips the tree. This replaces the workdir link, so nothing is written into the workdir and concurrent starts of different releases never share a link. It departs from the 9387r review's "sub-grant per root" wording: one tree descriptor serves a grant at, under or above a staged root, including a nested root (`pub/dist`) under a `pub` grant. Describe and Preview get no tree, and Prepare needs none because its store is isolated. Reversible by reverting the handoff and the `open_read_only` lookup; no persisted format changes.
- **2026-12-02, lane 30134.** Restart the watched bind reader after a failed `live` call and validate each subsequent probe against the latest committed Store snapshot. Reversible by reverting the worker and its budget accounting.
- 2026-12-02 (30129). `hirsel.10` adds optional trace context with the standard four-byte option tag. Reversing the layout requires another Wire revision.

## 2026-11-30 AWFY cap after the 3890 cuts

- **11-30 05:52Z (S&R, lane 3890).** Main grew to 524,832 B at e7ee613d (parallel landings after 3882's fixed base: 7b0371a7 cause slab +784, 3886's 0e883714 port teardown about +9 KB). Lane 3890 landed four cuts: 19f9cc5d −1,424, bb37283a −464, 09ad7d12 −7,336, c93e7f63 −888, for −10,112 B, to 514,720 B.
- The remaining 1,200 B over 513,520 is on common paths the spec requires: generation-keyed wakes and original timer claims (packing.md PACK-18), and prepaid operand capture (packing.md PACK-9.7, failure.md:40). It is an aggregate ELF delta, not priced per guarantee.
- **Ruling:** the cap becomes **514,720 B** inclusive, main after the four cuts. This is the same basis as the 03:21Z keyed-scheduler and 8928296f lease/path rulings. Every slice from now on must be ≤ +0 B against its matched parent; growth must cite a spec line and be attributed by adjacent pair.
- Reversible: yes. Pricing each guarantee separately (an unmeasured ~1.2 KB) is open to any later size lane; a cut that lands lowers the cap to the new tip.

## 2026-11-30 runtime crate-split size cap

The original-14 AWFY split gate requires the stripped candidate ELF to be no
larger than its matched parent and at most 513,520 bytes. The first
ruling raised the ceiling to 504,584 bytes, adding 3,720 bytes for the bounded
unwrap display introduced in `73f0d836`. Lane 3882 measured 513,816 bytes on that commit's
parent and 517,536 bytes with the size-optimized renderer. Both arms verified
all 14 workloads and reproduced the stripped ELF on link replay.

The second ruling adds 5,872 bytes for the keyed scheduler introduced in
`966b2c78`. The common dispatcher checks task generations and original
timer registrations before claiming a wake. Lane 3882 measured 519,248
bytes on `7a1a0ae2` and 525,120 bytes on `6ef04d6d`, which includes the
provided-clock retirement and child-directory size cuts. Both arms verified
all 14 workloads and reproduced the stripped ELF on link replay.

The third ruling accepts the remaining 3,728 bytes of spec-required growth.
Worker-mounted root dispatch and teardown add 2,992 bytes under
[PACK-18](docs/spec/packing.md#pack-18-parked-unit-density). Carrying the named
grant's path refusal adds 736 bytes under
[CAP-4](docs/spec/capabilities.md#cap-4-entry-grants). The ceiling is the measured
513,520-byte result of applying all qualifying cuts to the fixed `2ac1a8f6`
tip. The candidate verified all 14 workloads and reproduced its stripped ELF
on link replay.

This decision applies to the crate-split gate. The P3 board keeps its own gates.

## 2026-11-30 — Store TLS refusal settings

The Store hook allowlist includes `core@1/core/TlsSetting`, the payload of the
`Settings` case in the already allowed `TlsFailure`. The
[TLS settings contract](docs/spec/tls.md#profile-settings) reports the malformed
setting on first use. The payload names the setting without granting authority.

## 2026-11-29 — Store integer helpers

Lane 3785 permits `core@1/int/div_ceil` and `core@1/int/next_power_of_two` in
the frozen Store hook allowlist. Both are pure integer helpers from the scalar
math cutover and grant no authority.

## 2026-11-28 20:05Z — Store cursor observation

Lane 3608 replaces `core@1/log/append_sampled` with
`core@1/log/cursor_reads` in the Store hook allowlist. A served call has
no observation buffer and writes no witness evidence. Detached `.hrep` replay
records cursor keys and bounds in storage it supplies before the call. Both
paths must use the same guest cursor step budget.

The 17:45Z ruling still governs `Samples`, `SampleBuffer`, `samples` and
`finish_samples`. Detached replay uses all four to allocate, fill and read
its buffer. Remove each allowlist entry in the commit that removes its last use.

The observation buffer is private to an attempt. Its layout can change
independently of the `.hrep` wire format. A change to the wire bytes must bump
the version and refuse the old format.

## Fleet

A sealed source may contend for its Place with one F1 recovery permit on the
original expected head. The source resumes serving after winning the head CAS
at the successor epoch. A restarted target may contend under its new incarnation.

Place requests and replies use pinned peer identities and incarnations. The
serving worker checks its holding tenure and head epoch. Control RPC requires
fresh controller observations even when the peers share a live Place link.
