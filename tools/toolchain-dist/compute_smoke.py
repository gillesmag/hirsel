"""Build a scalar module and its SDK using only an installed compiler."""
from pathlib import Path
import subprocess
import tempfile

MANIFEST = '''pkg_v1.Package(
    name: "app.example/compute",
    version: "1.0.0",
    charge: ChargeV1,
    sources: [("compute.hirsel", "compute")],
    dependencies: [],
)
'''


def check(compiler, work):
    with tempfile.TemporaryDirectory(prefix='compute-smoke-', dir=work) as scratch:
        scratch = Path(scratch)
        package = scratch / 'app'
        package.mkdir()
        (package / 'hirsel.hcfg').write_text(MANIFEST)
        (package / 'compute.hirsel').write_text('pub fn identity(value: u64) -> u64 { value }\n')
        env = {'PATH': '', 'HOME': str(scratch), 'TMPDIR': str(scratch), 'HIRSEL_JOBS': '1'}
        selection = [package, '--target', 'wasm32-unknown-unknown',
                     '--entry', 'app.example/compute@1/compute/identity']
        wasm = scratch / 'build' / 'identity.wasm'
        wasm.parent.mkdir()
        sdk = scratch / 'sdk'
        subprocess.run([compiler, 'build', *selection, '-o', wasm], cwd=scratch, env=env, check=True)
        subprocess.run([compiler, 'sdk', 'ts', *selection, '--output', sdk], cwd=scratch, env=env, check=True)
        if wasm.read_bytes() != (sdk / 'compute.wasm').read_bytes():
            raise ValueError('installed build and sdk ts emitted different compute bytes')
        if wasm.stat().st_size > 32 * 1024:
            raise ValueError(f'scalar compute module is {wasm.stat().st_size} bytes, over 32 KiB')
        if sum((sdk / name).stat().st_size for name in ('index.js', 'codec.js')) >= 32 * 1024:
            raise ValueError('scalar compute loader and codec exceed 32 KiB')
        print(f'dist: installed Wasm scalar and SDK matched ({wasm.stat().st_size} bytes)', flush=True)
