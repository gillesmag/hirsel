"""Admission and queue deadlines for the shared qualification runner."""

from contextlib import contextmanager
from dataclasses import dataclass
import fcntl
import json
from pathlib import Path
import signal
import subprocess
import sys
import time


LOCAL_CPUS = 4
LOCAL_MEMORY_KIB = 8 * 1024 * 1024
REMOTE_LIMIT = 32
QUEUE_SECONDS = 900


@dataclass(frozen=True)
class Leaf:
    label: str
    remote: bool
    cpus: int
    memory_kib: int
    predicted_seconds: float
    configuration: str = ""


def configured_leaves(records, labels, timings, *, local_execution):
    """Bind the physical selection to its configured test requests."""
    selection = {label.removeprefix("root") for label in labels}
    if len(selection) != len(labels):
        raise ValueError("the selection repeats a physical leaf")
    leaves = {}
    for configured, attrs in records.items():
        target, separator, configuration = configured.partition(" (")
        label = target.removeprefix("root")
        if not separator or label not in selection or label in leaves:
            raise ValueError(f"unexpected configured leaf {configured}")
        cpus, memory, _ = attrs["request"]
        pool = attrs["pool"]
        if type(pool) is not bool:
            raise ValueError(f"{configured} has no declared placement")
        leaves[label] = Leaf(label, pool and not local_execution, int(cpus), int(memory),
                             timings.get(label, 0), configuration.removesuffix(")"))
    if missing := selection - leaves.keys():
        raise ValueError(f"missing configured leaves {', '.join(sorted(missing))}")
    return list(leaves.values())


def waves(leaves):
    """Reserve each wave before Buck prepares any of its selected requests."""
    pending = sorted(leaves, key=lambda leaf: (-leaf.predicted_seconds, leaf.label))
    if len({leaf.label for leaf in pending}) != len(pending):
        raise ValueError("the selection repeats a physical leaf")
    for leaf in pending:
        if (leaf.cpus <= 0 or leaf.memory_kib <= 0
                or not leaf.remote and (leaf.cpus > LOCAL_CPUS or leaf.memory_kib > LOCAL_MEMORY_KIB)):
            raise ValueError(f"{leaf.label} has no admissible CPU and memory request")
    while pending:
        waiting, admitted = [], []
        remote, cpus, memory = 0, 0, 0
        for leaf in pending:
            if leaf.remote:
                fits = remote < REMOTE_LIMIT
                remote += int(fits)
            else:
                fits = cpus + leaf.cpus <= LOCAL_CPUS and memory + leaf.memory_kib <= LOCAL_MEMORY_KIB
                if fits:
                    cpus += leaf.cpus
                    memory += leaf.memory_kib
            (admitted if fits else waiting).append(leaf)
        yield admitted
        pending = waiting


class AdmissionTimeout(TimeoutError):
    """Another qualification run held the checkout past the admission deadline."""


@contextmanager
def admission(root, seconds=QUEUE_SECONDS):
    path = Path(root) / ".buck2" / "qualification.lock"
    deadline = time.monotonic() + seconds
    with path.open("a") as lock:
        while True:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise AdmissionTimeout(f"qualification checkout admission exceeded {seconds} s") from None
                time.sleep(min(remaining, 0.1))
            else:
                break
        yield


def physical_label(target):
    return target["package"].removeprefix("root") + ":" + target["name"]


class QueueWatch:
    """Follow stock Buck TestRun executor queue spans as they are written."""

    def __init__(self, path, seconds):
        self.path = path
        self.seconds = seconds
        self.wall_base = time.time() - time.monotonic()
        self.offset = 0
        self.tests = {}
        self.active = {}
        self.elapsed = {}
        self.exceeded = set()

    def update(self, event):
        span = event["span_id"]
        data = event["data"]
        if start := data.get("SpanStart"):
            self.start(span, event["parent_id"], event["timestamp"], start["data"])
        elif end := data.get("SpanEnd"):
            self.tests.pop(span, None)
            queue = self.active.pop(span, None)
            if queue is not None:
                label, _ = queue
                self.elapsed[label] = self.elapsed.get(label, 0) + end["duration_us"] / 1e6
                if self.elapsed[label] >= self.seconds:
                    self.exceeded.add(label)

    def start(self, span, parent, timestamp, data):
        if test := data.get("TestRun"):
            self.tests[span] = physical_label(test["suite"]["target_label"]["label"])
        elif parent in self.tests:
            stage = data.get("ExecutorStage", {}).get("stage", {})
            remote = stage.get("Re", {}).get("stage", {})
            local = stage.get("Local", {}).get("stage", {})
            if any(name.startswith("Queue") for name in remote) or "Queued" in local:
                seconds, nanos = timestamp
                self.active[span] = (self.tests[parent], seconds + nanos / 1e9)

    def expired(self, now=None):
        if self.path.is_file():
            with self.path.open("rb") as source:
                source.seek(self.offset)
                for line in source:
                    if not line.endswith(b"\n"):
                        break
                    if event := json.loads(line).get("Event"):
                        self.update(event)
                    self.offset += len(line)
        now = self.wall_base + time.monotonic() if now is None else now
        return sorted(self.exceeded | {
            label for label, started in self.active.values()
            if now - started + self.elapsed.get(label, 0) >= self.seconds
        })


@dataclass(frozen=True)
class Batch:
    labels: tuple[str, ...]
    returncode: int
    build_report: Path
    event_log: Path
    output: Path
    queue_expired: tuple[str, ...]


def execute_wave(root, buck, directory, leaves, *, options=(), queue_seconds=QUEUE_SECONDS):
    """Run one stock Buck client and retain its completed and canceled evidence."""
    directory.mkdir()
    report = directory / "build-report.json"
    events = directory / "events.json-lines"
    output = directory / "console.log"
    watch = QueueWatch(events, queue_seconds)
    labels = tuple(leaf.label for leaf in leaves)
    command = [buck, "test", "-j", str(LOCAL_CPUS), "--ignore-tests-attribute", "--console", "simple",
               "--build-report", report, "--event-log", events, *options, *labels]
    expired = []
    with (output.open("wb") as log,
          output.open(errors="backslashreplace") as console,
          subprocess.Popen(command, cwd=root, stdout=log, stderr=subprocess.STDOUT) as process):
        try:
            while process.poll() is None:
                emit_console(console)
                if expired := watch.expired():
                    break
                try:
                    process.wait(timeout=0.25)
                except subprocess.TimeoutExpired:
                    pass
        finally:
            if process.poll() is None:
                # The stock runner has no per-leaf cancellation API. Keep
                # every completed result from this client on interruption.
                process.send_signal(signal.SIGINT)
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
            emit_console(console)
    queue_expired = tuple(sorted(set(expired) | set(watch.expired())))
    return Batch(labels, process.returncode, report, events, output, queue_expired)


def emit_console(console):
    if output := console.read():
        sys.stdout.write(output)
        sys.stdout.flush()


def run(root, buck, directory, leaves, *, options=()):
    """Yield per-wave evidence while the checkout has one coordinator."""
    with admission(root):
        for index, leaves_in_wave in enumerate(waves(leaves), 1):
            yield execute_wave(root, buck, directory / f"wave-{index:03}", leaves_in_wave, options=options)
