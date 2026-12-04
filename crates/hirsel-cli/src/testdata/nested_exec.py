"""Kill a Hirsel Exec caller while its nested CLI has a live native entry."""
import hashlib
import json
import os
from pathlib import Path
import select
import socket
import subprocess
import sys

cli = Path(sys.argv[1]).resolve()
root = Path.cwd()
paths = {"XDG_CACHE_HOME": str(root / "cache"), "XDG_STATE_HOME": str(root / "state")}
env = dict(os.environ, **paths)
with socket.socket() as listener:
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    port = listener.getsockname()[1]
    leaf = root / "leaf"
    leaf.mkdir()
    (leaf / "main.hirsel").write_text(f"""pub fn main(n: Net) -> Result[(), Exit] waits {{
        let peer = result.unwrap(host.connect(n, Addr(ip: V4(127, 0, 0, 1), port: {port}u16), Never))
        let (take input, take output) = net.split(take peer)
        let mut read = take input
        let mut write = take output
        let mut data: Bytes = list.with_capacity(1)
        let _ = result.unwrap(host.send_pair(mut write, b"R", b"", Never))
        let _ = host.recv_bounded(mut read, mut data, 1, Never)
        Ok(())
    }}
""")
    grant = f"Net=Connect 127.0.0.1/32 {port}-{port}"
    args = ["run", str(leaf), "--grant", grant, "--store", str(root / "store")]
    push_args = "\n".join(f"        list.push(mut args, b{json.dumps(arg)})" for arg in args)
    forms = ", ".join(f"Lit({json.dumps(arg)})" for arg in args)
    fixed_env = ", ".join(f"({json.dumps(key)}, Fixed({json.dumps(value)}))" for key, value in paths.items())
    policy = root / "exec.hcfg"
    path = json.dumps(str(cli))
    digest = hashlib.sha256(cli.read_bytes()).hexdigest()
    policy.write_text(f'''exec_v1.Policy(profiles: [("cli", Profile(image: {path}, sha256: "{digest}",
        argv0: "hirsel", args: [[{forms}]], env: [{fixed_env}], dirs: [("work", {json.dumps(str(root))})]))])''')
    caller = root / "caller"
    caller.mkdir()
    (caller / "main.hirsel").write_text(f'''pub fn main(e: Exec) -> Result[(), Exit] waits {{
        let mut args: List[Bytes] = list.new()
{push_args}
        let launch = Launch(program: "cli", args: take args,
            env: list.new(), dir: "work", path: "", io: Streams(stdin: Discard, stdout: Discard, stderr: Discard))
        let Spawned(take child, _, _, _) = result.unwrap(std.process.spawn(e, launch))
        let mut proc = take child
        let _ = std.process.wait(mut proc, Never)
        Ok(())
    }}
''')
    request = f"{policy} cli"
    supervisor = root / "supervisor"
    subprocess.run([cli, "build", caller, "--grant", f"Exec={request}", "-o", supervisor],
                   env=env, check=True)
    with subprocess.Popen([supervisor, f"--hirsel-exec={request}"], env=env, stdout=subprocess.PIPE) as owner:
        try:
            ready, _, _ = select.select([listener, owner.stdout], [], [], 300)
            assert listener in ready, f"native entry never connected, caller status {owner.poll()}"
            conn, _ = listener.accept()
            with conn:
                conn.settimeout(10)
                assert conn.recv(1) == b"R"
                owner.kill()
                owner.wait()
                # Only the leaf owns this connection. No stdin close or other
                # request tells it to exit when its grandparent dies.
                assert conn.recv(1) == b"", "native entry survived the Exec caller"
        finally:
            if owner.poll() is None:
                owner.kill()
