# Playout time

`std.playout.new(rate, history, min_us, max_us)` starts a bounded history for one
stream. `observe` takes an extended timestamp in ticks and a local monotonic arrival
in microseconds. Transit is arrival minus the timestamp converted to integer
microseconds. `offset_us` returns the smallest transit in the history, or `None` when empty.

`target_us` takes the nearest-rank 95th percentile of transit above that minimum,
rounds up to the end of its 1 ms bucket, and clamps to the configured bounds.
An empty history yields `min_us`. Both queries read only the supplied history.
