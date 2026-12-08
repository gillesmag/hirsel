# Simulation filesystem

`mount` starts serving an image (for example, `new()`) on a fresh `Dir`
with no injected faults. The port is charged to the caller; the server runs
on its own explicit task budget. Finish using the directory and its file
handles before joining the task. The server returns the image and closes its
port at run quiescence; the old handles cannot reach a later mount.

`power_cut` joins that task and applies `crash` with the supplied plan. Mount
the returned image to inspect what survived. For I/O faults or a cut while an
operation is in flight, use `provide.dir` and the lower-level `serve` variants.

`host.sync` makes the current file bytes and length durable. `host.sync_dir`
makes the direct children of that directory durable. `crash` recovers the
durable state, the prefix of later file changes selected by the plan, and a
subset of the name changes inside that prefix. Directory entries point to
inodes, so saving a name and saving the bytes it names are independent.
Live entries, version history, `NameChange` leaves and `IoEvent` name maps use
exact byte names. A text path and byte component address the same entry when
their bytes match. Only diagnostic receipt paths are rendered as text: a path
that is not UTF-8 is `bytes:` followed by its full path bytes in hexadecimal.

A name change is a create, `mkdir`, remove or rename that no `sync_dir` of
its directory has made durable. `crash` first picks its cut and tears the
pending writes. Then, if any name change lies at or before the cut, one
`pick(3)` keeps none of them, all of them or a subset, and a subset takes
one `pick(2)` per change in operation order, keeping it on 1. A rename is
one change: both names move or neither does. A change is dropped all the
same when a name it touches no longer holds the inode it held when the
operation was issued, as when a rename's source was created by a change
the cut dropped. So a later change can survive without an earlier one, and
keeping all of them gives the image of a plain prefix cut. With no pending
name change a crash draws nothing more. `name_changes` returns each change
the last `crash` reached, in operation order, as a `NameChange`: the leaf
names it removed (`from`) and installed (`to`), and whether the image kept
it.

A plan applies faults by the zero-based order in which the server takes
operations, excluding release notices. `Eio` refuses the operation.
`SyncUnknown` reports EIO and uses the plan to decide whether the barrier
took effect. Closing releases the file and its lock even when close reports EIO.

`Corrupt`, `Misdirect` and `LostWrite` acknowledge a nonempty write.
`Corrupt` flips one bit in the written range. `Misdirect` leaves the
intended range alone and writes the original bytes to an adjacent range in
the same file. `LostWrite` leaves the old bytes and length in place.
Reads and stats see the damaged version. The image keeps the intended
bytes separately, and sync and crash retain the damage with its version.
Later successful writes update both versions.

`Rot` damages bytes at rest. Before serving a request, the server draws
`sim.world.rest_fault` once if the plan's rot chance is nonzero and the site
has no scripted fault; a scripted `Rot` at the site needs no draw. On a rot
it picks one byte uniformly from the durable bytes of the files that have a
name, then one of its bits, and flips that bit in the bytes the disk
presents. The request is then served as usual. The flip is in the durable
version, so every later read sees it and `crash` keeps it; only a later write
of that byte hides it. A newer, unsynced version of the file presents the
flip too unless it has rewritten the byte. An image with no durable file byte
draws no byte and does not rot. A rot sends one receipt: `op` `"rot"`, the
inode and path, the byte offset as `at` and `landed`, `len` 1, `fault`
`Some(Rot)` and outcome `Rotted`. No `Undelivered` receipt withdraws it.

A write on a `Durable` or `Direct` handle has two events (docs/spec/core.md,
Host files). Its bytes are readable once the server takes it. They are
durable once its success is delivered, and a crash then keeps the whole
write. When the write is refused with `Eio`, or its success is never
delivered, the bytes stay readable and the image records the write as
pending. A `sync` of the file or a later successful write on a durable
handle of it makes a pending write durable. `crash` tears a pending write
instead of cutting it whole: after its cut pick it calls `sim.fs_disk.tear`
for each pending write, in inode order and then issue order, which keeps a
drawn subset of the write's 512-byte sectors over the bytes the cut kept.
Pending records are charged to the simulation's memory budget. Exhaustion
fails the run rather than losing a write. With no pending write, no sector
choices are drawn.

`torn_writes(fs, mut out)` appends one `Torn` receipt to `out` for each
write the last `crash` tore. Each carries the serve and site of the write, its range, and a
`sim.world.Tear` naming the candidate extents and the extents kept. Its
`path` is the file's name after the cut, empty if the cut kept none.

`serve_tapped` serves like `serve` and also sends a `sim.world.Receipt` on
its tap for each fault it delivers and each damaged read it answers, before
the reply. A receipt names the serve (`mount`, counted per image), the fault
site, the operation, the inode and its path, the requested range and, for a
write, where its bytes landed, plus the image's operation count and crash
count for ordering. `Refused` is an Eio refusal, `Barrier(advanced)` a failed
sync, `Acknowledged` a damaging write, and `DamagedRead` a read or stat whose
answer differs from the intended bytes, reported once per inode version per
serve. When a reply that would show a fault is not delivered, an
`Undelivered` receipt for the same site follows. `Persisted` follows an
`Acknowledged` write on a `Durable` or `Direct` handle, and a sync that
advances a file holding write damage: that reply made the damage durable.
A `Refused` receipt for a write on a durable handle carries the range the
refused write left readable. Receipts are for test
oracles; the server never reads them back. `receipts_dropped` counts
receipts the server could not send because the tap was full or closed.

Use `serve_observed(mut fs, mut out, mut plan, c, take port)` to append
successful file changes, file syncs, renames and directory syncs to `out`
in serving order. Renames and directory
syncs include the directory's current names and their inode identities.
A failed sync does not enter this trace, even if its persistence outcome
is unknown to the caller. The server returns when the mount closes.

`serve_tapped_gated(mut fs, mut plan, c, take port, take tap, take gates, ops)`
serves like `serve_tapped` and accepts `ServeGate` commands (`ArmStop(after,
scope, fired)` and `Disarm`) on `gates` to freeze the mount before served op
`after` within `GateScope` (`AllOps`, `WriteOrBarrier`, `BarriersAndRenames`,
or `SyncDirs`, covering `rename`, `sync`, and `sync_dir`), replying `Closed`
to op `after` and later ops, signaling `true` on `fired`, and publishing
cumulative `GateCounts` to `ops`.

Send `Unmount` and issue a directory operation to wake the port. The server
returns its image before applying that operation. Old handles see a sealed
port. Other nodes and their clocks keep running. Apply `crash` to the returned
image before mounting it again to simulate power loss.
