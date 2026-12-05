"""Refuse measured host monoliths before sync writes the generated Buck graph."""

import math
import re


MAX_UNSHARDED_HOST_SECONDS = 300
STORE = 'core/tools/store_tests.py'
RUNNER = 'core/tools/runner_tests.py'
SPLIT_REPORT = 'split-slow-local-targets-5242/REPORT.md'
S1_REPORT = 'm1b2/30248/REPORT.md'

# One current shard already exceeds the ceiling, so regenerating its full backend
# as a single action would exceed it too. The full former Store S1 target reached
# the 89-minute stop documented in 6276/REPORT.md.
STORE_SHARD_SECONDS = {
    ('llvm', '1/16'): 462.0,
    ('llvm', '2/16'): 564.7,
    ('llvm-release', '1/16'): 1539.9,
    ('llvm-release', '2/16'): 1486.3,
}
STORE_BACKEND_FLOOR = {'cranelift': (5400, 'm1b2/run-store-cranelift-compile-stall-30076.md'),
                       'llvm': (462.0, S1_REPORT), 'llvm-release': (1539.9, S1_REPORT)}

# 5242 measured these host actions after splitting the old Runner aggregates.
# Each except persistent calls selects one named law on one backend. The
# persistent-call partition keeps the evaluator and placement checks for two laws.
RUNNER_SECONDS = {
    ('r0-crash-cross', ('llvm',)): 408,
    ('r0-crash-order', ('llvm',)): 408,
    ('r1-calls-persistent', ('evaluator', 'cranelift')): 372,
    ('idle-stop-core', ('llvm',)): 432,
    ('wake-report', ('cranelift',)): 372,
    ('wake-report', ('llvm',)): 588,
    ('deadline', ('llvm',)): 318,
    ('activation', ('llvm',)): 366,
}

# Historical aggregate labels stay refused if a generator accidentally emits them.
# For a reported stall or an estimate from one sub-action, use the observed floor.
MONOLITH_SECONDS = {
    'core-runner-r0': (2100, SPLIT_REPORT),
    'core-runner-r1': (432, SPLIT_REPORT),
    'core-observe-drive': (540, SPLIT_REPORT),
    'core-observe-model-calls': (708, SPLIT_REPORT),
    'core-observe-model-store': (360, SPLIT_REPORT),
    'core-observe-model-subs': (306, SPLIT_REPORT),
    'core-store-s1': (5340, '6276/REPORT.md'),
    'core-store-s2': (462, SPLIT_REPORT),
    'core-store-s3': (486, SPLIT_REPORT),
}


def values(args, option):
    return tuple(value for flag, value in zip(args, args[1:]) if flag == option)


def numbered_shard(value):
    match = re.fullmatch(r'([1-9][0-9]*)/([1-9][0-9]*)', value)
    if match is None:
        return False
    shard, count = map(int, match.groups())
    return count > 1 and shard <= count


def host_timing(name, script, args, expected=None, partition=None):
    """Return a generated comment or refuse an unsharded action over five minutes.

    A new estimate is `(seconds, evidence)`. An explicit partition is a tuple
    of `(selector arguments, reason)`; the action must actually pass that
    selector. Cite the exhaustive partition test or name the singleton law.
    """
    estimates = []
    if expected is not None:
        seconds, source = expected
        if type(seconds) not in (int, float) or not 0 <= seconds < math.inf or not source.strip():
            raise ValueError(f'//:{name}: expected wall time must include seconds and evidence')
        estimates.append(expected)
    if name in MONOLITH_SECONDS:
        estimates.append(MONOLITH_SECONDS[name])
    split = None
    if script == STORE and '--checker-only' not in args:
        engines = values(args, '--backend') or tuple(STORE_BACKEND_FLOOR)
        shards = values(args, '--native-shard')
        if len(engines) == 1 and engines[0] in STORE_BACKEND_FLOOR:
            if len(shards) == 1 and numbered_shard(shards[0]) and '--schedules-only' not in args:
                split = f'Store package shard {shards[0]}'
                if (measurement := STORE_SHARD_SECONDS.get((engines[0], shards[0]))) is not None:
                    estimates.append((measurement, S1_REPORT))
            elif '--schedules-only' in args and not shards:
                split = 'follow_schedules in the scripted runtime'
            elif '--smoke' in args and not shards:
                split = 'the named store_tests.RELEASE_SMOKE laws'
        if not split:
            estimates.extend(STORE_BACKEND_FLOOR[engine] for engine in engines if engine in STORE_BACKEND_FLOOR)
    if script == RUNNER:
        parts = values(args, '--part')
        engines = values(args, '--backend')
        if not parts or parts in (('r0',), ('r1',), ('r0-crash',), ('idle-stop',)):
            estimates.append((432, SPLIT_REPORT))
        elif len(parts) == 1 and (measurement := RUNNER_SECONDS.get((parts[0], engines))):
            estimates.append((measurement, SPLIT_REPORT))
            split = f'Runner partition {parts[0]}'
    if partition is not None:
        selector, reason = partition
        if (len(selector) < 2 or not selector[0].startswith('--') or not reason.strip()
                or not any(tuple(args[i:i + len(selector)]) == tuple(selector) for i in range(len(args)))):
            raise ValueError(f'//:{name}: partition annotation must name an argument selector and reason')
        split = reason
    if not estimates:
        return f'# Host test selection: {split}\n' if split else ''
    seconds, source = max(estimates)
    if seconds > MAX_UNSHARDED_HOST_SECONDS and not split:
        raise ValueError(f'//:{name}: unsharded host test expected to exceed {MAX_UNSHARDED_HOST_SECONDS}s '
                         f'({seconds:g}s from {source}); shard it or document its singleton selector')
    comment = f'# Host timing evidence: {seconds:g}s ({source})'
    return comment + (f', {split}\n' if split else '\n')
