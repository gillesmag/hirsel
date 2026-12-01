# List

[API overview](../API.md). [Operations and contracts](../list.hirsel).

This module extends core's List operations; Bytes is List[u8], so the helpers
also apply to byte lists. A list owns a 24-byte header and a capacity-sized block
charged to the limit where it was made. Growth reserves max(needed, 4, 2 * capacity)
before refunding the old block. Removal does not shrink or allocate.
Returned element views anchor to and freeze the list. Bounds checks and refused
growth precede mutation as stated in each source contract.

A refused growth raises `Capacity`; the element passed to `list.push`
is cleaned with the unwound frame. `list.try_reserve` returns the refusal as a
value for inline recovery. Plain elements may be passed as `x` without `take`.

`list.find_byte` returns the first absolute byte index in a checked range.
`list.find_byte2`, `list.find_byte3` and `list.find_byte4` accept several byte values.
`list.starts_with` compares the list with a prefix of the same element type.
Both allocate nothing.

`list.sort` sorts in place without preserving the order of equal keys. It runs
in O(len) on nondecreasing or strictly descending input and O(len log len) in
the worst case. A failing comparator or one that does not give a total order
leaves every original element in the list. Use core's `list.sort_ordered(mut xs)`
for the natural order. It sorts fixed-width integers without allocating and
uses the stable comparison sort for other ordered types.

`list.map(mut out, xs, f)` and `list.try_map(mut out, xs, f)` call their
callbacks in list order and append the results to `out`, reserving room for
`len(xs)` more elements first, so an `out` sized for them does not grow. A refused reservation raises `Capacity` before the
callback runs. `map` cannot collect views. `try_map` stops at the first
`Error` and returns it, with `out` truncated back to its entry length. A `?` within the callback exits only that
callback. Scoped callbacks cannot wait. Use a `for` loop for waiting
calls.

`list.retain` keeps matching elements in order without allocating. It cleans
removed elements after the last predicate call. A failing predicate leaves
every original element in the list exactly once, in unspecified order. The
predicate cannot capture the list.

`list.find` and `list.position` stop at the first match, returning a view or
an index respectively. Both return `None` if no element matches. The view
freezes the list while it lives. Use `position` to find an element for mutation
because Hirsel has no mutable views.

Core's `list.prefetch(xs, i)` hints that `xs[i]` will be read soon, as
`__builtin_prefetch` does in C. An index past the end does nothing; the call never
fails, allocates nothing and takes no step. Issue it a few iterations ahead of the
read it serves, for example for the children of a heap node before descending.

`list.any` stops at the first match and returns `false` for an empty list.
`list.all` stops at the first nonmatch and returns `true` for an empty list.
All seven helpers accept non-plain elements and pass them to callbacks by view.
