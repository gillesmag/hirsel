"""Emit memory cases as JSON lines, including the enclosing backing on every outcome."""
import json


def cases(n):
    for length in [0, n - 1, n, n + 1, 2*n - 1]:
        for base in [0, 1]:
            before = list(range(1, base + length + n + 1))
            source = list(range(100, 100 + n))
            for at in sorted({0, 1, max(0, length-n), max(0, length-n+1), 2**64 - 1}):
                valid = at <= length and n <= length-at
                for op in ("lanes", "set_lanes"):
                    after = before.copy()
                    result = []
                    if valid:
                        if op == "lanes":
                            result = before[base+at:base+at+n]
                        else:
                            after[base+at:base+at+n] = source
                    yield dict(op=op, base=base, length=length, at=at, before=before,
                               packet=source, after=after, result=result, steps=1, admit=0,
                               outcome="ok" if valid else "Bounds")
    before = list(range(1, n+1))
    source = [100+i for i in range(n)]
    for k in (0, n, n+1):
        for growth in ("admitted", "refused"):
            outcome = "Bounds" if k > n else "Capacity" if k and growth == "refused" else "ok"
            yield dict(op="put_lanes", before=before, capacity=n, k=k, growth=growth, packet=source,
                       after=before + source[:k] if outcome == "ok" else before, steps=1,
                       outcome=outcome)
    for name, steps, outcome, after in [
        ("empty_loop", 0, "ok", before),
        ("store_then_bounds", 1, "Bounds@second", source),
        ("exhausted_before_store", 0, "OutOfTime@store", before),
    ]:
        yield dict(scenario=name, before=before, packet=source, after=after,
                   completed_packet_steps=steps,
                   outcome=outcome)


if __name__ == "__main__":
    for width, n in ((32,4), (32,8), (64,2), (64,4)):
        for row in cases(n):
            for field in ("before", "after", "packet", "result"):
                if field in row:
                    row[field] = [f"{bits:0{width//4}x}" for bits in row[field]]
            print(json.dumps(dict(shape=f"f{width}x{n}", **row), separators=(",", ":")))
