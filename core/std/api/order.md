# Order

[API overview](../API.md). [Operations and contracts](../order.hirsel).

Comparisons use the `ordered` bound and core's Less, Equal and Greater values.
All six operations declare `noalloc`.
`compare`, `min`, `max`, `reverse` and `then` work over ordered scalars and
compositions. Scalar comparison is constant work; sequence comparison visits the
common prefix until the first difference or the shorter sequence's end.

`clamp[T: ordered + plain](x, lo, hi)` returns lo for x below lo, hi
for x above hi and x otherwise. It fails with `Fail` for inverted bounds
and uses at most three ordered comparisons.
