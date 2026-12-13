# Store format

Section numbers and AP identifiers below match the references in the [Store specification](STORE-SPEC.md).

<a id="directory-frames"></a>

## Directory and shared frame layout

All integers are little-endian unless marked BE. "str" means a u16 length followed by that many UTF-8 bytes; the decoder checks the UTF-8 (`Malformed`). "bytes" means a u32 length followed by the bytes.

### 2.1 Frame (every file is a sequence of frames)

| Offset | Size | Field | Rule |
|---|---|---|---|
| 0 | 2 | kind u16 | 0 is invalid |
| 2 | 2 | flags u16 | bit 0 = MUST; bit 1 = Zstd1, allowed only on a PAGE or BLOB frame in a class-3 or class-4 pack ([Zstd1 frames](#zstd1-frames)); bits 2–15 must be zero. Any other bit is `Flags`. |
| 4 | 4 | len u32 | payload length; above the kind's limit (§2.7), or above `UNKNOWN_LIMIT` for an unknown kind, is refused before any allocation |
| 8 | 8 | check u64 | xxh3-64 (seed 0, default secret) of the 33-byte binding `identity[16] ‖ role u8 ‖ seq u64 LE ‖ offset u64 LE`, then bytes [0, 8) of this head, then the payload. A mismatch is `Checksum`. |
| 16 | len | payload | decoded exactly; bytes left over are `Malformed` |

**The binding.**
- `identity` comes from the file's HEADER. For the HEADER frame itself, it comes from that HEADER's own payload, which is then compared with the manifest's (L19).
- `role` and `seq` are the file's: from its name for segments, packs and END files, and the HEADER's `seq` (the generation) for MANIFEST.
- `offset` is the frame's first byte in its file.
- So a frame is valid only in the one place its writer put it: a copy from another store, another file or another offset fails its check.
- Copy-forward (§3.5) recomputes the check of each node it moves.

**Checksum.**
- xxh3-64 is fast on short inputs. The frame check hashes the file identity, role, sequence, and frame offset with the header and payload so it detects misplaced frames.
- - It is the checksum of the compiler store and the tape, so the project has one checksum.
- Detection is probabilistic: about 2⁻⁶⁴ per damaged frame (E4).
- It is library code: `std.check` (E7), not a core operation.

<a id="frame-kinds"></a>

### Frame kind registry (§2.7)

| Kind | Frame | File or role | MUST | Payload limit in bytes |
|---|---|---|---|---|
| 0x0001 | HEADER | First frame of every file | 1 | 56 |
| 0x0011 | COMMIT | Journal | 1 | 16,777,280 (AP1a, AP4a) |
| 0x0012 | END | Journal end file | 1 | 8 |
| 0x0013 | FORK | Journal | 1 | 281 (AP19) |
| 0x0014 | COMMIT_ZSTD1 | Journal | 1 | 16,777,280 (single-segment Zstd1 frame of a `0x0011` COMMIT payload, `1 ≤ logical ≤ 131,072`, `wire < logical`, `wire ≤ 117,964`, `flags = 1`; §2.7 Format-25 kind) |
| 0x0021 | PAGE | Data, inventory and Tiered data packs | 1 | 8,384 (AP3) |
| 0x0022 | BLOB | Blob and Tiered blob packs | 1 | 16,711,688 (AP8) |
| 0x0023 | PACK_INDEX | Tiered packs | 1 | 1 MiB minus the 16-byte envelope (§13.1) |
| 0x0031 | MANIFEST | MANIFEST | 1 | AP4a |
| 0x0040 | CLAIM | CLAIM entry after LINK | 1 | 24 |
| 0x0070 | FENCE | MANIFEST | 1 | 4 |
| 0x0071 | RESTORE_ORIGIN | Restored MANIFEST | 1 | §15.3 |
| 0x0072 | HORIZON | MANIFEST of a Place with a window | 1 | 11,978 (STORE-SPEC §12.6) |
| 0x0073 | BASES | Base-index chunk, role 18 | 1 | 6,586,376 |
| 0x0074 | RETIRED | Retirement receipt, role 19 | 1 | 6,144 minus the HEADER and frame envelope |
| 0x0075 | BASE_SIG | Signed Place base MANIFEST (§15.3) | 1 | 1,024 |
| 0x0076 | GENERATION_HEAD | Directory generation-head marker `GEN-<g>`, role 20 | 1 | 128 |
| 0x0077 | SWAP_RECEIPT | Swapped generation MANIFEST, role 1 | 1 | 275,576 |
| 0x0080 | Export stamp | EXPORT | 1 | 200 |
| 0x0081 | Preparation metadata | PREPARED | 1 | 1,048,832 (AP1b) |
| 0x0082 | Catalog delta | PREPARED | 1 | 2,097,480 |
| 0x0083 | Inventory | PREPARED | 1 | 20 |
| 0x0084, 0x0085 | Prepared rows, activation rewrites | PREPARED | 1 | 16,715,784 |
| 0x0086, 0x0087 | Metadata, entry op | ROUND | 1 | 1,048,832 and 16,715,784 respectively |
| 0x0088, 0x0089 | Metadata, step | STEPS | 1 | 1,048,832 and 16,715,784 respectively |
| 0x008C | Round history (v2, with read provenance) | SCRUB | 1 | §11.17 |
| 0x008B | Migrate source map | PREPARED | 1 | 1,048,832 (§13.10a) |
| 0x0090 | MARK | CHECKPOINT entry after LINK | 1 | 8,213 |
| 0x00A0 | HEAD | Head object after HEADER | 1 | 136 |
| 0x00B0 | LINK | Entry after HEADER | 1 | 24 |
| 0x00C0 | LOCATE | CHECKPOINT entry after MARK, or locator chunk | 1 | 1 MiB |
| 0x00D0 | AUTHORITY | Head after HEAD | 1 | 64 KiB |
| 0x00E0 | ORIGIN | Head at epoch 2 or higher, after AUTHORITY and any ATTACH | 1 | 49 |
| 0x0100–0x0105 | ATTACH, INDEX, TERM, REG, XINDEX, FOOTER | Head and host stream objects (§12.11.2) | 1 | 528, 727,480, 32, 1,048,576, 16,777,216 and 32 respectively |
| 0x0020, 0x0030, 0x0050, 0x0060 | Reserved | Never assigned to new frames | — | Extension rules below |
| 0x0110, 0x0111 | Retired (format 21's archive head and index) | Never assigned to new frames | — | An unknown kind |

<a id="directory-recovery"></a>

### Directory recovery and installation (AP21)

A Directory checkpoint carries the little-endian envelope word `0x58444943` after the pack-list pointer, followed by the index pack sequence (u64), root offset (u64), width (u32), and SHA-256 digest (32 bytes). Genesis encodes the four root fields as zero. The decoder refuses the earlier MANIFEST envelope with `Unsupported`.

The immutable index pack starts with a role-3, class-2 header. Its final 88 bytes name the frame table and the pack table, in that order. Each table reference consists of an offset (u64), a width (u32), and a SHA-256 digest (32 bytes). Both tables use nodes with a level byte followed by up to 32 rows in increasing key order. A branch row stores the largest key in its child (u64), and the child's offset, width and SHA-256 digest. Each child precedes its parent. A level-zero frame row stores the stamp, pack and offset (u64 each), logical and wire payload widths (u32 each), logical checksum (u64), class (u8) and SHA-256 digest of the 16-byte frame header and wire payload. Each leaf row ends with an ownership record's offset (u64), width (u32), and SHA-256 digest. The ownership record precedes its leaf and contains the stamp (u64), resident image charge (u16), outgoing and incoming counts (u32 each), then the child stamps and parent-page stamps (u64 each, preserving multiplicity). MANIFEST supplies the separate holder and list edges so reopening can assign fresh pin serials. The manifest authenticates the root extent, and each selected extent authenticates the next. A pack leaf row contains the sequence (u64), the 29-byte inventory row (including class 2 for list packs), and a reference to its member extent. Each member contains its offset (u64), logical and wire payload widths (u32 each), logical checksum (u64) and stamp (u64). Members appear in physical offset order. The index pack itself has no inventory row. An online scrub beginning on a recovered generation leases the index and reads the member extent of each pack as it reaches that pack. The offline scrub walks both tables and checks every indexed frame before reporting a clean checkpoint.

**Indexed lazy cold-open (Directory).** When a normal Directory writer open selects a MANIFEST with a non-zero checkpoint index root (`0x58444943`), has no repair sources, no evolution open, no pending `deferred_frees`, no Tiered collections or direct-BLOB packs, and no `"hirsel.publications"` system table, AP21 authenticates the selected MANIFEST, the checkpoint index root, the metadata list trees (`packs`, `lineage`) through the frame table, and each holder's top-level `CollectionMap`, `catalog`, `streams`, and `keyed` roots while leaving individual collection subtrees cold (`ColdPage`) and deferring full frame/membership ownership hydration until the first write, cut, fork, pin, projector pass, or schema publication. When the recovered live journal replay tail is non-empty, AP21 replays the tail commits directly over the lazy checkpoint trees, paging in and SHA-256-authenticating only the checkpoint pages touched by the tail commits while keeping untouched checkpoint subtrees and BLOBs cold (`ColdPage`/`ColdBlob`) until accessed or hydrated. Every cold read authenticates each traversed index node and data page or BLOB on demand by SHA-256 against the manifest's checkpoint root before decoding, refusing a damaged page at its own `(file, offset)` without disturbing intact leaves. Repairing opens, Tiered stores, prepare/export (`open_export`), prepublication/leased cuts, `check`, and offline scrub run the full AP21 walk below.

**AP21. Validate the selected graph and resolve live edges by location.** A parsed MANIFEST and the pages decoded from its files are a **validated inventory and live graph** only after steps 0–4. Every consumer takes that validated value or a projection of it, never the raw MANIFEST fields:
- writer open, which builds the trees and the location table from it (step 5);
- a follower, which attaches the holder roots for entry replay, with packs resolved through the checkpoint's LOCATE rows (§12.2, §12.5);
- cleanup's retirement, which removes only files in the AP21 step 7 removal set after O1 has selected the MANIFEST and both slots hold its bytes durably;
- an install's pre-activation check (§11.1 T10), which runs steps 0–4 over the private packs it wrote and the prospective MANIFEST, before the rename and before activation, with NEW's limits, taking the installed generation's packs as settled (below);
- the prepare opener (§3.5a), which runs steps 0–4 over the EXPORT's captured MANIFEST and packs before it replays the export prefix, and removes nothing.

`page_layout.decode` checks one payload. Location, frame identity and class belong to this procedure. The opening task runs it before the writer serves any call, so the paused writer starts from the validated value and keeps it current only through its own cuts (AP16). No reserve, plan or hand-off state is built.
0. **Resolve the metadata trees and validate their packs.**
   - **Bound each read before making it.** For each PagePtr a list read follows, first require `len` ≤ 8,384, and require `offset` + 16 + `len` ≤ the file's length by checked u64 arithmetic (`Corrupt(Malformed)` otherwise). Only after the read do AP20's five checks confirm the target, and the streamed PAGE-head confirmation (T12, below) still follows.
   - Resolve the `packs` root by exact location with AP20's five checks, reading only that frame (16 + `len` bytes at `offset`), and require its stamp below `next_stamp`. Decode the page (AP3), apply the order rule, and follow its branch edges the same way. Each read is one PAGE frame, at most 16 + 8,384 = 8,400 bytes (8,384 is the payload limit).
   - Check every row's shape (AP14) and strict seq order within each list, across leaves as within one.
   - Let L be the listed seqs and C the distinct class-2 seqs the metadata roots reach. Require L and C disjoint, and every seq of L ∪ C below `next_pack` (`Corrupt(Malformed)` otherwise). This happens before any removal and after O1 has selected this MANIFEST.
   - **The file then confirms the pointer reads (T12).** Each reached list page enters, by stamp, the one reached-stamp table that step 3 also uses for data pages. A stamp reached at two locations, in either graph or across them, is `Corrupt(Malformed)`, and one location reached twice is marked once (each list keeps its own strict row-order traversal). The table's entries are grouped by file and sorted by offset.
   - Then stream each pack of C once, front to back, through a fixed 65,536-byte chunk buffer, with the checksum state carried across chunks. Check its HEADER and every frame as step 2 checks a listed pack's: retired kinds, wrong-class kinds, unknown MUST, stamps below `next_stamp`, and §2.7's extension limits, `UNKNOWN_LIMIT` per frame and `UNKNOWN_ROOM` per file, so a skippable extension larger than one PAGE read is still checked in chunks. Record each PAGE head's offset, and merge those offsets with the file's reached offsets: every reached offset must be a PAGE head that the stream visited (`Corrupt(Malformed)` otherwise).
   - Sum the file's PAGE payload bytes, which is its `bytes` for selection (AP16). Only reached pages are decoded.
1. For each Memory pack read the whole file. Section 13.7 governs Tiered packs. Bound a Memory read at 72 + `frames` × (16 + the class's payload limit: 8,384 for class 0, 16,711,688 for class 1) + `UNKNOWN_ROOM`, by checked arithmetic (V2). Check its HEADER.
2. Frame-check every frame. Refuse a retired kind (`Unsupported`) and a wrong-class kind (`Corrupt(Kind)`). For every PAGE and BLOB frame, read its stamp and require it below `next_stamp` (`Corrupt(Malformed)`), whether or not the frame is live. Index the frames by offset. Check `frames` and `bytes` (AP14).
3. Resolve each MANIFEST root by its PagePtr, by exact location, with AP20's five checks. Decode that page (AP3) and resolve its owning edges the same way: branch children, map-leaf collection roots, and BlobRefs (AP8). Apply the order rule to each page edge (AP20). A page reached twice by one location is one page, shared. A stamp reached at two locations, in the data graph or across it and the list graph (step 0's table), is `Corrupt(Malformed)`.
4. Frames not reached are dead. They are never decoded beyond step 2, and their edges are never followed, so a dead frame may repeat a live stamp or name a retired pack.
5. Build the `Arc[Page]` values children first, then attach every branch and pin root. Then rebuild the location table and the pack inventory from the validated graph (AP16): one record per reached stamp, the `live` and `bytes` of each pack of L and C, and the carried removals defined by AP16 when applicable. Then replay the journal (§3.4, in the order below).
**Open order (AP21, §3.4).** The steps run in this order. A failure ends the open, and nothing that comes after the failing step runs:
0. **Options.** Apply §3.4 step 0 and AP1’s first HEADER check for an existing Directory Store before LOCK. Step 2 resolves the frame limit for the journal floor.
1. **Lock.** Acquire the Directory writer lock (§3.4 step 1).
2. **MANIFEST.** For genesis, check AP15's floor using AP4a's selected frame limit before writing AP14's fields. Otherwise read both redundant manifest slots (`MANIFEST.a` and `MANIFEST.b`; there is no single-`MANIFEST` legacy fallback). Each slot over `MANIFEST_LIMIT` is refused before decoding. Validate each present slot's HEADER, MANIFEST, and any FENCE, selecting the valid slot with the highest monotonic `generation`. If one slot is corrupt or missing, fall back cleanly to the valid sibling; return `Corrupt` only when every present slot fails validation, or `Io(NotFound)` when neither slot exists. A requirement the opener does not support ends the open here. Resolve AP4a's recorded limits and check AP15's floor before O1 or cleanup.
3. **O1.** Sync the selected directory entry (§3.4 step 2b). When the slots differ, keep the selected slot's exact bytes for step 7.
4. **Validate.** AP21 over the selected MANIFEST and its files (indexed lazy cold-open when eligible, or steps 0–4 in full otherwise). A failure is `Corrupt`, `Dangling` or `Unsupported`, and nothing has been removed.
5. **Rebuild.** AP21 graph step 5, from the selected MANIFEST (attaching resident roots or cold collection pointers with deferred checkpoint ownership on a lazy cold-open). Keep temporary allocation and inventory private.
6. **Journal.** Run §3.4 step 5's bounded segment scan and replay in order, with the segment fences, END, successor `prev_end` and torn-tail decision unchanged. Collect J (§3.5) from each accepted COMMIT. Validate its direct references before accepting the recovered state. A bad or missing pack behind a valid frame fails recovery, even beyond END. It cannot turn that frame into a torn tail. D6 concerns damage to the journal frame itself. U is the saturating sum of the admitted event lengths.
7. **Cleanup, from the validated base and replay prefix** (H2). Before the first removal, when the slots differed at step 2, replace the other slot with the selected bytes (`MANIFEST.tmp`, sync, rename, `sync_dir`; §3.4 step 2b). An error there is `Io(e)` and removes nothing. Erasure starts only with both durable copies. Cleanup removes:
   - `MANIFEST.tmp`;
   - every dead or temporary pack file found by streaming the store directory (`host.entries` / `host.next_entries`) in O(1) memory (a `host.ENTRY_RECORD_BYTES` (1,026-byte) entry buffer and a 64-entry sorted batch, closing `HostEntries` before unlinking each batch): every canonical `p-<seq>.tmp` (seq ≥ 1) and every canonical `p-<seq>` (seq ≥ 1) not in the validated positive inventory L ∪ C ∪ J (skipping directories, symlinks and non-canonical names). Because a normal open holds no lease, this reclaims step-6 crash orphans, carried packs whose leases have ended, and non-contiguous leftovers at or above `next_pack` in one pass;
   - every canonical `j-<seq>` and `j-<seq>.end` with `1 ≤ seq < first_live`, including either file left alone by interrupted removal. The same directory scan finds these names even when they predate `prev_first`. The two durable MANIFEST slots establish the recovery floor, and cleanup keeps every journal segment and END at or above it.

   NotFound is ignored, and any other failure (including a directory-listing `IoError`) is `Io(e)`. The open starts with an empty carried set and with no deferred segment d (AP16).
8. **Account.** Recover the exact logical account. Existing resident rows retain their grants under AP15 **Open**, including when their total exceeds the writer's new limit.
9. **Rotate** under §3.4 step 8. Restore `since` from the byte length U of the recovered events (AP15).
10. **Streams.** Recover stream state under §3.4 step 9.
11. **Tasks.** Start the journal worker. AP16 assigns cuts to the writer.

Three failures stay distinct: a validation error (`Corrupt`, `Dangling` or `Unsupported`), a capacity refusal (`Full(cause)`), and an I/O failure (`Io(e)`).
- **The prepare opener (§3.5a)** runs steps 0–4 of AP21 over the EXPORT's captured MANIFEST and packs, with the opener's own limits, before it replays the export prefix. It removes nothing from any directory. A validation failure there is the prepare's `Store(e)`, with e AP21's error.
- **NEW's private output** is validated by T10's step 2 (§11.1) and AP16 step 4: AP21 steps 0–4 run over the packs the install wrote and over the prospective MANIFEST, before the rename.
- **Settled packs at a cut.** The install's check reads only the packs its cut wrote, the seqs at or above the installed `next_pack` (a cut writes no lower seq, §2.6). A journal-only pack adopted by this cut counts as new for prepublication validation. Only an exact, already listed installed pack qualifies for its class’s **settled** check; an allocator watermark alone cannot settle a pack. Step 0 still runs in full: every list tree and every class-2 file. For a settled pack, steps 1–2 read no file: its `packs` row in the prospective MANIFEST must equal the installed inventory's row for that seq in `class`, `frames`, `payload_bytes` and `index`, else `Corrupt(Malformed)`. In step 3, an edge into a settled pack ends the descent: the pack must be listed with the edge's class (0 for a page, 1 for a blob), else `Corrupt(Malformed)`, and the installed record map must hold the stamp, else `Dangling`, at exactly the edge's place (pack, offset, length, checksum and stamp; a blob's length is 8 + `len`), else `Corrupt(Checksum)`.
  - **What it proves.** The record map holds exactly the frames the installed generation reaches, at their locations (AP16), and packs are immutable once listed. So every frame NEW reaches in a settled pack is a frame the installed generation reaches at the same place, and the bytes below it are the installed generation's bytes. Every frame the cut wrote is read and checked in full, with its edges into settled packs matched to the record map. So the install adds no byte to what an open reaches that this check has not read: a fault NEW could meet in a settled pack is a fault the installed generation already has. Such a fault is not the install's to find. Open never takes settled packs (it passes no installed generation), so its full AP21 still refuses the store at that frame (L-IX catch-up's damaged case).
  - **Cuts under an export lease.** On a Directory store, every cut made while an export lease is held runs this same check, without target limits, over the packs it wrote before its MANIFEST rename: the import pin's cuts (`keep_import`'s and each `apply_round`'s, which need the lease) and every other cut, plain checkpoints included. The installed generation includes the import pin (§3.5a "The kept import"), so its packs are settled like main's. A checkpoint writes main's dirty pages and, when it relocates a sparse pack's members whatever holds them (§2.6), import frames too, so the import pin's cuts alone would not cover the packs an install settles. With every leased cut checked, every class-0 or class-1 pack written after the export copy was read back once by the cut that wrote it, while OLD serves; packs that existed at the copy were read by the prepare opener's full walk. An ordinary checkpoint without a lease leaves its pack checks to the next open. A materialized restore (§15.3) applies the leased cut's pack checks when it folds the captured journal into a private Directory checkpoint. It checks the newly written packs before replacing the MANIFEST or retiring the journal that supplies those rows. A refused check is a cut that did not publish: the store stays open and its next cut writes the same pack seqs through `.tmp` and rename. What this leaves open is a pack that changes on disk after its one read; open's full AP21 still finds it (L-IX catch-up's settled case). An objects@1 writer's cut runs neither this check nor the install's, so this paragraph is about Directory stores.
  - **Cost.** The check is linear in the cut's output and the list trees, not in the store. A catch-up install that writes a few MiB checks a few MiB.

<a id="directory-files"></a>

### Directory files and roles (§2.2)

| File | Role | Contents | Written |
|---|---|---|---|
| `MANIFEST.a`, `MANIFEST.b` | 1 | Redundant dual-slot manifest: HEADER, then exactly one MANIFEST frame; unknown kinds per §2.7 may come before or after it, within `UNKNOWN_ROOM` (V1). Open reads both slots and selects the highest valid `generation`, falling back to the intact sibling on single-slot corruption. | Each cut writes the alternating primary slot (`generation % 2 == 0` → `MANIFEST.a`, odd → `MANIFEST.b`) via `MANIFEST.tmp`, sync, rename, `sync_dir`, then mirrors the same generation to the sibling slot via `MANIFEST.tmp`, sync, rename, `sync_dir` before retiring old packs or segments; a writable recovery that finds the slots differing mirrors the selected bytes the same way before its first removal (log@1); on objects@1 the bytes are `m-<generation>-<epoch>-<digest>`, created once and named by a CHECKPOINT entry's MARK (§12.2) |
| `j-<seq>` | 2 | HEADER, then COMMIT frames | created at open and at each cut; appended by the journal task |
| `p-<seq>` | 3 | HEADER, then NODE frames, children first | `.tmp`, sync, rename, sync_dir |
| `j-<seq>.end` | 4 | HEADER, END | created with its segment; rewritten whole (open `Write` truncates) and synced by the journal task |

<a id="header-fields"></a>

### HEADER fields (§2.3)

| Off | Size | Field | Rule |
|---|---|---|---|
| 0 | 8 | magic | `HIRSTORE`, else `Header` |
| 8 | 4 | format u32 | the format word in §11.1 AP1 |
| 12 | 1 | role u8 | 1 manifest, 2 journal segment (and an objects@1 entry), 3 pack, 4 end file, 7 the objects@1 `head`, 8 an objects@1 locator chunk, 18 an objects@1 base-index chunk, 19 an objects@1 retirement receipt, 20 a Directory generation-head marker `GEN-<g>` (0, 16, 17 and 128–255 are reserved and never assigned); must match the file's or object's name |
| 13 | 1 | authority u8 | 0 = log (unchanged for every existing directory store), 1 = objects, 2 = sim (§12.1), the same in every file of the store; a memory store writes no file. 3–255 are `Unsupported` |
| 14 | 1 | class u8 | a pack's class (0–4, AP14), equal to its MANIFEST row's class, else `Header`; 0 in every other role. Above 4 is `Header`. |
| 15 | 1 | zero | |
| 16 | 16 | identity | equal to the manifest's, else `Header` (a file from another store) |
| 32 | 8 | epoch u64 | 0, except in every objects@1 object (entry, MANIFEST, pack, `head`), where it is the creating epoch (≥ 1) and must match the object's name (§12.2); non-zero elsewhere is `Unsupported` |
| 40 | 8 | seq u64 | manifest generation, segment number or pack number (role 4: its segment's); must match the file name |
| 48 | 8 | prev_end u64 | segment only: the valid byte length of segment seq − 1, or 0 when the manifest's cut covers it. 0 for other roles. |

<a id="commit-fields"></a>

### COMMIT fields (§2.4)

| Field | Encoding |
|---|---|
| branch | u32 |
| version | u64: must equal the branch head + 1 during replay, else `Gap(version)` |
| at | u64 milliseconds |
| sections | u8 count, 1–4; each section is: tag u8, strictly ascending (the catalog never appears). Tags 0 (data) and 1 (streams) are ops u32, then ops. Tag 2 is the stream control row and tag 3 the keyed edits ([HTTP K-4](../../../docs/spec/http.md#k-4-the-store-control-extension)). No section carries a call (AP1a). |
| op | Data (section 0): tag u8: `1` inline put (`key` blob, `prior` u32 LE, `value` blob), `2` delete (`key` blob, `prior` u32 LE), `3` log trim (collection u32 BE, floor u64 BE, dropped u64 BE), `4` direct put (`key` blob, `prior` u32 LE, 64-byte `DirectBlob` locator of 8 × u64 LE). Streams (section 1): tag `1` put (`key` blob, `value` blob) or `2` delete (`key` blob), no prior, nonempty key. Stream control (section 2): count `1`, tag `1`, empty key blob, checked control value blob, no prior. |

<a id="end-fields"></a>

### END fields (§2.4)

| Field | Encoding |
|---|---|
| d | u64: a byte length of segment `seq` whose every byte was synced before this frame was written; always a frame boundary |

<a id="tree-keys"></a>

### Catalog and stream keys (§2.4)

| Tree | Key | Value |
|---|---|---|
| data, table rows | table id u32 BE ‖ `Key[K]` bytes | schema number u16 LE ‖ the `Codec[V]` bytes under that schema (D1) |
| data, index entries | index id u32 BE ‖ `Key[J]` bytes ‖ `Key[K]` bytes | empty. A `put` whose old and new index keys are byte-equal writes no entry (J1). |
| streams | stream name | terminal stream value (§2.4, AH3) |
| catalog | 1 ‖ ordinary collection name, 2 ‖ table id u32 BE ‖ index name, or 3 ‖ sequence table name | kind u8, id u32, owner u32, schema epoch u64, key schema bytes, value schemas (u16 count; each: number u16, fingerprint u64, schema bytes; ascending, retired numbers absent, next number u16), by-identity bytes, revision bytes (empty = absent). Kind 6 appends the counter collection ID (u32 LE). |

<a id="prepared-fields"></a>

### Preparation metadata (AP1b)

| Off | Size | Field | Rule |
|---|---|---|---|
| 0 | 4 | attempt count u32 | 16 |
| 4 | 16 | attempt | |
| 20 | 8 | store_hi u64 | High half of the PREPARED HEADER's StoreId |
| 28 | 8 | store_lo u64 | Low half of that StoreId |
| 36 | 8 | opened u64 | the HEADER's seq |
| 44 | 4 | branch u32 | 0 |
| 48 | 8 | head u64 | |
| 56 | 4 | next_table u32 | non-zero |
| 60 | 8 | activation u64 | |
| 68 | 4 | binding count u32 | 32 |
| 72 | 32 | binding | OLD’s release binding |
| 104 | 4 | recipe count u32 | 32 |
| 108 | 32 | recipe | OLD's recipe R (§12.6 "Activation code"), zero when the source records none |
| 140 | 8 | terminal u64 | |
| 148 | 8 | end u64 | |
| 156 | 4 | describe count u32 | d ≥ 1 |
| 160 | d | describe | |
| 160 + d | 4 | release count u32 | 32 |
| 164 + d | 32 | release | |
| 196 + d | 4 | digest count u32 | 32 |
| 200 + d | 32 | digest | |
| 232 + d | 8 | resident_limit u64 | NEW's |
| 240 + d | 8 | pack_bytes u64 | NEW's |
| 248 + d | 8 | checkpoint_bytes u64 | NEW's |
| 256 + d | 8 | journal_limit u64 | NEW's |
| 264 + d | 4 or 28 | limits | AP4a uses u32 tag 0 for `None` (NEW adopts the store's recorded limits), or u32 tag 1 then frame, value and meta u64. Install refuses `Some(l)` unequal to the installing store's limits as `LimitsDiffer` |
| 268 + d + q | 4 | next_table u32 | ≥ `base.next_table`; q is 0 for `None`, 24 for `Some` |
| 272 + d + q | 8 | changes u64 | the 0x0082 frame count |
| 280 + d + q | 8 | ranges u64 | the 0x0083 frame count |
| 288 + d + q | 4 | plan digest count u32 | 32 |
| 292 + d + q | 32 | plan digest | Evolution plan on the original export base |

<a id="page-fields"></a>

### PAGE fields (AP3)

| Off | Size | Field | Rule |
|---|---|---|---|
| 0 | 1 | level u8 | 0 = leaf; a branch's level is its children's + 1 |
| 1 | 1 | zero u8 | |
| 2 | 2 | count u16 | entries, ≥ 1 |
| 4 | 2 | prefix u16 | P, the length of the page prefix |
| 6 | 2 | dead u16 | bytes of dead entries in the heap; 0 on disk |
| 8 | 8 | stamp u64 | non-zero (AP6) |
| 16 | 4 | heap u32 | the offset of the first byte after the last heap entry |
| 20 | 4 | zero u32 | |
| 24 | P | prefix | the page prefix bytes |
| 24 + P | heap − 24 − P | heap | the entries |
| heap | len − heap − 2·count | free | 0 bytes on disk |
| len − 2·count | 2·count | slots | count u16 offsets into the page, one per entry, in ascending key order |

<a id="manifest-fields"></a>

### MANIFEST fields (AP14)

| Field | Encoding |
|---|---|
| generation | u64 (equals the HEADER's seq) |
| limits | Four u32 values in order: value, meta, inline threshold (0–1,024), transaction payload limit (frame limit minus 16). Genesis writes the AP4a limits and an inline threshold of 1,024. Each cut copies them. An invalid field or payload exceeding 292 + the recorded meta limit is `Corrupt(Malformed)`. |
| next_stamp | u64: every frame in a listed pack, and every list page, has a lower stamp (AP6) |
| next_branch | u32 |
| next_table | u32 |
| next_pack | u64 |
| first_live | u64 |
| prev_first | u64 |
| account_memory, account_tiered | Two u64 values. Each is the exact logical charge for its class at the cut (AP15). |
| lineage | PagePtr to the class-2 lineage tree of fork rows and deadlist cells (§13.6). |
| deferred_frees | PagePtr to the class-2 deferred-free queue (§13.6). |
| deferred_next | u64 giving the next queue sequence. |
| sweep | Three u64 values giving the position, epoch and digest of the last fully examined entry key (§12.6). All zero starts the scan. |
| packs | PagePtr to the class-2 pack inventory. The empty list has a zero root. The key is a big-endian u64 pack sequence. Section 13.1 defines the row. |
| branches | u32 count. Each branch holds id u32, name str, parent u32, forked_at, version and at (u64 each), three PagePtrs and a transition byte (§15.3). Branches are ordered by id, with main at id 0. AP4a gives the encoded size. |
| pins | u32 count. Each pin holds owner u8, name length u8 and UTF-8 name, branch u32, version u64, three PagePtrs and watermark u64. AP4a includes the name and any keyed roots in admission. |
| streams_max | u64. Genesis records the selected global stream quota here before the first stream operation. Each cut copies it. |
| keyed roots | For each holder with keyed roots: a u32 holder slot followed by seven PagePtrs. Branch slots precede pin slots. Encode only nonempty sets, in strictly increasing slot order. |

<a id="fork-fields"></a>

### FORK fields (AP19)

| Field | Encoding | Replay rule (each failure is `Corrupt(Malformed)`) |
|---|---|---|
| id | u32 | `next_branch` ≤ id < 2³² − 1, checked before any addition (a cut-path fork refused before its cut may have consumed ids below it; an exhausted watermark of 2³² − 1 accepts no FORK); then `next_branch` = id + 1 |
| parent | u32 | names a live branch |
| forked_at | u64 | equals the parent's head version at this point of replay |
| name | str, 0–255 bytes | no live branch has this name |
| watermark | u64 | Nonzero. Raise the stamp counter to at least this value (§13.1). |

<a id="tiered-pack-index"></a>

### Tiered pack index (§13.1)

| Field | Size | Rule |
|---|---|---|
| offset | u64 | the frame head's offset; strictly increasing across the pack's rows |
| len | u32 | the payload's wire length (AP20 `len`): `PagePtr.wire` for a PAGE, and 8 + `BlobRef.wire` for a BLOB, whose payload is the blob's stamp u64 followed by the value or its Zstd1 frame |
| kind | u8 | PAGE or BLOB |
| collection | u32 | the owning collection's id |
| stamp | u64 | a PAGE's header stamp; for a BLOB, the blob's own stamp, the first 8 bytes of its payload, which its BlobRef also carries  |
| shared | u16 | bytes of the previous row's key shared by this row's key; 0 on each frame's first row |
| suffix | u16 + bytes | the rest of the key |

<a id="zstd1-frames"></a>

### Zstd1 frames (§13.1)

- **Eligible:** a PAGE frame (logical 24 to 8,384 bytes) in a class-3 pack, and a BLOB frame whose value is at most `ZSTD1_LOGICAL_MAX` = 131,072 bytes in a class-4 pack. Every other frame, every frame of classes 0–2 and every frame a Memory collection or a direct cut writes is Raw.
- **Payload:** a PAGE's payload is one zstd frame of its logical image. A BLOB's payload is its stamp u64, Raw, then one zstd frame of its value. Head `len` is the wire length (8 + wire for a BLOB).
- **The zstd frame:** magic `0xFD2FB528`, `Single_Segment`, `Frame_Content_Size` equal to the logical length, no `Content_Checksum`, no `Dictionary_ID`, window at most 131,072, and nothing after it (no second or skippable frame). Anything else is `Corrupt(Malformed)`, refused from the header before any output is allocated.
- **Keep rule (writer):** a frame is written Zstd1 only when `wire × 100 ≤ logical × 90`, the BLOB stamp excluded from both sides; otherwise Raw. A reader does not apply it: bit 1 set needs `wire < logical`, clear needs `wire = logical`, and a disagreement is `Checksum`.
- **Checks:** the frame check covers the wire bytes and runs before any zstd parsing. The pointer's checksum is xxh3-64 of the logical bytes, checked after decoding.

<a id="bucket-objects"></a>

## Bucket object names and frames (§12.2)

**Every objects@1 history object uses the AP1 format.** The one other object, `warm`, is described under "The warm hint" below.
- Its HEADER carries `authority` 1 and its creating `epoch`, which is non-zero only on objects@1.
- Frame checks keep §2.1's 33-byte binding unchanged: `identity ‖ role ‖ seq ‖ offset`, with `seq` the HEADER's (a position, generation or pack seq). **The binding never contains an object name, so it is not circular**.
- An object's **digest** is xxh3-64 (seed 0) over its complete bytes, from offset 0 to its end, computed after every frame is sealed. The digest appears in the object's name and in whatever references it (LINK, HEAD, MARK, LOCATE). A reader recomputes it over the bytes it read, and a mismatch is `Corrupt(Fault{file: name, offset: 0, why: Checksum})`.
- A HEADER whose `role`, `seq` or `epoch` differs from the name's is `Corrupt(Header)`. So a copy moved to another position's or epoch's name fails before its digest is compared.

**Names.** All names sit under the AUTHORITY's `prefix`. Numbers are decimal, zero-padded to 20 digits, and digests are 16 lower-case hex digits.

| Key | Role | Bytes | Written by |
|---|---|---|---|
| `head` | 7 | Serving: HEADER(seq = position) ‖ HEAD ‖ AUTHORITY, then ATTACH while attached (§12.11.2) and ORIGIN after genesis. Removed: HEADER(seq = 0) ‖ TOMBSTONE ‖ AUTHORITY ‖ ORIGIN (§12.3). | Create with `If-None-Match: *` or replace with `If-Match` on the observed tag. The tombstone has no successor. |
| `e-<position>-<epoch>-<digest>` | 2 | one entry: HEADER(seq = position, `prev_end` 0) ‖ LINK ‖ body frames | create-only |
| `m-<generation>-<epoch>-<digest>` | 1 | a MANIFEST (AP14) | create-only |
| `p-<seq>-<epoch>-<digest>` | 3 | a pack (class 0, 1, 2, 3 or 4) | create-only multipart (`upload(NoClobber)`, `parts`, `complete`) |
| `l-<position>-<epoch>-<digest>` | 8 | a locator chunk: HEADER(seq = the position of the CHECKPOINT entry that first wrote it) ‖ one LOCATE frame ("The pack locator") | create-only |
| `i-<first>-<epoch>-<digest>` | 18 | a base-index chunk: HEADER(seq = the position of its first row) ‖ one BASES frame (STORE-SPEC §12.6 "The base index") | create-only |
| `retired-<epoch>-<holder>` | 19 | a retirement receipt: HEADER(seq = the tombstone's epoch) ‖ one RETIRED frame; `<holder>` is 32 lower-case hex digits (STORE-SPEC §12.3 "Retiring a Place with a window") | the eraser, create-only, before the terminal CAS |
| `warm` | none | the warm hint (below). Not AP1 format and not part of the history | the holder, by unconditional overwrite (STORE-SPEC §13.2 "Warm hints") |

- **Create-only everywhere**. Every entry, MANIFEST, pack and chunk is written with `If-None-Match: *`, and a name is never written twice with different bytes:
  - one holder writes an entry's (position, epoch) once. An epoch has one holder, and a holder that cannot finish an entry write is poisoned, so it never writes that position again;
  - a holder never reuses a pack seq or MANIFEST generation within its epoch, including numbers consumed by refused cuts. Its counters only move up during an open, and the MANIFEST's `next_pack` is at least every seq it used. A retry at the same prospective checkpoint position can create a chunk under a distinct digest. The abandoned chunk is absent from the retained locators. It becomes a reclaim candidate under rule 4 once a later checkpoint has passed its position, or under rule 3 after another holder takes over (§12.6);
  - a different epoch gives a different name.

  A create answered `Exists` (412) is resolved by one GET. Exactly this holder's bytes are `Created`. Any other bytes are `Corrupt(Fault{file: name, offset: 0, why: Malformed})`, refused before publication. Nothing is ever overwritten.
- **Multipart completion is not a PUT retry.** `complete` with `If-None-Match: *` has these outcomes:
  - a well-formed `CompleteMultipartUploadResult` is `Created`;
  - an HTTP 200 whose body is an `Error` element is that error, never success;
  - 412 is `Exists` and is resolved by the one GET above;
  - 409 (`ConditionalRequestConflict`), `NoSuchUpload`, or an `Uncertain` reply resolves as follows. A GET finds the key: exact bytes are `Created`, and other bytes are `Corrupt(.. Malformed)`. NotFound **restarts the upload with a fresh upload id and the same immutable bytes**, within the cut's remaining budget. Replaying a completion on a spent upload id is never done.

  When the budget ends, the cut is refused with `Remote(e)`. Nothing is published, AP16 loses nothing, the holder stays healthy, and the next trigger retries the cut.
- **The head's bytes differ for every (epoch, holder, position).** The residual assumption is stated as §2.1 states one for checksums: the provider's validator for two distinct head bodies is equal only with negligible probability while an old request can still arrive. This is a provider requirement. The store compares tags only for equality and never reads one as a digest of the body. Q5's exact readback covers a 412. The validator assumption covers only an `Applied` reply, which is never read back.

**The warm hint.** `warm` is exactly 12,320 bytes, every field a little-endian u64: `"HIRSWARM"` (the u64 `0x4d52415753524948`) ‖ `version` = 1 ‖ `count` ≤ 256 ‖ 256 rows of 48 bytes ‖ xxh3-64 (seed 0) of the 12,312 bytes before it. A row is `seq ‖ epoch ‖ len ‖ digest ‖ class ‖ heat`, with `heat` ≤ 2^32 − 1: the pack `p-<seq>-<epoch>-<digest>`, its object length, its class (3 or 4) and its heat count. The first `count` rows are in warm-up order and have `heat` ≥ 1; the rest are zero. A reader that finds any other size, magic, version, count, class, a zero `heat` in the first `count` rows or a wrong checksum ignores the whole object. It carries no HEADER, no identity and no epoch: every reader treats it as untrusted advice, and "Create-only everywhere" above does not apply to it.

**Frames of objects@1** (all MUST under §2.7 rules 1–5):

| Frame | Kind | Payload |
|---|---|---|
| CLAIM | 0x0040, 24 B | `epoch u64 ‖ holder.hi u64 ‖ holder.lo u64` |
| AUTHORITY | **0x00D0**, ≤ 64 KiB | `style u8` (0 virtual-hosted, 1 path-style; any other value is `Corrupt(Malformed)`), then `endpoint`, `aws_region`, `bucket` and `prefix`, each a u16 LE length and that many bytes of UTF-8. `endpoint` is 1–2,048 bytes, `aws_region` 0–64, `bucket` 3–63 and `prefix` 0–1,024. Then `pack_home u8`: 0 is `Own` (every pack is this Store's own, named `p-…` under `prefix`). 1 is `Pool`, followed by `root`, a u16 LE length and 1–1,024 bytes of UTF-8 that end in `/` and neither start with nor are a prefix of `prefix`; packs are named `<writer_hex32>/p-…` under `root`, and the Store never deletes one. Any other byte, or a bad `root`, is `Corrupt(Malformed)`. A recorded `Own` stays `Own` whatever an open offers; a recorded `Pool` root must be offered byte for byte, else the open is `Foreign`. Then the **level declaration**: `count u8` (1–16), and for each level, weakest first, `name` (a u16 length and 1–64 bytes of UTF-8, unique) and `survives u8` (0 the process, 1 a host crash, 2 a holder change). On objects@1 `count` is 1 and `survives` is 2. On sim@1  every level but the last has `survives` 0 and the last has 2. A recorded sim@1 declaration that breaks this is `Corrupt(Malformed)`. Leftover bytes, a field outside its range, invalid UTF-8, a count of 0 or over 16, a duplicate name, or a `survives` above 2 is `Corrupt(Malformed)`. Genesis refuses a grant whose fields exceed these ranges with `Limit(Name)` before any request. It is config, never a credential. |
| MARK | 0x0090, ≤ 8,213 bytes | `generation u64 ‖ m_epoch u64 ‖ m_digest u64 ‖ m_len u64` (the MANIFEST's name and length), `floor u64`, `depth u8` (0–3, the locator's depth), `count u32` (0–254), the checkpoint’s activation (u64 LE) and binding (32 bytes), then `count` rows `position u64 ‖ epoch u64 ‖ digest u64 ‖ len u64`. The rows are **every earlier retained checkpoint**, one row each, the oldest included, ascending by position, all below this entry's position (§12.6). The entry itself is retained implicitly. `floor` is the smallest retained position: the first row's position, or this entry's own position when `count` is 0 (Delta #2). A MARK is 85 + 32·count bytes, at most 8,213. |
| HEAD | 0x00A0, **136 B** | thirteen u64 LE, then 32 bytes. In order: `epoch`, `holder.hi`, `holder.lo`, `activation`, `position`, **`entry_epoch`**, `len`, `digest` (the latest entry is `e-<position>-<entry_epoch>-<digest>`, of length `len`), `c_position`, `c_epoch`, `c_len`, `c_digest` (the latest CHECKPOINT entry), `floor`, then **`binding`** (32 bytes, §12.1). The store identity is in the HEADER. |
| TOMBSTONE | 0x00A1, **16 B** | `holder.hi u64 ‖ holder.lo u64`, both little-endian. The removal epoch is in HEADER. The following ORIGIN is a Permit for that epoch, including epoch 1 for an unfounded Store (§12.3). |
| LINK | 0x00B0, 24 B | `prev_epoch u64 ‖ prev_len u64 ‖ prev_digest u64`, naming the entry at position − 1. All zero at position 1. |
| LOCATE | 0x00C0, ≤ 1 MiB | at most 21,845 rows per frame at every depth. At depth 0 each row is 48 B, a `PackRef`: `writer.hi u64 ‖ writer.lo u64 ‖ seq u64 ‖ epoch u64 ‖ len u64 ‖ digest u64`, naming a pack, ascending strictly by seq, with `epoch` at most the checkpoint's epoch, `writer` nonzero and equal to the Store's own id; a row breaking any of these is `Corrupt(Malformed)`. At depth d ≥ 1 each row is 32 B, `position u64 ‖ epoch u64 ‖ len u64 ‖ digest u64`, naming a depth-(d − 1) chunk object `l-<position>-<epoch>-<digest>` and its length, in seq order of the rows they hold. |
| ORIGIN | 0x00E0, **49 B** | `epoch u64 ‖ attempt [16] ‖ class u8 ‖ permit_epoch u64 ‖ permit_attempt [16]`. After AUTHORITY and any ATTACH, before the binding's frames; rules O1–O4 in §12.3 "ORIGIN" |
| RETIRED | 0x0074, ≤ 6,056 B | `head_len u32 LE ‖ head_bytes [head_len]` (exact bytes of the predecessor head H, ≤ `HEAD_OBJECT_LIMIT`) `‖ retirement_len u32 LE ‖ signed_retirement [retirement_len]` (`std.codec` encoding of `SignedRetirement`). Total role-19 object (`HEADER ‖ RETIRED`) is at most 6,144 bytes (§12.3 "Retiring a Place with a window"). |

Leaf rows ascend strictly by seq across every chunk of a level, and a reader checks that order across chunk boundaries.

ATTACH (0x0100) and the host stream's own keys and frames (`reg`, `b-`, `x-`, `probe`; INDEX, TERM, REG, XINDEX, FOOTER) are defined in §12.11.2. The stream's keys sit under the deployment's stream root, never under a Place prefix.

<a id="host-stream-frames"></a>

### Bucket host stream frames (§12.11.2)

| Frame | Kind | MUST | Limit | Payload |
|---|---|---|---|---|
| ATTACH | 0x0100 | 1 | 528 | `settles u64`; `live` (a u8 tag 0/1, then `sid [16] ‖ inc u64 ‖ from_seq u64 ‖ from_frame u32`); `count u8` (0–8), then `count` sealed entries `sid [16] ‖ inc u64 ‖ from_seq u64 ‖ from_frame u32 ‖ epoch u64 ‖ cutoff u64 ‖ at u64` (60 B). At most 8 + 37 + 1 + 480 = 526 bytes. |
| INDEX | 0x0101 | 1 | **727,480** = 4 + 8 + 4 + 68 × 10,698 | `byte_len u32 ‖ seen_rev u64 ‖ count u32`, then `count` rows `store [16] ‖ epoch u64 ‖ offset u32 ‖ len u32 ‖ frames u32 ‖ digest [32]` (68 B), one per Place with frames in the batch, ascending by `store` |
| TERM | 0x0102 | 1 | 32 | `sid [16] ‖ inc u64 ‖ seq u64`: the terminal fence of incarnation `inc` at `seq` |
| REG | 0x0103 | 1 | **`REG_LIMIT` = 1,048,576** | the register (below) |
| XINDEX | 0x0104 | 1 | 16,777,216 | for each (store, epoch) with rows in `[low, covers_through]`, the batch seqs that hold its frames; then the pins in force when it was written (§12.11.8) |
| FOOTER | 0x0105 | 1 | 32 | `body_digest [32]`, SHA-256 over HEADER through the last frame before FOOTER |

<a id="format-freeze"></a>

## Pre-1.0 format freeze envelope

### Reserved discriminant bands

Every format discriminant partitions its integer space into active values, retired values, future-protocol bands, and hard-refused reserved bands.

| Discriminant | Width | Active | Retired / Reserved bands | Refusal rule |
|---|---|---|---|---|
| Frame `kind` | u16 | `0x0001`–`0x00FF` (Store v1), `0x0100`–`0x0105` (host stream) | `0x0000` invalid; `0x0020`, `0x0030`, `0x0050`, `0x0060`, `0x0110`, `0x0111` retired; `0x0200`–`0x7FFF` future protocol; `0x8000`–`0xFEFF` incompatible-epoch band; `0xFF00`–`0xFFFF` sentinel/private band | `0x0000` and `0xFF00`–`0xFFFF` are `Corrupt(Kind)` regardless of MUST; `0x8000`–`0xFEFF` is never skippable (`Unsupported(kind)` with MUST = 1, `Corrupt(Kind)` with MUST = 0); retired and `0x0200`–`0x7FFF` with MUST = 1 are `Unsupported(kind)` |
| Frame `flags` | u16 | bit 0 (`MUST`), bit 1 (`Zstd1` on eligible class-3 PAGE / class-4 BLOB) | bits 2–15 (`0xFFFC`) reserved | `Corrupt(Flags)` |
| HEADER `format` | u32 | `25` (`DISK_FORMAT`) | `0`–`24` retired; `26`–`0x7FFFFFFF` future physical formats; `0x80000000`–`0xFFFFFFFF` reserved high band | `NewStore(FormatWord(found, 25))` |
| Logical `waist_format` | u32 | `1` (`CHANGE_WAIST_FORMAT`) | `0` invalid; `2`–`0x7FFFFFFF` future change-waist formats; `0x80000000`–`0xFFFFFFFF` reserved high band | `0` is `Corrupt(Malformed)`; any other value `≠ 1` is `Unsupported(word)` |
| HEADER `role` | u8 | `1`–`4`, `5`–`6` (scratch), `7`–`8`, `10`–`13` (stream), `18`–`20` | `0`, `16`, `17` retired; `21`–`127` future; `128`–`255` reserved high band | `Corrupt(Header)` |
| HEADER `authority` | u8 | `0` log, `1` objects, `2` sim | `3`–`127` future; `128`–`255` reserved high band | `Unsupported(authority)` |
| HEADER `class` | u8 | `0`–`4` (role 3 packs only; `0` on every other role) | `5`–`127` future; `128`–`255` reserved high band | `Corrupt(Header)` |
| Catalog & descriptor tags | u8 | `CatalogPrefix` `1`–`3`; `CatalogKind` `1`–`6`; `IndexForm` `0`–`4`; `CollectionKind` `1`–`5`; `Residency` `0`–`1`; `Compress` `0`–`1`; descriptor byte 55 = `0`; `PinOwner` `1`–`3`; branch transition `0` or `2` (`1` retired) | All other values reserved | Out-of-band tags are `Corrupt(Malformed)` (compress `> 1` is `UnsupportedPage`; retired transition `1` is `Unsupported(0x0031)`) |

### Two clocks: physical format and logical change-waist

`store@1` separates two format clocks:
- **Physical format word (`DISK_FORMAT` = 25):** carried in every file HEADER (`offset 8..12`, u32 LE), `GENERATION_HEAD`, and `SWAP_RECEIPT`. A reader accepts only its compiled physical word (`25`), refusing every other value with `NewStore(FormatWord(found, 25))`.
- **Logical change-waist word (`CHANGE_WAIST_FORMAT` = 1):** carried independently in `GENERATION_HEAD` (`0x0076`) and `SWAP_RECEIPT` (`0x0077`). It versions the logical export/rebuild waist: `changes_page` record grammar, canonical key bytes, and `std.codec` value schemas. A generation rebuild preserves logical state across physical format generations without conflating physical pack/index layout with the logical waist contract.

### Zero custom collations and zero extension types in `store@1`

`store@1` admits zero custom collations and zero extension types:
- All tree keys compare strictly by raw unsigned byte order over `std.codec.Key[K]` encodings; no locale, collation ID, or comparator hook exists in the catalog, page headers, or frame envelopes.
- The catalog and collection-map descriptor tags (`CatalogPrefix` `1`–`3`, `CatalogKind` `1`–`6`, `IndexForm` `0`–`4`, `CollectionKind` `1`–`5`, `Residency` `0`–`1`, `Compress` `0`–`1`, descriptor byte 55 = `0`) form closed sets with no extension-type escape tag.

### Generation-head (`0x0076`) and swap-receipt (`0x0077`) envelope

A generation-managed Directory root holds immutable generation subdirectories `gen-<g>/` (`g ≥ 1`) and canonical Pebble marker files `GEN-<g>` (`role = 20`, `seq = g`, `HEADER` 72 B followed by one `0x0076` frame with `flags = 1`, total file 216 B). Publication writes `GEN-<g>.tmp`, syncs and closes it, atomically renames it to `GEN-<g>`, and syncs the root directory. Open scans canonical `GEN-<g>` entries (ignoring `GEN-*.tmp` crash leftovers) and selects the highest valid `generation`.

**`GENERATION_HEAD` (`0x0076`, 128 B fixed payload, MUST = 1):**

| Off | Size | Field | Rule |
|---|---|---|---|
| 0 | 8 | `generation` u64 | Equals HEADER `seq`, `≥ 1` |
| 8 | 8 | `prior_generation` u64 | `0` at generation 1; `1 ≤ prior_generation < generation` for `generation ≥ 2` |
| 16 | 4 | `format_word` u32 | Equals `DISK_FORMAT` (25), else `NewStore(FormatWord)` |
| 20 | 4 | `waist_format` u32 | Equals `CHANGE_WAIST_FORMAT` (1); `0` is `Corrupt(Malformed)`, any other value is `Unsupported` |
| 24 | 8 | `fence_epoch` u64 | Monotonic swap/writer fence epoch, `≥ 1` |
| 32 | 8 | `genesis_cut` u64 | Target generation's anchor MANIFEST cut, `≥ 1` |
| 40 | 8 | `main_version` u64 | Logical `main` head version at publication/swap |
| 48 | 4 | `branch_count` u32 | Live branches crossing into this generation, `≥ 1` |
| 52 | 4 | `retired_pin_count` u32 | Historical pins retired at this swap (`0` at generation 1) |
| 56 | 32 | `logical_digest` [32] | SHA-256 over the canonical logical waist state across `main`, all live branch heads, and all reserved `hirsel.*` collections |
| 88 | 32 | `receipt_digest` [32] | SHA-256 of the target generation's `SWAP_RECEIPT` payload (all zero when `prior_generation == 0`; non-zero for every swap) |
| 120 | 8 | `reserved` u64 | Must be `0`, else `Corrupt(Malformed)` |

**`SWAP_RECEIPT` (`0x0077`, optional MUST = 1 frame in MANIFEST after `HORIZON` and before `BASE_SIG`, 120–275,576 B):**

| Off | Size | Field | Rule |
|---|---|---|---|
| 0 | 8 | `source_generation` u64 | `≥ 1` |
| 8 | 8 | `target_generation` u64 | `> source_generation` |
| 16 | 4 | `source_format` u32 | `≥ 1` |
| 20 | 4 | `target_format` u32 | Equals `DISK_FORMAT` (25), else `NewStore(FormatWord)` |
| 24 | 4 | `waist_format` u32 | Equals `CHANGE_WAIST_FORMAT` (1); `0` is `Corrupt(Malformed)`, any other value is `Unsupported` |
| 28 | 4 | `branches_crossed` u32 | `≥ 1` |
| 32 | 8 | `fence_epoch` u64 | Equals `GENERATION_HEAD.fence_epoch`, `≥ 1` |
| 40 | 8 | `source_main_version` u64 | Logical `main` head version in source generation |
| 48 | 8 | `target_main_version` u64 | Equals `source_main_version` |
| 56 | 32 | `logical_digest` [32] | SHA-256 over canonical logical waist state verified equal between source and target |
| 88 | 8 | `logical_rows` u64 | Exact logical row count across all crossed heads |
| 96 | 8 | `reserved_collections_crossed` u64 | Count of reserved `hirsel.*` collections preserved across the swap |
| 104 | 8 | `reserved` u64 | Must be `0` |
| 112 | 4 | `retired_pin_count` u32 | `0`–`1,024` |
| 116 | 4 | `reserved2` u32 | Must be `0` |
| 120 | var | `retired_pins` | `retired_pin_count` records in strict `(name, owner)` pin order: `owner u8` (`1`–`3`), `name_len u8`, `name` UTF-8, `branch u32`, `version u64` |

A fenced generation swap (`store rebuild`) runs under the root `LOCK`, refuses any stale `(expected_generation, expected_fence)` with `Fenced(active.fence_epoch)` before mutating disk, rebuilds fresh packs, checkpoint index, journal segment, and `MANIFEST` in `gen-<g+1>/` carrying `main`, every live branch head, and every reserved `hirsel.*` collection while retiring all historical pins and prior `CutId`s into `SWAP_RECEIPT`, verifies the rebuilt generation through a full AP1 + AP21 open and exact logical-waist equality, re-checks the fence, and publishes `GEN-<g+1>` atomically. Subsequent cuts in the new generation preserve `SWAP_RECEIPT`.
