# Hirsel decisions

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
