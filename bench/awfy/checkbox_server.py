"""A private Checkbox server for one board sample, started on its own CPU and stopped afterwards."""
from contextlib import contextmanager
import os
from pathlib import Path
import signal
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]
CAP = ROOT / "tools/capped"


def owns_listener(pid, address):
    process = Path(f"/proc/{pid}")
    port = f"{int(address.rsplit(':', 1)[1]):04X}"
    with (process / "net/tcp").open() as sockets:
        next(sockets)
        listening = {f"socket:[{fields[9]}]" for fields in map(str.split, sockets)
                     if fields[1] == f"0100007F:{port}" and fields[3] == "0A"}
    for descriptor in (process / "fd").iterdir():
        try:
            if str(descriptor.readlink()) in listening:
                return True
        except FileNotFoundError:
            continue
    return False


@contextmanager
def private_server(command, address, out, env, cpu, cwd=ROOT):
    pidfile = out / "server.pid"
    boot = ["sh", "-c", 'echo "$$" > "$1"; shift; exec "$@"', "checkbox-board", pidfile]
    with (out / "server.log").open("wb") as log:
        with subprocess.Popen(["taskset", "-c", str(cpu), CAP, *boot, *command],
                              cwd=cwd, env=env, stdout=log, stderr=log) as process:
            while not pidfile.exists() and process.poll() is None:
                time.sleep(0.05)
            pid = int(pidfile.read_text()) if pidfile.exists() else None
            try:
                expected = Path(command[0]).resolve()
                while process.poll() is None:
                    try:
                        if pid is not None and Path(f"/proc/{pid}/exe").resolve() == expected and owns_listener(pid, address):
                            break
                    except FileNotFoundError:
                        pass
                    time.sleep(0.05)
                else:
                    raise RuntimeError(f"private checkbox server exited before listen: {process.returncode}")
                yield pid
            finally:
                if process.poll() is None and pid is not None:
                    try:
                        comm = subprocess.run(["ps", "-o", "comm=", "-p", str(pid)],
                                              capture_output=True, text=True)
                        if (comm.stdout.strip() == Path(command[0]).name[:15]
                                and Path(f"/proc/{pid}/exe").resolve() == Path(command[0]).resolve()):
                            os.kill(pid, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
