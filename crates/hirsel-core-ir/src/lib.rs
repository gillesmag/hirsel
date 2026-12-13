//! CoreIR: the lowered form the one-pass front end emits and both native emitters
//! read. A [`Module`] is the whole emitter input apart from layout recipes
//! (`hirsel-core-layout`, FORM v1), the target and the optimisation policy.
//!
//! # Versions
//!
//! **FORM v0 (frozen):** neutral identities (`hirsel-core-ids`); the CFG (blocks with
//! parameters, edges with arguments, `Jump`/`Branch`/`Switch`/`Return`); values,
//! slots and addresses; the scalar, compare, convert, storage and call
//! instructions; signature, instance and function rows; constants and statics;
//! item-relative source anchors; the text form ([`text`]); the calling convention
//! and instance rules below.
//!
//! **FORM v1a (frozen; header `core v1`):** declared types with layout and drop
//! recipes (`Module::types`, `hirsel-core-layout`, charge policy `charge-v1`);
//! own allocation, growth (`alloc .. like`), `free` and `copy` (moves, replace
//! with install-before-drop, growth); `drop` by recipe, with initialization bits
//! kept by `UpdateMask`; resources as blocks with a cause cell and a finalizer
//! grant; Rc/Arc nodes (`alloc for rc|arc`, `share`, `release`, `try_unwrap`);
//! failure successors (`fail bN` on the instructions that can fail, `raise`,
//! `propagate`); `never` signatures, whose calls end their block before
//! `unreachable`, which also follows a read of a binder of type `Never`; logical admission and refund with bound scopes (`limit_enter`,
//! `limit_exit`); task custody through runtime calls (`rt.spawn`, `rt.join`,
//! `rt.cancel`, `rt.check_cancel`, `rt.channel_new`, `rt.channel_sender`,
//! `rt.send`, `rt.try_send`, `rt.receive`, and `Latest`'s `rt.latest_new`,
//! `rt.latest_handle`, `rt.latest_publish`, `rt.latest_read`, CONC-13). Rule texts: failure.md, budgets.md and
//! tasks.md (FAIL-2..14, MEM-14..16, MEM-19..28, CONC-3..9).
//!
//! **SEM-11 vectors (header `core v1`).** A value or frame slot can have a
//! vector type such as `v16xu8`, `v4xf32` or `v4xf64`. The lane count
//! times the lane size is 16 or 32. Vector values can cross direct calls and
//! control-flow edges. They cannot be stored in declared fields or used in
//! callable signatures. The function row's `versioned` marker is set after
//! typing whenever that function uses a vector, including an inferred value.
//! A closure is marked independently of its enclosing function.
//!
//! `simd OP vA[, vB] [fail bN]` names a SEM-11 operation on vector values.
//! Its result type supplies the shape for splat and cast. Shift counts are
//! scalars of the lane type and are checked once. `from` loads from a pointer
//! to an inline array and `lanes` from a pointer to a byte list's checked range.
//! `put_lanes aA, vB, vC` writes the first `vC` bytes of `vB` at `aA`.
//! The producer checks list bounds at the source call site and, for a store,
//! reserves exactly the appended length before the store. Vector operations
//! charge no steps or bytes on their own. The source call and list growth
//! determine those charges.
//!
//! **FORM v1b (frozen at spec revision 4):**
//! - Variants: `case` reads a variant place's case number (`u32`), `set_case`
//!   writes it, and `case c f` address steps reach a case's payload. Own, resource,
//!   fixed-layout region and scoped variants; `Option` and `Result` are ordinary variant rows of
//!   the type table, one per instantiation. The tag's place and width stay private
//!   (MEM-13): a producer never names the tag bytes. A variant may keep its other
//!   cases in spare values of its largest case's payload (a niche,
//!   `hirsel_core_layout::Encoding::Niche`); the other cases' fields never overlap
//!   that word. Then `set_case` of the data case writes nothing, since its payload
//!   makes the case, and `set_case` of another case writes that case's spare word,
//!   which overlaps the data case's payload. So a producer writes the
//!   payload of the data case completely, and sets an empty case only once the
//!   payload is moved out or was never written.
//! - Inline arrays `Inline[T, n]` (SEM-9): field type `array n T`, `n` elements at
//!   `T`'s native stride, no block and no charge of their own; the `element v`
//!   step fails with `Bounds` at its `address` when `v` is not below `n`; cleanup
//!   goes from index 0 up.
//! - Regions (`region_open`, `region_close`, `alloc .. in`). A region handle is a
//!   value and never a field (MEM-1).
//! - Fixed-layout region blocks and scoped records, compact records and active-size compact variants
//!   (MEM-9..11), links (MEM-10), `Text` (`W` count, then bytes) and `FixedSpan`
//!   (`W` count, then elements at a fixed stride) (MEM-12), with the charges
//!   `charge::standalone` and `charge::span_builder`. Span builders use `alloc .. in` and `copy` (MEM-24).
//! - Callable environments: an `own fn` is a code pointer and an environment
//!   pointer (logically 16). The environment block (`alloc env tN`) is one word
//!   naming row `tN`'s fixed descriptor, then the captures from offset 8 laid out
//!   as row `tN`, a record of them in the order the body first names them. It is
//!   charged `charge::closure_env` of that row's logical size (the descriptor word
//!   is never charged, MEM-24). Releasing the `own fn` hands the environment to
//!   the constant-stack drain under that descriptor, like any fixed block: the
//!   row's recipe cleans the captures in reverse (LANG-14), then the block is
//!   freed and refunded. No glue function is generated for it. A captureless `own fn` has a
//!   null environment. Captures hold no resource, so this cleanup never fails and
//!   runs no finalizer.
//!   Every callable code pointer takes the environment pointer first; a plain
//!   `fn` value's code receives null and ignores it, so a plain `fn` fits `own fn`
//!   and `scoped fn` as `(code, null)`.
//!   A `scoped fn` is the same pair, but its environment is a frame slot of words,
//!   each the address of one captured slot, never a block (no admission, no charge,
//!   no size in the type). One slot per closure literal, in its anchor frame: the
//!   activation of the innermost body that owns one of the literal's captured slots.
//!   That slot is live for the whole anchor activation, so every build of the
//!   literal writes the same addresses into it and a value built earlier stays
//!   valid. A literal built in a body nested inside its anchor reaches the slot
//!   through one more environment word of each closure between them. OWN-21 keeps
//!   every such value inside its anchor activation.
//! - Providers (CAP-5): a provider operation is a closed runtime row (below,
//!   "Providers"), a cancellation point when it `waits` (so it can fail),
//!   admitting nothing. `HostFile` is a mechanical resource that is not a
//!   block: a `u64` provider handle (field type `hostfile`, 8 bytes, logically 8),
//!   with no cause cell, no grant and no charge. Its drop step calls the runtime
//!   entry `hirsel_core_hostfile_drop(context, handle)`, which issues the
//!   provider's close through the replay point, ends any lock, ignores the
//!   outcome, admits nothing and cannot fail (core.md, MEM-24, FAIL-13); it is
//!   not a cancellation point and adds no status. It is cleaned where its field
//!   falls in the recipe's order. It never reaches counted cleanup: it is not
//!   `shareable`, and a counted payload holds no resource (MEM-16).
//! - Cleanup of `List`, `String` and `Map` storage, the `Map` entry slot, and the
//!   step order a counted release resumes by, dynamic sequences and maps
//!   included, are stated in `hirsel-core-layout` (`DropRecipe`, `map_entry`).
//!
//! **FORM v1c (own-row finalizers and clone bodies; header `core v1`):** a
//! finalizer or clone body on an own row, below ("Own-row finalizers and clone
//! bodies"). Nothing else changes, and no v1a or v1b row changes meaning.
//!
//! **FORM v1d (growth; header `core v1`):** `grow`, the one instruction that
//! replaces a sequence carrier's owned storage, below ("Growth"). No earlier row
//! changes meaning; `alloc .. like`, `copy` and `free` still express every other
//! growth (a map's rehash, a deque's rotation).
//!
//! Brands, `SlotOwner` and `uses` lists are not in FORM v1 at all: a pool handle
//! is plain data checked at run time.
//!
//! # Own-row finalizers and clone bodies (FORM v1c)
//!
//! An own row may name a finalizer and a clone body. Both are ordinary checked bodies: no rule reads which package an
//! instance claims, so core's code is held to the same rules as any other module's (a `Deque`'s slots are `Option`
//! elements of an owning `List`). The element ledger holds every owning carrier form: `seq`, `columns` and `map`.
//! - **A finalizer on an own row** (`type tN = own "Deque[T]" drop fM { .. }`, `DropRecipe::finalizer`) is called with
//!   the value's address, as `(ptr) -> ()`, before its fields are cleaned (FAIL-8), under the current limit with no
//!   grant and no cause cell. It cannot fail: wf refuses a finalizer body from which a failure is reachable
//!   ([`failure::Failures`]: a fallible instruction, `raise` or `propagate`, an indirect call, a failing runtime call,
//!   or a call of such a function or of one whose body the module does not hold). Arithmetic its invariants bound is
//!   written wrapping. A module that only names the row holds no body to check; the one that defines it does. The
//!   fields' cleanup then drops the values, resuming past a failed drop as it always does (FAIL-12). In counted cleanup
//!   the finalizer is step 0 of its row and its fields follow as their own steps, so no frame word goes into the row
//!   before the finalizer has run.
//! - **A clone body on an own row** (`type tN = own "Deque[T]" clone fM { .. }`,
//!   `Shape::clone`, MEM-17) is `(ptr from, ptr to) -> (u64 requested, u64
//!   available)`. A derived clone of any value holding the row copies its bytes and
//!   then calls it instead of copying the row's fields: on `(0, 0)` `to` holds an
//!   independent copy of `from`; otherwise `to` is as the byte copy left it, owns
//!   nothing and is not cleaned, and the pair is the refused request. No engine
//!   reads the field; the front derives the calls.
//! - **A codec maker on a row** (`type tN = own "Row" codec fM { .. }`,
//!   `Shape::codec`, SEM-10) is the row's `() -> Codec[T]`: the function a call of
//!   `std.codec.of` at the row becomes (see Instances). It travels in the row's
//!   closure, so an instance whose parameter is the row finds it there. No engine
//!   reads the field, and only a call reaches it, so it adds nothing to a unit that
//!   only holds the row.
//!
//! # Compact data (FORM v1b)
//!
//! Compact values are region bytes. FORM adds four primitives for them and
//! nothing else: a `byte vN` step (an unaligned byte offset), `pointer aN` (an
//! address as a `ptr`), `trim vB in vR entry vE from vP charge vN` (lowers a region block's charge and
//! refunds the difference to its record) and `rt.dest_id` (a run-unique `u64`,
//! cannot fail). `alloc`'s size is a value, so a blob of `n` bytes is one alloc.
//! Writers, readers, `clone_in`, `seq.index_in`, `text.as_string`, `writer.push`
//! and `emit` are ordinary producer code over these, `copy`, `read` and `store`.
//! - **Blob**: a region block of a 16-byte engine header (used bytes at 0,
//!   written at finish; W in bytes at 8) then the data, charged round8(n) and
//!   never the header (MEM-24). Data offsets below are from the block pointer.
//! - **Locator**: a view of, or region reference to, compact data is
//!   `{blob ptr, at}` (`FieldTy::Locator(target)`, 16 bytes, align 8, logically
//!   16, whatever the target); `RegionRef` of a compact type is refused. The row
//!   names what it locates as a compact field type, `locator text`, `locator
//!   fixed e`, `locator seqspan e`, `locator indexedspan e` or `locator tN` of a
//!   compact `tN`, and layout refuses any other target. That target is the only
//!   recipe hash, equality and order read; nothing is parsed from a name. A
//!   standalone `Text` or span is `{at: locator X}`, a `SeqIndex` is a region
//!   reference (8 bytes native, logically 16) to one region block {`locator
//!   seqspan e` @0, count u64 @16, u64 offsets @24, W-free from the span's data
//!   start} (MEM-12; it has no `key` or `ordered` role, so nothing hashes or
//!   compares it), and a compact type held in a non-compact holder is
//!   `locator tN`. A template row `Locator($i)` or
//!   `View($i)` is materialized by substitution alone; the layout never depends
//!   on the target. An `IndexedSpan` reads and iterates as a `SeqSpan` with the
//!   same locator and W; its trailer (count W-wide offsets from the first element
//!   byte) follows the elements, outside its own length but inside the holder's
//!   extent. It is never a writer, a `Child` or a field encoding.
//! - A region alloc can return an optional third u64 result, the opaque payer-entry
//!   token captured at admission. Only the destination writer passes it back to
//!   trim; its numeric value is engine bookkeeping and is not program data.
//!   An ordinary block's prefix follows its cleanup class (Cleanup classes): 8
//!   bytes when terminal, else a resumable 48-byte native frame.
//! - **Build**: a record `{blob, region, entry, charge, cursor, end = 16 + n, w, id = rt.dest_id}`; a
//!   writer frame `{record, start, count, last}`; a `Child` `{id, at}`. Every
//!   write checks, in order: the identity of each link it stores, in field order
//!   (`Bounds`); then fit and the W cap (`Overflow`, an earlier fit failure
//!   first); then writes, each header, scalar or field checked before its bytes.
//!   An appended element's returned `Child` is checked at receipt (id and at are
//!   the frame's, else `Bounds`) before the count advances. Closing an
//!   `IndexedSpan` checks the whole trailer fits before storing any entry.
//!   `build_stream_in` refuses with `Overflow` when n exceeds the W cap, then
//!   admits round8(n). Finish stores used = cursor - 16 and W; `finish_trim`
//!   then `trim`s the blob with its region, captured entry and previous charge to
//!   round8(used) (MEM-23). Streaming roots are stable
//!   streamable types only.
//! - **Packed** element types (layout's predicate): numbers, bool, char, `Text`,
//!   compact types, non-empty plain records and tuples of packed fields (encoded
//!   field after field), `FixedSpan` and sequences of packed types. `()`, Never,
//!   callables, capabilities, links and `Inline` of anything else are refused.
//! - **`clone_in`** of a streamable value copies exactly its bytes at its own W
//!   into a new blob, as a new root, charged round8(length); any other compact
//!   value copies its whole blob. `copy_closed_in` does not exist.
//!   `seq.index_in` allocates round8(24 + 8 count) (`charge::seq_index`).
//! - `text.as_string(t)` is a `View[String]` (Views): the carrier
//!   `{blob + at + W, count, count}` written into the caller's `dest`; `emit` of a
//!   `String` view or a `Text` into a `Text` is one fit check and one `copy`. An
//!   unmarked `T` parameter of a compact `T` also takes a `View[T]` (OWN-7): the
//!   producer passes the locator.
//! - **A view of a plain type** follows the general rule (Views). A view of a
//!   plain packed element decodes it field after field into a native place (a compact
//!   field becomes its locator); a view of a compact element is its locator.
//!   Iterating a span advances by the element's packed size, constant for a plain
//!   element and `compact_extent` at the holder's W otherwise.
//! - **A `FixedSpan` element MEM-9 does not fix** (MEM-12: private, at a stride of
//!   the logical size) is encoded in its logical layout, which fills that stride
//!   exactly: a record or tuple field after field, each field so encoded; a plain
//!   variant its case index (declaration order) as a little-endian u64, then the
//!   active case's fields after field, zero up to 8 plus the largest payload; an
//!   `Inline[T, n]` its elements in turn. For scalar records this is MEM-9's
//!   encoding, so a type has one encoding. `FixedSpan[Small(u8) | Large(u64)]`
//!   strides 16: `Small(7)` is `0u64, 7, 0 x7`; `Large(x)` is `1u64, x`.
//!
//! # Views (FORM v1b)
//!
//! A `View[T]` is carried exactly as a `T` is carried: it is `T`'s own bytes, a
//! non-owning copy that nobody cleans (OWN-8). A view of a scalar is the scalar. Any
//! other view is a place of `T`: passed as the address of a place holding those bytes
//! (the owner itself or a frame copy) and returned by writing them into the caller's
//! `dest`, like any non-scalar result. One rule, whatever made the view: viewed storage
//! is frozen while the view lives, so the copy cannot be told apart from the owner.
//! - **`View[String]`, `View[Bytes]`, `View[List[T]]`** are therefore a carrier
//!   `{data, length, capacity}`. A view of a whole value copies the owner's
//!   capacity, so `list.capacity` and `string.into_bytes` read the truth through
//!   an unmarked parameter (OWN-7); it frees nothing because nobody cleans a view.
//!   A view of a range that a function makes is a new carrier whose capacity is
//!   its length (core.md "Slices": no view grants spare capacity), written into
//!   that function's `dest`: `list.slice(xs, lo, hi)` and `string.slice` write
//!   `{data + lo * stride, hi - lo, hi - lo}` after the bounds check
//!   `lo <= hi <= length` (`Bounds`); `text.as_string(t)` writes
//!   `{blob + at + W, count, count}`. A literal passed to a view parameter is its
//!   carrier in a frame slot (Strings and literals).
//! - **Kernels that only retype** are the carrier bytes themselves: the views
//!   `string.as_bytes` and `string.view_string` copy the 24 bytes into `dest` (or
//!   pass the same address on), and the moves `string.of_bytes` and
//!   `string.to_bytes` hand the same carrier over. No other instruction.
//! - **Cost**: a call passes one pointer; reading an element is two loads (the
//!   data pointer from the place, then the element), as for an owned `T`; a
//!   returned view copies `T`'s size (24 bytes for a carrier). `Option[View[T]]`
//!   has `Option[T]`'s layout and no cleanup.
//! - A scoped `View(F)` field matches F's layout with no cleanup; its carrier
//!   storage is read-only everywhere (compact data uses a locator; nested views add no word).
//! - A scoped `Mut(F)` field is the sole writable carrier for cleanup-free region storage:
//!   block install consumes a region allocation, whole move transfers or freezes into a view,
//!   both keep the region hold, and closing the region ends access through either carrier.
//! - Scoped captures borrow caller storage (`borrow mut p` writes; `view ptr p` is read-only).
//! - Installing an owned block into a view borrows it; dropping it refuses use (`StaleBorrow`).
//! - Generic `View[$i]` uses the substituted layout with no cleanup (e.g. `Option[View[String]]`).
//!
//! # Strings and literals (FORM v1b)
//!
//! A `List`, `String` or `Map` carrier `{data, length, capacity}` owns storage
//! exactly when its capacity is not 0, except a `List` of a zero-sized element,
//! which never does (below). Cleanup, the counted release's last step and growth
//! test the capacity, never the data pointer: a capacity-0 carrier frees nothing,
//! and its first growth is an `alloc for seq ..` against the current limit (MEM-26),
//! never `alloc .. like`.
//! A dynamic ordinary/counted or region allocation may carry `overflow vN`, a
//! bool saying its exact logical charge exceeds u64. It refuses admission even
//! with u64::MAX available and reports that limit's actual room, as any refusal.
//! Omission means false.
//! - **Only a `String` is ever static** (core.md "Literals"). An own `List`,
//!   `Bytes` or `Map` with elements always owns its storage: capacity 0 means
//!   length 0, because a `List` has in-place element writes. So a carrier of
//!   capacity 0 and length > 0 is typed `String`, or a view (`string.as_bytes`
//!   of a static `String` is `View[Bytes]` `{static dN, length, 0}`: nothing
//!   writes through a view), never an own `List`, `Bytes` or `Map`.
//! - **A string literal** is `{static dN, byte length, 0}`: one `static` read
//!   and two constants, stored through `byte` steps over the carrier. It admits
//!   nothing, charges nothing and cannot fail. `""` may use a null pointer.
//!   Passed to a view parameter it is that carrier in a frame slot, with nothing
//!   to clean: a capacity-0 `String` has no storage and plain elements, so a
//!   producer may omit its `drop`.
//! - **A byte-string literal** (`b".."`) is `Bytes`: it admits `round8(length)` as
//!   `List[u8]` storage (`alloc for seq u8` against the current limit) and copies
//!   its bytes out of `static dN` into `{data, length, length}`; a refusal raises
//!   `Capacity` ("Failure"). `b""` is `{0, 0, 0}`.
//! - A static `String`'s length exceeds its capacity, so every room test is
//!   `length + n > capacity` (after the overflow check), never `capacity - length`.
//!   Growth copies `length` bytes out of the static data and frees nothing. Static
//!   data is read-only: no `store` or `copy` targets it (the evaluator stops on
//!   one). `string.into_bytes` and `clone` of a capacity-0 `String` copy into
//!   newly admitted storage of capacity equal to the length (core.md, MEM-24);
//!   `string.as_bytes` reports capacity 0.
//! - **The private kernel `string.to_bytes`** is zero instructions, so it
//!   requires a `String` that owns its storage or is empty (capacity not 0, or
//!   length 0); it never turns a static carrier into an own `Bytes`. Callers meet
//!   it by growing first (`push_char`, `append_decimal` reserve), by testing the
//!   capacity (`into_bytes` copies a static `s`), or, for an operation that only
//!   shortens (`truncate`, `clear`), through the private `shorten(mut s, n)`: one
//!   store of the length word, data and capacity unchanged.
//! - **A `List` of a zero-sized element** (SEM-4: a record whose fields are all
//!   zero-sized, or an array of none or of such; `hirsel_core_layout::storage_free`)
//!   is `{0, length, 2^64 - 1}` from `list.new` on: it has no element storage.
//!   Creating, reserving, growing and cloning it emit no `alloc` and no charge
//!   (its logical charge is 0); clone copies the carrier. Only the length is
//!   bounded: a `reserve` past `2^64 - 1` elements or a push at that length is
//!   refused with `requested` `2^64 - 1`, made by an `alloc for` of that
//!   charge with `overflow` true against the current limit, which always refuses
//!   and reports that limit's room as `available` (MEM-22). Its cleanup is none,
//!   decided from the layout (its drop glue never reads the carrier), so the null
//!   data pointer under capacity `2^64 - 1` is never freed. An element access is
//!   zero bytes: a `copy` of 0 bytes touches no storage, so its addresses (the
//!   null data plus an offset) need not point at any.
//! - **Order** of `String`, `Text` (through its `text.as_string` view), `Bytes`
//!   and `List[u8]` is `rt.compare_bytes(a, a_len, b, b_len) -> i8` (-1, 0, 1;
//!   unsigned bytes, a proper prefix first, SEM-7): `==` is `eq r, 0`, `<` is
//!   `lt r, 0`. Other sequences, tuples, records and variants compare by producer
//!   code over their components, calling it for each text component. Comparison
//!   admits nothing.
//! - **Hash, equality and order of a located value** are the rows the helper for
//!   its locator's target emits (sample `stable-keys.core`). Each reads W from
//!   the blob header (at 8) and the value's count, W wide, at `blob + at`:
//!   - `Text`: its bytes follow the count; order and equality are
//!     `rt.compare_bytes`, the hash word `rt.map_hash_bytes(bytes, count)`, exactly
//!     those of a `String` with the same bytes, at any W.
//!   - `FixedSpan[e]`: elements follow the count at e's packed size;
//!     `SeqSpan[e]` and `IndexedSpan[e]` (read as a `SeqSpan`, trailer ignored):
//!     count, byte length, then elements, each advanced by its
//!     `compact_extent` at the holder's W (`Text`: W + count). Each element is
//!     decoded into a native place (a compact element to its locator) and its
//!     own helper called. The hash folds the elements as `List[e]` does, with
//!     no count mixed in; equality is equal counts, then element by element;
//!     order is lexicographic over the shorter count, the first difference
//!     deciding, then a proper prefix first (SEM-7).
//!   - a compact record or variant: fields in declaration order (a variant's
//!     declaration ordinal first, then its payload), as for its plain
//!     counterpart.
//!
//! # Providers (FORM v1b)
//!
//! A provider or run-time C entry is reached only through a closed runtime row
//! ([`RtOp`]); FORM has no call of a C symbol by name. The provider rows are
//! `rt.args_len`, `rt.args_get`, `rt.host_*` and `rt.stdout_write` /
//! `rt.stderr_write` ([`HostOp`], one row per core operation; signatures at
//! [`RtOp::signature`]). Their operands are scalars and pointers only: the
//! capability, `Args` or `HostFile` handle, and each `String` or `Bytes` as a
//! pointer to its carrier `{data, length, capacity}` (for a view, the address
//! of the place holding its carrier, Views). Every `host`, `stdout` and `stderr`
//! row returns the outcome `value: u64, error: u8, code: u32, written: u64`,
//! from which the producer builds the `Result`. Every provider row adds the
//! failure status (Native ABI): the rows that `wait` fail with `Cancelled` when
//! cancellation is pending, `host_mkdtemp` also with `Bounds` when the name has
//! fewer than 32 spare bytes. `host_wall_ms` and `host_mono_ns` return the `u64`
//! and `host_random` nothing besides the status. The `args` rows cannot fail. The run time reads and writes the carrier: `host_read` fills spare
//! capacity and `host_mkdtemp` appends the directory's name, each storing the new
//! length; neither changes the data pointer or the capacity (no provider
//! operation admits). `rt.args_get` returns a run-owned `String` carrier of
//! capacity 0, or null past the end; the producer copies its 24 bytes into the
//! payload of `Some`, a `View[String]` valid until the run ends.
//!
//! Engines map the rows to the run time's entries, the context first:
//! - `rt.args_len` → `uint64_t hirsel_core_args_len(const HirselCoreContext *,
//!   uint64_t args)`.
//! - `rt.args_get` → `const HirselCoreBuffer *hirsel_core_args_get(const
//!   HirselCoreContext *, uint64_t args, uint64_t index)`.
//! - Host rows pass the operation code, handle, operand (null when absent), mode
//!   (zero when absent), and site to the context-first C entry. Its ordinary
//!   outcome supplies values and status. Clocks keep value, random keeps status.
//!   The entry resolves the provider by the Dir or stream capability or by the
//!   issuing provider retained in a `HostFile`.
//! - `hirsel_core_host_stat` appends the inode to the ordinary C outcome. The
//!   Stat rows expose it after the file kind.
//!
//! # Columns (FORM v1b)
//!
//! `Columns[R]` (`FieldTy::Columns(R)`, MEM-24) stores `R` rows column by column in one block (column `k` after prior
//! `round8(cap × stride)` runs, `hirsel_core_layout::columns`/`column_strides`). An owning `columns R` obeys the owning
//! sequence rules: every column walk needs `i < len`; `len`, `capacity` and data change only by closed length
//! instructions, length-0 install, or whole move (`LenWord`); `seq.push`/`seq.pop` scatter/gather `R` across columns,
//! `seq.truncate` cleans cut rows in ascending index and field order, and `exchange` swaps one column's elements (row
//! swaps emit one per column in one block); killing any column element of row `i` opens a per-row hole closed in the
//! same block (`ElementHole`), blocking other rows while keeping row `i`'s other columns reachable.
//!
//! # Maps (FORM v1b)
//!
//! `map.new` is the empty carrier `{0, 0, 0}` and `map.len` reads the live count. `get`, `insert`, `set` and `remove`
//! are ordinary code in core's `map` module over private bodiless operations on the `map_entry` recipe. The carrier is
//! an owning sequence of entries `{meta, key, value}` followed by the lookup index (a power of two of u64 words, each a
//! slot + 1 or 0, probed linearly). An entry is Vacant when its `meta` is 0 and Live otherwise; only a Live entry's key
//! and value exist.
//!
//! Entries live below `slots`, and the carrier's words change only through the closed length instructions, an install at
//! length 0, or a whole move (M1). A key or value is reached only under a dominating `ne 0` on its entry's `meta` (M2).
//! A `meta` store writes 0, or writes an entry already proven Live; nothing revives a Vacant entry (M3). Killing a Live
//! entry's key or value opens a hole that the same block closes, by a refill or a zero `meta` store (M4). A push needs
//! `slots < cap`, a truncate cleans the Live entries it cuts, key before value, and an exchange swaps whole entries
//! (M5). The index words are plain words (M6), written only through the map's own carrier: each group write is bounded
//! by the length of a read-only `map_groups` view made at the map's current capacity.
//!
//! Each operation is a sequence of those steps. Every slot access bounds the slot by `slots`; a key or value access and
//! `with_value` also prove it Live, trapping otherwise. Appending builds the entry in a frame slot and pushes it. `kill`
//! and `take_entry` move or drop the key and value, then store 0 to `meta`, in one block. Growth installs fresh storage
//! at length 0, pushes the Live entries in order (zeroing each source `meta`), and drops the old carrier whole. `compact`
//! exchanges Live entries down and truncates to the live count. Cleanup is the sequence's: Live entries in order, each
//! key before its value.
//!
//! A key's hash is SipHash-1-3 of its structural encoding, using the run key
//! acquired at CAP-8. Encode fields in declaration order and a variant's case
//! ordinal before its payload. Encode each scalar's unsigned logical bits,
//! each case ordinal, and each sequence's element count as a little-endian
//! u64. Follow a sequence count by its elements in index order. Byte sequences
//! (including String and Text) use raw bytes padded with zeros to a word
//! boundary after the last byte. Packed widths, offsets, locators and padding
//! do not enter the stream. A reference encodes its value.
//!
//! `rt.map_hash_word` and `rt.map_hash_bytes` hash one scalar word or one
//! byte sequence. Composite glue uses `rt.map_hash_start` to initialize five
//! aligned words of private frame storage, appends words or byte sequences,
//! and calls `rt.map_hash_finish` to finalize once. These operations do not
//! admit, charge steps, or fail. Map literals build their index at run time.
//!
//! # XXH3
//!
//! `rt.xxh3_short(data, len)` returns seed-zero XXH3-64 (<= 240 bytes, default secret).
//! `rt.xxh3_stripes(acc, data, secret, count)` adds whole 64-byte stripes (secret shifts
//! by 8 bytes/stripe, no scrambling); `rt.xxh3_blocks(acc, data, secret, count)` adds
//! `count` 1024-byte blocks (16 stripes + scramble from `secret[128..192]`).
//! Each call takes one step, admits no bytes, and matches portable/SIMD (MEM-30, SEM-8).
//!
//! # SHA-1
//!
//! `rt.sha1_blocks(state, data, len)` compresses `len` readable bytes and
//! their RFC 3174 padding. `rt.sha1_compress(state, data, blocks)` compresses
//! `blocks` complete 64-byte blocks without padding. Both update five `u32`
//! state words in one step, admit no bytes (MEM-30), and use the same
//! portable and instruction kernels (SEM-8). Engines map both rows to
//! `hirsel_core_sha1_*` with `(uint32_t *, const uint8_t *, uint64_t)`.
//!
//! # SHA-256
//!
//! `rt.sha256_blocks(state, data, blocks)` applies the FIPS 180-4 SHA-256
//! compression to each of `blocks` 64-byte blocks at `data`, in order, updating
//! the eight `u32` state words at `state` in place. The front end checks the
//! range first and calls it only with at least one block, so the row never fails.
//! `sha256.blocks` and `sha256.block` are each one core call and one step whatever
//! the block count (MEM-30). The run time chooses the CPU's
//! SHA-256 instructions when present and its portable code otherwise; the result
//! is the same bytes, so nothing observable names the choice (SEM-8). Engines map
//! it to `void hirsel_core_sha256_blocks(uint32_t *, const uint8_t *, uint64_t)`,
//! with no context or status.
//!
//! # SHA-512
//!
//! `rt.sha512_blocks` has the SHA-256 row's range, admission and step rules,
//! with 128-byte blocks and eight `u64` state words. Engines map it to
//! `void hirsel_core_sha512_blocks(uint64_t *, const uint8_t *, uint64_t)`.
//!
//! # CRC
//!
//! `rt.crc32`, `rt.crc32c` and `rt.crc64nvme` accelerate native updates of finalized
//! checksums over readable spans. Zero length returns the incoming checksum.
//! Lowering charges one step per started 4 KiB (`crc32`, `crc32c`) or 2 KiB (`crc64nvme`) before
//! calling the row. The rows admit no memory, never fail and take no step
//! themselves. Wasm32 updates and both targets' combine operations use Hirsel.
//!
//! # Zero fill
//!
//! `rt.zero_bytes(block, at, len)` writes `len` zero bytes at `at`, which lies
//! inside the owned storage block whose payload starts at `block`. `list.fill`
//! of an integer list with the value 0 lowers to it when the span is at least
//! `ZERO_FILL_MIN` bytes, and to its store loop otherwise. The result is the
//! same bytes either way. The row takes no step, admits nothing and never
//! fails, as the store loop it replaces (MEM-28, MEM-30). The run time may
//! leave a whole page untouched when the kernel shows it was never backed in
//! one of its private anonymous mappings, since such a page already reads as
//! zero. Engines map it to `void hirsel_core_zero_bytes(uint8_t *, uint8_t *,
//! uint64_t)`, with no context or status.
//!
//! # Glue worklist
//!
//! FAIL-17: generated glue uses an amount of stack set by its type alone. The
//! equality, ordering and hash glue of a recursive type walks the type's
//! recursive component in one body. Each place it has to come back to, the rest
//! of a record or the next element of a sequence, is one worklist entry of four
//! words `(place, place, resume, index)`; it then goes on into the child in the
//! same frame. A child in last position needs no entry, so a chain whose
//! recursion is its last field never touches the worklist. `rt.glue_mark() ->
//! u64` is the task's worklist depth at a walk's entry, `rt.glue_push(a, b, k,
//! i)` pushes an entry, `rt.glue_pop(mark) -> ptr` pops the top entry above
//! `mark` (a pointer to its four words, valid until the next push; null at the
//! mark) and `rt.glue_cut(mark)` truncates to `mark`, which every early exit
//! does. The worklist is engine bookkeeping: it admits nothing, takes no step
//! and never fails; the host refusing to grow it is the run stop `HostMemory`.
//! Engines map the rows to `hirsel_core_glue_mark`, `_push`, `_pop` and `_cut`,
//! each taking the context first.
//!
//! # Identities
//!
//! `rt.dest_id` is the run's one counter of fresh `u64` identities: a
//! destination's (MEM-4) and every `Unique` (`unique.new()` is `call rt.dest_id ()`).
//!
//! # Causes (FORM v1b)
//!
//! A `Causes` value's one handle is its head cause cell (null when empty); the cells
//! are the run time's. `for c in cs` walks them, primary cause first:
//! `rt.cause_value(cell) -> ptr` is the cell's `Cause` and `rt.cause_next(cell) -> ptr`
//! the next cell, null after the last. Neither takes the context, admits, waits or
//! fails; engines map them to `hirsel_core_cause_value` and `hirsel_core_cause_next`.
//! The `Cause` is in core's layout (32 bytes): `Fail`'s `String` carrier at 0 and the
//! `Site` (u64) at 24. `CauseKind` is that carrier's capacity niche: kind
//! `k` (declaration order: Overflow 0, Bounds 1, Division 2, Unwrap 3, Fail 4,
//! Cancelled 5, Capacity 6, OutOfTime 7, Stack 8) other than `Fail` is the capacity 2^63 + k. `View[Cause]`
//! is that pointer, valid while the `Causes` lives. A `Fail` cause owns its message;
//! cleaning the `Causes` frees it when its capacity is not 0.
//!
//! # Capabilities and the entry (FORM v1b)
//!
//! A capability value (`Dir`, `Net`, `Clock`, `Random`, `Stdout`, `Stderr`,
//! `Stdin`, `Env`, `Process`, `Tasks`) and `Args` is a `u64` provider handle
//! (field type `cap`, logically 8). It is plain (CAP-2): copying it copies the
//! handle, and nothing in the program cleans it. The provider makes every handle
//! (entry grants, attenuation) and keeps what it designates in host memory,
//! outside every limit, until the run ends; provider operations take the handle.
//! `Args` designates the run's argument table, read by its runtime operations.
//!
//! `main`'s row is the context, its result destination, then one `u64` per
//! parameter in declaration order. The process entry passes the configuration's
//! `grants[i]` for parameter `i` (`Args` included); the driver maps each parameter
//! type to the configuration's grant and refuses a run whose configuration does
//! not grant one before calling `hirsel_core_run` (CAP-4). After `main` returns and
//! its cleanup is done, the run ends its grants: the provider closes what they
//! designate. That is not program cleanup: it admits nothing, runs no finalizer
//! and cannot fail, and no copy of a handle is live by then.
//!
//! # Failure (FORM v1a)
//!
//! An instruction that can fail ([`Inst::can_fail`]) may name a failure successor:
//! a block without parameters, entered with the cause already appended to the
//! task's chain. Without one, the failure leaves the function at once, so a
//! producer names a successor exactly where owners are live. A failure path ends
//! in `propagate` (or `raise`, which appends a new cause first) and never reaches a
//! `return`: nothing catches a failure (FAIL-14) except an `isolate`'s handler,
//! past which the path is normal code again ("Isolation"). Propagation reserves nothing;
//! the chain lives in one cell per task and one per resource (FAIL-10). Cleanup on
//! a failure path drops the live owners in the order the normal exit would. A
//! failing finalizer appends its cause, its resource's fields are still cleaned and
//! its block freed (FAIL-12); a pending result is discarded. Mechanical cleanup
//! (fields, boxes, counted releases, handles) never fails (FAIL-13). A refused
//! admission is a value in the IR: `alloc` and `grow` yield null and the room left
//! in the limit they tried (MEM-22 `available`) and never fail. Where the source
//! operation raises (MEM-21), the producer tests the result and ends that path in
//! `raise capacity vR, vA`, the cause `Capacity(c)` with `c`'s two words at the
//! cause's offsets 0 and 8; the value refusals (a bound scope's or an isolate's
//! entry, a resource literal, a `try_` operation) build `Error(c)` instead, under a
//! finalizer's grant too. [`failure::Failures`] says which functions
//! of a module may fail; wf and the LLVM emitter share it.
//!
//! A cause's `Site` is its failure point's anchor (a `raise` takes its block's).
//! When that anchor is core's or none, the site is the anchor of the nearest
//! enclosing activation that has a non-core one, but the walk passes only through
//! functions that inherit their caller's site ([`source::inherits_site`]: core@1,
//! or a generated name with `$`). Every other body anchors each failure point in a
//! non-core item: wf refuses one anchored in core, and the evaluator stops when an
//! unanchored one would take its caller's site (SITES 6(b)).
//!
//! # Step bounds (MEM-30)
//!
//! `step` marks a source call, a source loop latch or an entry from core into
//! user code. Core bodies and compiler glue carry no other Steps. It is fallible
//! and retains its failure successor and source anchor through every transform.
//! `rt.step_enter(n) -> (bool, site)` reserves n or reports refusal at the reservation site.
//! `rt.step_enter_clamped(n) -> u64` returns the amount reserved. `rt.step_leave()` refunds unused steps.
//! `rt.step_catch() -> (bool, site)` closes a failed scope and catches only chains made
//! entirely of its own OutOfTime causes, refunding their cells. Other chains
//! keep propagating. An OutOfTime primary bypasses isolate only while its owning
//! bound remains active; secondary causes do not trigger bypass. Spawned tasks hold the same bound until they end. The native
//! Context adds its fast-path step window at offset 16; the existing frozen
//! current-limit and event words remain at offsets 0 and 8. Slice length is 65,536.
//!
//! # Isolation (FORM #101, FAIL-16)
//!
//! `isolate(body)` is three runtime rows and a handler block, over the status
//! returns above; there is no new terminator and no new edge kind.
//!
//! ```text
//!   ok, room = call rt.isolate_enter ()       ; never fails
//!   branch ok, bCall, bRefused
//! bCall:
//!   r = call body (..) fail bH                ; the body's failures enter bH
//!   call rt.isolate_leave ()
//!   ... Ok(Ok(r))
//! bH:                                         ; the handler
//!   cs = call rt.isolate_catch () fail <the enclosing cleanup, or none>
//!   ... Ok(Error(cs))
//! bRefused:
//!   ... Error(Capacity { available: room })   ; the body is not called
//! ```
//!
//! A **handler** is a block whose first instruction is `rt.isolate_catch`. wf
//! refuses a catch anywhere else, a handler entered by an edge (only failure
//! successors enter it, so the chain is never empty there), and an entry block that
//! is one; its failure-path walk (FAIL-14) stops at a handler. Between `enter` and
//! its `leave` or catch, the producer names the body's call (and the cleanup of
//! anything the isolate's own frame made since `enter`) with failure successors
//! that reach the handler, so every exit of the activation passes exactly one of the
//! two. Reservations nest LIFO within an activation, and none is open at its return
//! or failure exit (the evaluator stops otherwise).
//!
//! **The cause-cell proof.** Every task holds one primary cause cell (32) and every
//! resource one; a failure records into the *current obligation*, the cell of the
//! innermost running finalizer's resource or else the task's primary, and a used
//! obligation is never recorded into again (FAIL-10). Let O be the current
//! obligation, C the active chain and its cells, and N a cell of 32.
//! - `enter`: admit N against the current limit (MEM-24). If refused, return
//!   (false, the room) and change nothing. Otherwise push a reservation {N, the
//!   limit charged, S := C}, set C := empty, and return (true, 0). Normal code runs
//!   only while O is unused, so the body starts with O unused and C empty.
//! - `leave` (the body returned): pop; C is empty; refund N; C := S.
//! - `isolate_catch` (the body failed, its cleanup done): pop; C is not empty.
//!   - If C's primary cause is `Cancelled`, it is not caught: refund N, C := S ++ C,
//!     and fail (status 1) adding no cause, so the enclosing failure path or the
//!     caller's continues the cancellation with every cause intact.
//!   - Otherwise the result `Causes` takes C and its cells, C := S, and N replaces
//!     what the body used: if O is now used (the primary cause went into it), O := N;
//!     if O is unused (every cause the body made went into resource cells, as when a
//!     finalizer fails on the body's normal exit), refund N.
//!
//! The invariant every row keeps: each cell is in exactly one place (an
//! obligation, a reservation, C, a saved S, or a live `Causes`, which refunds its
//! cells when dropped), normal code runs with O unused, and C is empty outside
//! failure paths. So after a caught failure the code after the isolate may fail
//! again and has an unused cell to fail into, and the charge stays balanced: a
//! returned body costs 0, a caught one 32 while the caught primary's cell is the
//! task's (`isolate`'s MEM-24 row). Nested isolates are the same law one level in:
//! the inner catch makes N_inner the obligation, the outer body may fail into it,
//! and the outer catch replaces it with N_outer. In a finalizer, O is the
//! resource's cell and the current limit is the grant: a refused `enter` there is
//! the value `Error(Capacity)`, as everywhere, and a
//! failure path being cleaned (the finalizer of a failure-path drop) is S, set
//! aside whole and restored by `leave` or the catch. Run stops are not failures
//! and pass every isolate (FAIL-16).
//!
//! **Engines.** The runtime keeps the reservations in the task context (a stack of
//! {cell, limit, saved head and tail}), and C is the context's chain; its entries
//! are `hirsel_core_isolate_enter(ctx) -> {bool, u64}`, `hirsel_core_isolate_leave
//! (ctx)` and `hirsel_core_isolate_catch(ctx) -> {ptr, u8}`, the last with the
//! status of a failing row. Cranelift and LLVM lower the three as runtime calls
//! and the catch's status through the existing status test; a handler is an
//! ordinary block (the body call's failure successor). Neither engine may move or
//! duplicate a catch, or assume C is empty in a handler. The evaluator runs the
//! law (`samples/isolate.core`); `Cancelled` is unreachable there (a child runs to
//! completion at its spawn), so the runtime tests the pass-through natively.
//!
//! **Reserved: a single `Result` with a frame-resident cause slot.** If a later
//! form keeps the reservation in the isolating frame (`Causes` holding its head
//! inline) instead of the context, the proof carries over as long as the slot
//! holds only what a reservation holds (N, its limit, S) and the slot's frame is
//! the one that runs `enter` and its `leave` or catch: LIFO per activation already
//! makes the frame's lifetime the reservation's. What it would not cover is a
//! `Causes` that keeps its head in a frame slot beyond the catch: the delivered
//! chain must still own its cells outside the frame (the catch moves them out), or
//! a `Causes` returned or stored would dangle when the frame ends.
//!
//! # Logs (FORM #101, MEM-29)
//!
//! `Log[E]` adds no form and no row: it is the `log` module's opaque library type
//! over a `Cell[List[E]]`, so its node is the cell's box node (the 24-byte `List`
//! carrier) and its entries are that carrier's storage, grown as `list.push` grows
//! it. `log.append` is a `cell.with` whose callback is `list.push`, and
//! `log.finish` is `cell.into_inner`. `samples/log.core` stays as an oracle for a
//! write behind a loaded pointer under a `noalias readonly` view.
//!
//! # Storage and admission (FORM v1a)
//!
//! Every charge is a `charge-v1` logical size computed by the producer and passed
//! to `alloc`; `free` refunds the same amount to the limit the block's record now
//! leads to (MEM-20, MEM-23). `limit_enter b` admits `b` and makes a limit of `b`
//! current; `limit_exit` returns its unused part and forwards its record to the
//! parent, so blocks made inside stay charged (MEM-25). `alloc .. like v` and
//! ordinary `alloc` both admit from the current limit (MEM-26). In a finalizer
//! the current limit is its grant or an enclosing bound scope entered within it
//! (MEM-19, MEM-27). Which limit refused does not decide what a refusal is: the
//! source operation does (MEM-21), and `limit_enter`'s is always a value. A
//! resource value is a pointer to its block, charged
//! storage + cause cell + grant; its finalizer runs under a limit of its grant,
//! whose used part is handed over at the end. A whole destructure moves the fields
//! out with `copy` and `free`s the block, refunding that complete charge (MEM-23). A counted node is a u64 count at
//! offset 0 and the payload at offset 8; `deref` of an rc or arc field names the
//! payload. A counted payload holds no resource, so a release runs no user code.
//! Every counted row names its kind: `alloc for rc|arc` and `share`,
//! `release` and `try_unwrap` with `rc|arc`, so each row alone says whether its
//! count operations are events. Counts are plain words (an `arc` never leaves
//! its unit, CONC-2); each `arc` row is an event in the run's order (MEM-15) and
//! `rc` never crosses a task. The producer takes the kind from the core type the
//! source operation is on, `rc.*` or `Rc[T]` gives `rc`, `arc.*` or `Arc[T]`
//! gives `arc`, never from bounds of `T`; a row whose kind differs from its node's
//! allocation is malformed (the evaluator stops on it).
//!
//! # Growth (FORM v1d, #93)
//!
//! `vR: ptr, vA: u64 = grow aC align A charge vK capacity vN moved vM refund vO
//! [overflow vF]` replaces the storage of the sequence carrier at `aC`: a
//! place whose type is a row with exactly one field, a `seq E` edge (`List` items,
//! `String` bytes; [`sequence_edge`]), with the data, length and capacity words at
//! +0, +8 and +16. The carrier is written, so it is never a `view` or `take`
//! place.
//! - **Precondition.** The carrier's capacity is not 0, so its data is an owned
//!   block of that edge at offset 0. Capacity 0 owns nothing (an empty carrier, or
//!   one over static bytes): its producer allocates against the current limit
//!   (`alloc for seq E`), copies `length` elements and frees nothing, as before.
//! - **Admission** takes the full new `charge` from the current limit before
//!   refunding the old storage to the limit its record leads to (MEM-26).
//!   `overflow` refuses as on `alloc`.
//! - **Refusal**: `vR` is null, `vA` the room the refusing limit had, and the
//!   carrier, its old block and its elements are untouched. `grow` never fails.
//! - **Success**: a block sized for `capacity` as by [`AllocSize::Capacity`], of
//!   class `cleanup_class(seq E)` (Terminal or Dynamic; never Fixed, Resource or
//!   region storage). The first `moved` bytes move into it with their liveness shadow
//!   (slot marks); `moved` is the carrier's length times `E`'s stride, and the length
//!   fits `capacity`. The carrier takes the new data word and `capacity` (its length
//!   is unchanged); then the old block is freed and `refund`, its exact charge, goes
//!   back to the limit its record leads to, which may be another limit than the
//!   current one; the carrier is installed before that refund. The old block is
//!   dead afterwards even if an engine reuses its address.
//! - **Engines** may lower it as `alloc .. like`, a copy, two stores and a `free`,
//!   or resize the old block in place (`realloc`); a run observes the same bytes,
//!   charges and refunds either way, apart from the address.
//! - **The carrier is bytes, not an address** (#99). `grow` reads the carrier's
//!   data, length and capacity words and writes its data and capacity words. It
//!   never uses the place's address as a value, so it leaves the carrier
//!   place-blind and sealed (Roles). An engine may therefore run it on a
//!   call-lifetime copy of the 24 bytes and copy the data and capacity words back
//!   before any other access to the place, on success and refusal alike and
//!   before a `fail` edge. Installing into the copy before the refund keeps the
//!   order above: only this activation reaches a written place, and a refund
//!   runs no code.
//!
//! The evaluator stops on a capacity-0 carrier, a carrier whose data is not an
//! owned block of its edge, a `moved` other than length × stride, a `refund` other
//! than the old block's charge, or a block that cannot hold the elements.
//!
//! `grow` covers the "new block, move the run `0..len`, free the old" kernel of a
//! `List` reserve. A map rehash moves entries to new slots, so it keeps
//! `alloc .. like` with `copy`.
//!
//! # Cleanup classes
//!
//! An ordinary allocation names the owning edge that will hold its pointer:
//! `alloc for <edge>` (`AllocKind::Own { edge }`), where the edge is a `box`,
//! `rc`, `arc`, `seq` or `map` field type. An `own fn` environment is `alloc env
//! tN` (its `ownfn` edge names no row, so the block names its own). Region
//! storage is `alloc region` (no edge cleans it) and a resource block is `alloc
//! resource tN grant N`, naming the resource row it holds.
//! Everything else about the block is derived from that edge and the module's
//! recipes, never stored: `hirsel_core_layout::cleanup_class(shapes, recipes,
//! edge)` gives its class.
//! - **Terminal**: cleaning it has nothing to resume, freeing it drops no child and
//!   runs no user code. A box or counted payload of a non-resource type with no drop
//!   recipe, or `List`/`Map` storage whose elements, keys and values need no drop: a
//!   `String`, a scalar `List` buffer, a `Box` of a type with no owned child.
//! - **Fixed**: a box or counted payload whose type has a drop recipe (a `Box` of a
//!   type holding a `Box`), and every `own fn` environment.
//! - **Dynamic**: `List`/`Map` storage whose entries need a drop (a `List[String]`).
//! - **Resource**: a box of a resource type, and every `alloc resource`.
//!
//! An `rc` or `arc` edge makes the block a counted node (count set to 1 at the
//! allocation, [`AllocKind::counted`]).
//!
//! Engines read the class where they act. At the `alloc`, a terminal block
//! carries the 8-byte payer prefix and every other one the 48-byte resumable frame
//! ([`AllocKind::terminal`]). Cleanup glue reads `terminal(edge)` for each owning
//! edge it releases: a terminal edge frees its block in place
//! (`hirsel_core_free`) instead of handing it to the containing worklist, which
//! only ever receives blocks with a frame. Because both read the same edge, they
//! agree by construction; a producer that names an edge other than the one that
//! cleans the block is malformed, and the evaluator stops when the class an
//! `alloc` named differs from the class of the edge cleaning it.
//!
//! # Runtime calls (FORM v1a)
//!
//! `Callee::Runtime` names an engine operation with a fixed signature row
//! ([`RtOp::signature`]); the call site's signature must be that row. Task and
//! channel charges are admitted whole at `rt.spawn` and `rt.channel_new` (queue,
//! result slot, record, primary cell and the child's limit), so send, receive and
//! join admit nothing. A refused spawn returns null with `x` still the caller's.
//! Its plain callable code is invoked with a null environment before `x`, after
//! the result destination when present, using `x` and `r`'s concrete carriage.
//! `rt.join` writes the result, or returns a `Causes` that owns the child's used
//! cells until it is dropped (`JoinError = Failed(Causes) | Cancelled(Causes)`).
//!
//! # Native ABI (FORM v1a)
//!
//! **Public entries** use one convention, the same for indirect calls through a
//! code pointer (`fnref`) and `extern` rows (a FORM function
//! defined in another module, linked by its instance digest; never a C symbol):
//! - The task context pointer comes first, then the destination pointer when
//!   `dest` is present, then the parameters as in FORM v0. The context carries the
//!   current limit stack and the cause chain.
//! - The function returns, in the target's C convention, a struct of its result
//!   scalars **followed by a `u8` failure status**: 0 when it returned, 1 when it
//!   failed, its cause already appended to the task's chain in the context. No
//!   other value occurs. With no results the return is a plain C `u8`; with one
//!   result it is `{ r0, u8 }` (two registers on x86-64 SysV and AArch64).
//!   A `never` function returns only the status, which is always 1.
//! - After the call the caller tests the status once: zero continues with the
//!   results, nonzero enters the call's failure successor, or propagates (returns
//!   status 1 itself) when there is none. Results are undefined when it is 1.
//!
//! A body and its direct callers can share a private convention. An emitter
//! with the callee's body in hand can omit a status that never signals failure.
//! When a `Result` body can return only `Ok`, its private entry may return the
//! payload directly. The caller reconstructs `Ok` on success and follows the
//! failure edge on a raise. The public entry keeps its destination and status.
//!
//! **Runtime rows** (`Callee::Runtime`) are the runtime's own declared C entry
//! points, with the row's parameters and results. Only the rows that can fail
//! ([`RtOp::fails`]: `join`, `check_cancel`, `channel_new`, `send`, `receive`,
//! the `conn` rows but `conn_client`, `spawn_unit`, `isolate_catch`, and the host rows that wait) append the `u8` status, and only those may name a failure successor. The
//! runtime entries behind instructions (`alloc`, `free`, `limit_enter`, region
//! operations, `trim`) are not calls in FORM and report refusals as values.
//! `rt.dest_id` is a runtime row with no parameters and one `u64`, no status;
//! `rt.compare_bytes` likewise takes no context and has no status.
//!
//! Layouts are the recipes': resources and boxes are pointers, counted nodes are
//! count then payload.
//!
//! # Floats
//!
//! A program sees a float's bits only through `reinterpret` from a float (`to_bits32`,
//! `to_bits64`, and `total_order`, which the front lowers through it). That one
//! observer canonicalises: every NaN reads as `0x7fc00000` (f32) or
//! `0x7ff8000000000000` (f64) (SEM-2).
//!
//! Until that observer, a NaN may have any pattern, signalling included. Every other
//! operation treats all NaN patterns alike:
//! - Value operations: arithmetic, `mul_add`, the unary scalar operations,
//!   `float_resize`, `float_to_int` and comparisons. `min_number`/`max_number`
//!   follow IEEE 754-2019 minimumNumber, so a signalling NaN is a NaN.
//! - Moves: `store`, `read` and `copy`, block and edge arguments, the arguments and
//!   results of direct, indirect and library calls, and task inputs, join results
//!   and channel items.
//!
//! An engine may keep any NaN pattern through these, or canonicalise them; either way
//! the program cannot tell. A published object promises only this: no body relies
//! on a float it receives, loads or is passed being canonical. So no emitter may skip
//! the observer's map on the grounds that a value came from memory, a parameter or
//! a call. `reinterpret` from an integer (`from_bits`) is a value operation like any
//! other.
//!
//! Producers read float-holding bytes only at their float type. Key and byte
//! glue excludes floats, and no niche is a float pattern. The conformance
//! harnesses check this by running the evaluator with `hirsel_core_eval::Nans::Scrambled`.
//!
//! An API that exposes float-holding bytes outside the program is an observer too.
//! That covers an FFI argument or result, a view of a compact blob or other non-`u8`
//! storage as bytes, and a durable or exchange encoding. Such an API canonicalises
//! every float it exposes, and the change that adds it must say so. v1 has none: host
//! operations carry only integers, pointers and bytes. A harness that reads a float
//! result is an observer as well (`hirsel_core_eval::observed`).
//!
//! A float `const` that is a NaN is the canonical pattern (wf). A constant then has
//! one spelling whatever host folded it, so products and their identities do not
//! depend on the compiler's machine.
//!
//! # Values, slots and addresses
//!
//! A `ptr` value states its pointee: a place of a type, a box or counted node,
//! an environment, a sequence's storage, a static, a function or descriptor of
//! a signature, or a runtime token. The only `ptr` constant is null. No
//! instruction makes a pointer from an integer.
//!
//! An address is a base and steps, and each step is typed by the place before
//! it. `field` and `case_field` name a field of a declared row; `case_field`
//! requires the place to be known in that case. `deref` enters what a holder
//! holds: a box's or counted pointer's payload, or a sequence's storage.
//! `element` is a bounds-checked element of an inline array. `index` is an
//! element of an inline array or of sequence storage, and the body must have
//! proven it below the length or capacity. `byte` is plain bytes only: a
//! constant offset inside a fixed place, or a proven range of byte storage. A
//! carrier word (`seq`) is a leaf. Every address agrees with its walk.
//!
//! A proof is a compare the body branched on. Facts about a value hold wherever
//! the branch dominates. Facts about memory (a carrier's length or capacity, a
//! variant's case) end at any instruction that may write that memory: a write
//! to the same place or one that contains it; a call, unless the place is
//! private; or a write of the same word form through another root, unless both
//! places are private or both roots are address parameters. A place is private
//! when it lies in a slot of the body whose address never left the body and is
//! reached through no `deref`. Two run-time steps are taken to name the same
//! element.
//!
//! A sequence carrier is written whole: by `carrier`, by `grow`, or by a copy
//! of a whole carrier. Its length may be stored alone when proven at most its
//! capacity or its current length. A callable's code and environment are
//! written by `closure` and called by `call closure`. A copy is of one whole
//! place, of whole elements of one type, or of plain bytes; a typed value is
//! never copied in part. A block from `alloc` is zero.
//!
//! A value is defined once, by a block parameter or an instruction result, and is
//! a scalar ([`Scalar`]) or a pointer. A slot is a typed piece of frame memory:
//! `StorageLive` begins it unwritten, `StorageDead` ends it, reads and stores in
//! between name addresses.
//! Its address is fixed for its function's activation, and every slot ends when the
//! activation does, by return or by failure: a later use of an address into it is
//! a stop.
//! An address is a base (a slot, a pointer value or another address) and steps;
//! `Inst::Address` evaluates it and runs its bounds checks, and later reads and
//! stores use it. Every reachable use of a value or address is defined on every
//! path to it from the entry: earlier in its block, or on every incoming edge (a
//! failure edge carries the state before its failing instruction). Engines read
//! a value or address as computed on the path taken and do not re-check; an
//! address evaluated on each arm before a join counts as defined at the join.
//! A slot's contents are read only where they were written: every reachable read
//! of a place in a slot (a `read`, `case`, `drop`, copy source, `grow` carrier,
//! `view` or `take` argument, `deref`, a `raise` cause's place) follows, on every path
//! from the entry, a write overlapping it (a store, copy, `set_case`, `grow`, a
//! call's destination or `mut` argument, or a `pointer` to the slot, after which
//! writes are out of sight). A place with no bytes is never read. A drop flag is the
//! IR's statement that a place is written on some paths only: a `bool` slot stored
//! `true` only where the place is written makes it written on the `yes` edge of a
//! branch on the flag. Engines give no meaning to an unwritten home (Cranelift reads
//! the stack's old bytes, LLVM an undefined value, the evaluator 0).
//!
//! No use of a slot follows its `StorageDead` on any path unless a `StorageLive`
//! begins it again (wf, [`extent`]); a `StorageLive` after a
//! `StorageDead` begins the slot unwritten again. Engines give each slot its own
//! home. Before an engine sees a body the driver runs [`extent::share_slots`] on a
//! copy: slots of one type that are never needed at the same point, and whose
//! address never leaves the body, become one slot, so a frame holds what is needed
//! at once rather than every slot a body names. A shared slot keeps its members'
//! `StorageLive`s and drops their `StorageDead`s; no write is removed, so every
//! read still follows a write of its own place. Stored bodies, instance records and
//! object keys are the unshared IR. An engine may also end a slot's storage
//! early, where no path reaches a use of it before its next `StorageLive` or
//! `StorageDead`, when its address leaves the body only on a loan that lasts the
//! call ([`extent::scoped_slots`]), so slots of any types that are never needed
//! at once share frame bytes.
//!
//! # Calling convention (FORM v0)
//!
//! A function with signature `(p0, ..., pn) -> (r0, ..., rm) dest t` is called
//! with, in order: a pointer to the destination when `dest` is present; then each
//! parameter, a scalar or pointer by value, or a by-address parameter (`&t`) as a
//! pointer to a place of that type the caller owns for the duration of the call.
//! A by-address parameter's place is a [`PlaceTy`]: a declared row (`&mut t3`) or a
//! value place of one scalar or pointer (`&mut u64`, `&mut ptr`), as a slot's is. A
//! `mut` parameter of a type carried by value (Carried, below) lends a value place
//! of that scalar, as `mut n: u64` and `mut r: Region` do; every other
//! by-address parameter lends its row.
//! Results come back in registers in the target's C convention for a struct of the
//! result scalars (`m <= 1`: the plain C return). `bool` travels as a byte 0/1,
//! `char` as a u32 scalar value. Link names are `h` followed by the hex digest of the
//! instance key ([`InstanceKey::digest`]). The context parameter and the failure
//! status are the FORM v1a additions to this convention (Native ABI, above).
//! The native emitters carry a fixed record of one or two scalar leaves as
//! separate values for an internal view or take argument or a destination result.
//! They use the layout's byte offsets to reconstruct places where the body needs
//! them. Mutating loans keep the caller's place.
//!
//! # Loans
//!
//! Every by-address parameter states how its place is lent for the call
//! ([`Loan`]), written `&mut t`, `&view t` or `&take t`. The extent is the whole
//! call, from entry to every exit, failure cleanup included. These are facts
//! `wf::own` proves for every admitted body (OWN-7..11); an emitter may rely on
//! them and may ignore them:
//! - `mut`: no other path reaches the place during the call;
//! - `view`: nothing writes the place during the call;
//! - `take`: the callee consumes the place, by reading it (into its own slot, as a
//!   front-lowered callee does at entry) or by dropping or moving out of it in
//!   place. Neither the callee nor anything else writes the place during the
//!   call. A copyable value may therefore be lent as `take` from a place other
//!   arguments still view.
//!
//! What `noalias` on a `take` parameter claims, exactly: during the call no
//! write reaches that memory through any other pointer, and the callee itself
//! never writes the caller's place (it writes only its own slot). That holds even
//! when a `view` of the same place is passed alongside, because neither is
//! written. `take` does not say the place is readonly in LLVM's sense (a drop in
//! place releases what it owns), and it does not say the pointer is not captured.
//!
//! An anchored `mut` loan (OWN-11, OWN-20) costs the form nothing: when a call whose result is
//! anchored to a `mut` parameter completes, `wf::own` turns that loan into a
//! freeze of the place for as long as the result lives, and a failed call leaves no
//! freeze. Freezes are checked by `wf::own`, as loans are, and no row carries them.
//! The facts stay sound across the transition: a `place_blind` parameter's address
//! is never returned and a `sealed` one's buffer never leaves (Roles), so no
//! anchored result points into a place an emitter took either licence on, and the
//! grow shadow (Growth) returns nothing that points into its slot.
//!
//! A `view` is not invariant beyond the call, and a `mut` place changes. The
//! destination is a fresh place the caller provides, exclusive like `mut`.
//!
//! wf refuses a body that writes or drops its own `view` parameter's place,
//! writes its own `take` parameter's place (store, copy to, set case, lending it
//! `mut` or as a destination), or lends a `mut` place, `mut` borrow or destination
//! that may share bytes with what another argument names.
//! A `take` freezes its parameter's own row. A `view` also freezes the storage
//! of every carrier in that row, recursively through inline fields, variants,
//! arrays and carrier elements. A box or counted handle in those bytes stays
//! frozen, while its payload follows the holder's access rules (Logs).
//! An ordinary scoped pointer lent from a viewed place retains its borrow.
//! A lend of a carrier shares its storage until its destination is refilled.
//!
//! For two arguments a place reaches further. A place is a root and the steps
//! from it, followed through base addresses, `pointer` results, block parameters
//! and pointers read from holder words: `a deref field k` and a walk from a
//! pointer read out of `a`'s word are one place, and a place behind a holder is
//! within reach of its holder. Two places under one root share bytes unless they
//! part at two different fields or cases, or at two constant `byte` windows that
//! do not meet; a run-time step stands for any part of the place before it. Two
//! places behind counted pointers to one node type may be one place, whatever
//! their roots. Otherwise distinct roots share nothing. A pointer parameter, an
//! `alloc` or runtime result and an unanchored call's result are roots of their
//! own: the caller's loans, or a fresh block, keep them apart. A call's anchored
//! result may point anywhere in its anchor arguments' places. A pointer read from
//! a word that is no holder word reaches what the body stores in any word that
//! word's place may share bytes with (directly, through a `copy`, or as a call's
//! anchored `dest` view or `mut` argument), and the word's place and its `deref`.
//! Two words of one parameter's place are taken to point apart, which the body
//! that fills the row proves when the row leaves it (`wf/own_names/rows.rs`).
//!
//! The test evaluator checks the same invariants as an independent oracle on every
//! call: a `mut` place or the destination overlaps no other argument's place, and
//! no write touches a `view` or `take` place while its call runs. It runs only
//! entries with no host arguments (front corpus cases, evaluator-backend laws).
//! Natively, running programs with loan-derived facts on and off is the net.
//!
//! # Roles
//!
//! [`roles::Facts`] gives some addresses of a body a storage role, and some
//! parameters facts. It derives them from the form itself, over the whole module
//! as the greatest fixpoint of its direct calls; nothing stores them. Two accesses (`read`, `store`,
//! either side of a `copy`) through addresses of different roles touch disjoint
//! bytes, or static bytes, which nothing writes, throughout one activation; other
//! roles may also read `ViewBuffers` bytes ([`roles`]). An emitter may rely on
//! that, and may ignore it. An address without a role makes no claim.
//! - A **carrier type** is an own record whose one field is a `seq` or `columns` of
//!   a plain element (a scalar, an array of plain elements, or an own record or
//!   variant of plain fields with no finalizer or clone body): `String`, `Bytes`,
//!   `List` or `Columns` of one. Its buffer holds plain bytes, never a carrier or a pointer.
//! - `Carrier(root)`: bytes of the carrier held in a slot of a carrier type, or
//!   lent by a `mut` or `take` parameter of one (Loans). The address reaches it
//!   through `pointer` values, `field 0` and constant `byte` steps, and stays
//!   within its 24 bytes. A parameter's entry value has its role only while no
//!   edge targets the entry block. `view` parameters get none, because two views
//!   of one place may be passed together.
//! - A buffer is storage reached through a carrier's data pointer by `index` or `byte`.
//!   Moves transfer buffers between carriers, so they share `Buffers` unless the body
//!   seals or views their carrier ([`roles`]). A view gives its buffer `ViewBuffers`.
//!   The verifier checks writes to that storage in every body.
//! - `Buffer(root)`: the buffers of a **sealed** `mut` or `take` parameter, whose
//!   buffer never changes hands within the body. Every address that reaches the
//!   carrier is a carrier-role word access, a `pointer` of one, or a `view` lend
//!   to a call, or a `mut` or `take` lend of the whole carrier to a direct callee
//!   with a known body (below) whose parameter there is itself sealed (so a
//!   recursion that lends its carriers on to itself keeps them sealed): it is
//!   never copied, lent otherwise, dropped or marked. A
//!   store to its data word stores a block this body allocated, and that block
//!   goes into no other data word. A pointer to the carrier or to its buffer is
//!   used only as an address base or in a comparison, and a buffer pointer also as
//!   a `free` or `alloc … like` operand. So no value carries a buffer in or out.
//! - A **place-blind** `mut`, `take` or `view` carrier parameter ([`roles::Facts::place_blind`]):
//!   its place's address is never a value. It is only an address base for reads,
//!   stores, copies, drops and case tests of its bytes, or lent whole to a direct
//!   callee with a known body that is blind at that position. It is never
//!   stored, compared, converted, returned, passed on an edge, passed as a value
//!   or to a runtime operation, an unknown or indirect callee, or marked. A caller may
//!   then lend a stand-in copy of the 24 bytes and copy it back on every exit,
//!   failure included (a `view` needs no copy back), and nothing can tell (Loans:
//!   no other path reaches the original meanwhile, and a frozen place does not
//!   change). In particular no anchored result (OWN-20) points into the stand-in. Sealed and blind are different facts: a body that
//!   moves its buffer through local carriers is blind but not sealed.
//! - A callee's body is **known** when it is in the module, or, for a function
//!   without a body, when another module linked into the same program holds the
//!   body with its code identity, the link name the call binds to
//!   ([`roles::Facts::program`], one greatest fixpoint over all their bodies).
//!   Facts are a function of those bodies alone: an emitter uses program facts
//!   only in an object whose key names every module it derived them from (the
//!   release unit names all its modules). An object keyed by one module uses that
//!   module's facts ([`roles::Facts::new`]). A declaration no module holds has
//!   no facts.
//!
//! This is what the language already guarantees. Slots are distinct. A `mut` or
//! `take` place overlaps no other argument (Loans) and lies outside the callee's
//! frame. A buffer is separately owned storage (OWN-3), static bytes or a view of
//! either, and it holds plain bytes. So two sealed parameters' buffers are disjoint at
//! entry, and no other carrier's buffer overlaps theirs except where both hold
//! the same static bytes. Counted headers, map storage, queues, region
//! records and provider handles have no role. LLVM can take one alias domain per
//! function and one scope per role; its inliner clones them. The test evaluator
//! derives the same roles on every call, and it stops the run when two roles of
//! one activation touch the same byte that is not static, save `ViewBuffers` reads.
//!
//! # Instances
//!
//! A module has one row for each closed layout identity, named by its
//! canonical type text including the package. Shapes reserve that row before
//! filling its references, including recursive ones; substitution and closure
//! import use the same reservation. Well-formedness refuses duplicate closed
//! names even before a call exposes unequal TypeIds. Rigid `$i` rows belong to
//! templates and do not identify closed types.
//!
//! A function row names an instance: a definition plus the canonical text of each
//! closed type argument and of each implementation chosen for a constraint. Sizes
//! are not part of the key: they are a function of the types and the target, and
//! sharing code between same-layout instances is an emitter's identical-code
//! folding, not identity. The driver collects the instances a program reaches and
//! caches them by digest; emitters materialise the bodies they are given. A
//! program whose instantiation keeps growing (`f[T]` calling `f[List[T]]`) is
//! refused by the driver as a compiler resource refusal (type-argument nesting or
//! instance count past the compiler's resource limit), never as a language error
//! and never by a depth rule in the language.
//!
//! `std.codec.of[T]` is never an instance and has no evaluator meaning. The checker
//! resolves each call by its type argument to that type's codec maker, which has the
//! signature `() -> Codec[T]` that `of` has (SEM-10): a call at a closed T is lowered
//! to the maker directly, and a call in a generic body at its parameter is the
//! template's rigid row `std.codec.of[$i]`, which becomes the maker's row when an
//! instance substitutes T: std's `of_X` beside `of` for a built-in T, otherwise the
//! row's own codec maker (`Shape::codec`). Well-formedness refuses a function row of
//! `std.codec.of` whose type argument is closed.
//!
//! An instance's signature is the closed signature of its substituted types: a parameter of a type argument is carried the way that type is carried in a
//! closed function. Each type row publishes how ([`Carried`], text `value s`,
//! `value ptr`, `nothing`, or nothing written for by address), written by the
//! producer from the same rule its closed signatures use, so an importer or
//! materialiser reads the row and never classifies a body: a scalar `u64`, the
//! one-field record `W { x: u64 }` and the tuple `(u64,)` all have the body
//! `{ 0: u64 }`, and only the first is `value u64`. By value: every scalar type
//! (integers, `bool`, `char`, `f32`, `f64`) as itself; a plain function, `Region` and
//! `Writer` as `ptr`; a capability, `Args`, `Unique` and `Site` as a `u64` word; a
//! `View[T]` as `T`; and an own or fixed-layout region variant whose bytes are one word
//! as that word. A variant is one word when all its cases are fieldless (the tag, `u8`,
//! `u16` or `u32`), or when one case holds one field, every other case is fieldless and
//! the field leaves spare values for them: a `bool` (`u8`), a `char` (`u32`), a
//! one-field record of either, or such a variant, so `Option[char]` is `value u32` with
//! `None` as 0x110000 and `Option[Option[bool]]` is `value u8`. `()`, `Never` and the
//! error type carry nothing (the parameter is dropped). Everything else, tuples,
//! arrays, records, other variants, handles to runtime data (strings, lists, maps,
//! boxes, tasks, channels, host files, causes) and closures, is passed by address and
//! returned through `dest`. A body holds a word variant in a place as any variant; the
//! boundary loads and stores its word. Layout refuses a row carried unlike its body:
//! on a record `value s` needs exactly one field of scalar `s`, `value ptr` one `fn` or
//! `borrow` field, `nothing` no field; on a variant `value s` needs the word rule's `s`
//! and a layout whose tag fills the word. `samples/scalar-rows.core` shows less[u64] by
//! value beside less[W] by address.

#[cfg(test)]
hirsel_guard::install!();

pub mod address;
pub mod byte_scopes;
pub mod capture;
pub mod contain;
pub mod coverage;
pub mod debug_bundle;
pub mod decode;
pub mod extent;
pub mod failure;
pub mod fills;
mod ir;
pub mod law;
pub mod liveness;
pub mod native_layout;
pub mod normal;
pub mod null_guard;
pub mod release_recipe;
pub mod renumber;
pub mod result_cases;
pub mod returnable;
pub mod roles;
pub mod source;
pub mod static_data;
pub mod step_contexts;
pub mod stream;
mod target;
pub mod text;
pub mod wf;
pub use address::{CodeRow, builtin_address, code_addresses, code_revision, is_versioned_builtin};
pub use hirsel_core_layout::{FuncRef, TypeRef, intern_shape};
pub use ir::*;
pub use target::{select as select_target, unsupported as unsupported_reason};

#[cfg(test)]
mod tests;
