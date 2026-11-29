"""Wall-clock budgets for board stages: past its budget, a stage's process tree is killed and
the stage raises OverBudget, so an overrun is that stage's own failure and never a hang."""
from contextlib import contextmanager, suppress
import os
from pathlib import Path
import signal
import time


class OverBudget(BaseException):
    """A board stage ran past its wall-clock budget. A BaseException, so no handler inside the stage absorbs it.
    `processes` holds the (pid, start time) of every descendant that was signalled when the budget expired."""

    def __init__(self, label, seconds, processes):
        self.label = label
        self.processes = processes
        super().__init__(f"over its {seconds:g} s budget")


_BUDGETS = []  # (deadline, label, seconds) of every running stage, outermost first.


def _arm_budget():
    if _BUDGETS:
        signal.setitimer(signal.ITIMER_REAL, max(min(_BUDGETS)[0] - time.monotonic(), 0.001))
    else:
        signal.setitimer(signal.ITIMER_REAL, 0)


def _process_start(pid):
    """The start time of `pid` in clock ticks, or None once it has exited."""
    try:
        return int(Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19])
    except (OSError, IndexError, ValueError):
        return None


def descendants():
    """Every live descendant of this process as (pid, start time). Stages run one at a time, so these are the
    running stage's processes, including commands that tools/capped moved into their own systemd scope."""
    children = {}
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            try:
                ppid = int((entry / "stat").read_text().rsplit(")", 1)[1].split()[1])
            except (OSError, IndexError, ValueError):
                continue
            children.setdefault(ppid, []).append(int(entry.name))
    found, pending = [], [os.getpid()]
    while pending:
        for pid in children.get(pending.pop(), ()):
            if (start := _process_start(pid)) is not None:
                found.append((pid, start))
                pending.append(pid)
    return found


def signal_processes(processes, signum):
    for pid, start in processes:
        if _process_start(pid) == start:
            with suppress(ProcessLookupError):
                os.kill(pid, signum)


def _budget_expired(signum, frame):
    if _BUDGETS:  # Empty only when the stage finished as its timer fired.
        _, label, seconds = min(_BUDGETS)
        # Signal the whole tree now: once subprocess.run kills its direct child, the grandchildren are orphans.
        processes = descendants()
        signal_processes(processes, signal.SIGTERM)
        raise OverBudget(label, seconds, processes)


def stop_overrun(processes, grace=30):
    """Kill whatever an overrun stage left running, so it cannot disturb the stages after it."""
    deadline = time.monotonic() + grace
    while any(_process_start(pid) == start for pid, start in processes) and time.monotonic() < deadline:
        time.sleep(0.2)
    signal_processes(processes, signal.SIGKILL)


@contextmanager
def stage_budget(label, seconds):
    """Interrupt the stage after `seconds` with OverBudget."""
    entry = (time.monotonic() + seconds, label, seconds)
    signal.signal(signal.SIGALRM, _budget_expired)
    _BUDGETS.append(entry)
    _arm_budget()
    try:
        yield
    finally:
        _BUDGETS.remove(entry)
        _arm_budget()
