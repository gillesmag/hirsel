"""Reconcile raw clock boundaries, pair fresh processes and summarize the floor."""
import argparse
import json
from pathlib import Path
import random
from statistics import median

from run import ARMS, LOADS, WARM

COUNTERS = ('alloc', 'io_uring_enter', 'recvfrom', 'sendto', 'unit_park', 'worker_park',
            'MSG_RING', 'Mailbox::post', 'turn', 'empty', 'epoll_wait', 'direct')


def quantiles(xs):
    xs = sorted(xs)
    return [xs[(len(xs) * q + 999) // 1000 - 1] for q in (500, 990, 999)]


def diagnostic(folder, r):
    arm, count = r['arm'], r['completed']
    gaps, *owner = map(json.loads, (folder / f'{arm}.owner').read_text().splitlines())
    generator = (folder / f'{arm}.generator').read_text().splitlines()
    if len(owner) != count + WARM or len(generator) != count or not sum(gaps):
        raise ValueError(f'{arm} missing samples')
    stages, totals = [], [0] * len(COUNTERS)
    last = owner[WARM - 1][3]
    for line, rec in zip(generator, owner[WARM:], strict=True):
        scheduled, sent, end = map(int, line.split())
        ready, resume, wrote, alloc, *counters = rec
        if not scheduled <= sent <= end or not ready <= resume <= wrote:
            raise ValueError(f'{arm} invalid clock order')
        # The receiver on another core can run before the sending syscall
        # returns. Retain both signed overlaps to preserve the RTT identity.
        stages.append([sent - scheduled, ready - sent, resume - ready, wrote - resume, end - wrote])
        totals = [a + b for a, b in zip(totals, [alloc - last, *counters], strict=True)]
        last = alloc
    latency = quantiles(map(sum, stages))
    if latency != r['rtt'] or totals[3] != count:
        raise ValueError(f'{arm} trace did not reconcile with generator or send count')
    if arm.startswith('H-') and r['load'] in ('sparse', 'smoke') and not any(s[2] for s in stages):
        raise ValueError('missing Unit resumption')
    slow = [s for s in stages if sum(s) >= latency[1]]
    return dict(gaps=gaps, stages=list(map(quantiles, zip(*stages))),
                tail=list(map(median, zip(*slow))), rtt=latency,
                counts=dict(zip(COUNTERS, totals, strict=True)),
                overlaps=[sum(s[i] < 0 for s in stages) for i in [1, 4]],
                resumed=sum(s[2] > 0 for s in stages), count=count)


def read(folder):
    data = list(map(json.loads, (folder / 'rows.jsonl').read_text().splitlines()))
    rounds = 1 if folder.name == 'smoke' else 10
    if len(data) != len(ARMS) * (rounds + 1):
        raise ValueError(f'incomplete {folder}')
    groups = {arm: [] for arm in ARMS}
    traces = {}
    for i, r in enumerate(data):
        index, pos = divmod(i, len(ARMS))
        arm = ARMS[(index + pos) % len(ARMS)]
        if (r['round'], r['position'], r['arm'], r['seed'], r['trace']) != (
                index, pos, arm, index + 1, index == rounds):
            raise ValueError(f'unpaired {folder} row {i}')
        if (r['rate'] != data[0]['rate'] or r['offered'] != r['completed'] or
                r['refused'] or r['gaps'] or r['loss'] or any(r['host']['nr_throttled']) or
                any(r['after']) or bool(r['tape_bytes']) != (arm == 'H-tape')):
            raise ValueError(f'unmatched {folder} row {i}')
        platform = r['host']
        if not (platform['kernel'] and platform['isolated'] and platform['shield']
                and len(platform['cpus']) == len(r['sibling_share']) == 3
                and all(c['governor'] and c['siblings'] for c in platform['cpus'])
                and 0 in platform['nr_throttled'] and 0 in r['after']):
            raise ValueError(f'missing host evidence at {i}')
        if r['trace']:
            traces[arm] = diagnostic(folder, r)
            traces[arm].update(host=platform, sibling_share=r['sibling_share'])
        else:
            groups[arm].append(r)
    for arm, runs in groups.items():
        fields = ['floor', 'tape/echo' if arm == 'H-tape' else 'live/echo']
        for r in runs:
            if (r['revision'] != data[0]['revision'] or any(
                    r['sha256'][k] != data[0]['sha256'][k] for k in fields)):
                raise ValueError('mixed builds')
    return groups, traces


def bootstrap(values, draws):
    estimates = sorted(median(values[i] for i in ix) for ix in draws)
    return [median(values), estimates[249], estimates[9749]]


def summarize(folder):
    groups, traces = read(folder)
    rng = random.Random(1)
    draws = [rng.choices(range(10), k=10) for _ in range(10000)]
    for arm, runs in groups.items():
        paired = groups['H-main' if arm == 'H-spin50' else 'R-uring']
        if sum(r['completed'] for r in runs) < 1_000_000:
            raise ValueError('short steady cell')
        reference = groups['R-uring']
        yield dict(arm=arm, load=folder.name, rate=runs[0]['rate'],
                   revision=runs[0]['revision'], host=runs[0]['host'],
                   sibling_peak=max(max(r['sibling_share'].values()) for r in runs),
                   ratio=[bootstrap([r['rtt'][j] / p['rtt'][j] for r, p in zip(runs, reference)], draws)
                          for j in range(3)],
                   rtt=[bootstrap(x, draws) for x in zip(*(r['rtt'] for r in runs))],
                   delta=[bootstrap([r['rtt'][j] - p['rtt'][j] for r, p in zip(runs, paired)], draws)
                          for j in range(3)],
                   reference=paired[0]['arm'], trace=traces[arm],
                   cpu=median(r['cpu_ns'] / r['completed'] for r in runs),
                   idle=median(r['idle_ns'] / r['idle_wall_ns'] for r in runs),
                   goodput=median(r['completed'] * 1e9 / r['wall_ns'] for r in runs),
                   cycles=median(r['cycles'] / r['completed'] for r in runs),
                   instructions=median(r['instructions'] / r['completed'] for r in runs),
                   **{k: sum(r[k] for r in runs) for k in ('offered', 'completed', 'refused',
                                                          'loss', 'gaps', 'partial')})


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('out', type=Path)
    parser.add_argument('loads', nargs='*')
    args = parser.parse_args()
    for load in args.loads or LOADS:
        if load == 'smoke':
            groups, _ = read(args.out / load)
            print(json.dumps(dict(smoke='paired smoke and raw stages reconciled',
                                  host=groups['H-main'][0]['host'])))
        else:
            for summary in summarize(args.out / load):
                print(json.dumps(summary))
