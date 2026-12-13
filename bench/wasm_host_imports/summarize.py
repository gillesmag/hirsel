"""Summarize one isolated release import_floor log. No third-party packages."""

from math import ceil
from statistics import median, linear_regression
import sys


def quantiles(values):
    ordered = sorted(values)
    assert len(ordered) == 30
    return (median(ordered), ordered[ceil(.95 * len(ordered)) - 1], ordered[-1])


def main(source):
    rows = {}
    probes = {}
    arms = ('Rust', 'Wasmtime', 'Task')
    counts = [0, 1, 16, 256, 4096]
    for line in source:
        if line.startswith('sample '):
            alloc, batch, count, arm, elapsed, blocks, checksum, steps = map(int, line.split()[1:])
            assert checksum == count * (count + 1) // 2
            assert steps == (10 * count + 20) // 16 + (1 + 2 * alloc) * count
            key = alloc, batch, count, arm
            assert key not in rows
            rows[key] = elapsed, blocks
        if line.startswith('probe '):
            batch, enabled, elapsed = map(int, line.split()[1:])
            assert (batch, enabled) not in probes
            probes[batch, enabled] = elapsed
    assert len(rows) == 900 and len(probes) == 60
    for workload, name in enumerate(('Scalar', 'Bump and free')):
        print(f'\n### {name}\n')
        print('| Calls | Arm | p50 µs | p95 µs | p99 µs | Allocations min–max |')
        print('|---:|:---|---:|---:|---:|---:|')
        for n in counts:
            for a, label in enumerate(arms):
                times, blocks = zip(*(rows[workload, b, n, a] for b in range(30)))
                p, q, r = quantiles([t / 1000 for t in times])
                print(f'| {n} | {label} | {p:.3f} | {q:.3f} | {r:.3f} | {min(blocks)}–{max(blocks)} |')
        slopes = [[linear_regression(counts, [rows[workload, b, n, a][0] for n in counts]).slope
                   for b in range(30)] for a in range(3)]
        print('\n| Marginal ns/call | p50 | p95 | p99 |')
        print('|:---|---:|---:|---:|')
        for label, series in zip(arms, slopes):
            print(f'| {label} | %.2f | %.2f | %.2f |' % quantiles(series))
        for a in (0, 1):
            delta = [x - y for x, y in zip(slopes[2], slopes[a])]
            print(f'| Task minus {arms[a]} | %.2f | %.2f | %.2f |' % quantiles(delta))
    paired = [(probes[b, 1] - probes[b, 0]) / 100000 for b in range(30)]
    print('\nCancellation probe minus empty control in ns, p50 %.3f, p95 %.3f, p99 %.3f.' % quantiles(paired))


if __name__ == '__main__':
    with open(sys.argv[1], encoding='utf-8') as stream:
        main(stream)
