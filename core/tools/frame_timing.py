import re


SCHEMA = "hirsel.frame-timing/2"
HEADER = re.compile(r"frames hz=(\d+) frames=(\d+) calls_settled=(\d+) pages=\d+ missed_arrivals=(\d+)")
FRAME = re.compile(r"frame scheduled_start=(\d+) actual_start=(\d+) completion=(\d+)")
PERCENTILES = {"p50": 50, "p99": 99, "max": 100}


def report(stdout, hz, seconds):
    headers, frames = [], []
    for line in stdout.splitlines():
        if match := HEADER.fullmatch(line):
            headers.append(tuple(map(int, match.groups())))
        elif match := FRAME.fullmatch(line):
            frames.append(tuple(map(int, match.groups())))
        elif line.startswith(("frames ", "frame ")):
            raise ValueError(f"{hz} Hz: invalid frame timing line: {line}")
    expected = hz * seconds
    if (expected <= 0 or len(headers) != 1 or headers[0][:3] != (hz, expected, expected)
            or len(frames) != expected):
        raise ValueError(f"{hz} Hz: expected {expected} timed and settled frames")
    period = 1_000_000_000 // hz
    work_ns, arrival_ns = [], []
    prior_completion = 0
    missed = 0
    for index, (scheduled, actual, completion) in enumerate(frames):
        if scheduled != index * period or not max(scheduled, prior_completion) <= actual < completion:
            raise ValueError(f"{hz} Hz: invalid timestamps for frame {index}")
        work_ns.append(completion - actual)
        arrival_ns.append(completion - scheduled)
        missed += actual - scheduled >= period
        prior_completion = completion
    if missed != headers[0][3]:
        raise ValueError(f"{hz} Hz: missed arrivals disagree with the frame timestamps")
    work_ns.sort()
    arrival_ns.sort()
    metrics = {stat: {"work_ns": work_ns[(expected - 1) * percentile // 100],
                      "arrival_ns": arrival_ns[(expected - 1) * percentile // 100]}
               for stat, percentile in PERCENTILES.items()}
    return metrics | {"over_budget": {"over": sum(latency > period for latency in arrival_ns),
                                      "missed_arrivals": missed}}
