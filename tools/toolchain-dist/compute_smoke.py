"""Check installed compute products against their uncompressed release ceilings."""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
STD = '("std", Toolchain(package: "std", major: 1, authority: []))'
DOC = '("doc", Toolchain(package: "doc", major: 1, authority: []))'
# Package, source fixture, selected entry, toolchain dependencies, ceiling in KiB.
FIXTURES = (
    ('scalar', None, 'identity', (), 32),
    ('rules', 'core/programs/checkbox_rules/rules.hirsel', 'validate_bit', (), 96),
    ('numbers', 'core/programs/wasm_numbers/numbers.hirsel', 'parse_decimal', (STD,), 128),
    ('docs', 'crates/hirsel-core-driver/examples/wasm_compute/docs.hirsel', 'apply_patch', (DOC, STD), 726),
)


def check(compiler, work):
    with tempfile.TemporaryDirectory(prefix='compute-smoke-', dir=work) as temporary:
        scratch = Path(temporary)
        env = {'PATH': '', 'HOME': str(scratch), 'TMPDIR': str(scratch), 'HIRSEL_JOBS': '1'}
        for name, source, entry, deps, kib in FIXTURES:
            package = scratch / name
            package.mkdir()
            (package / 'hirsel.hcfg').write_text(
                f'pkg_v1.Package(name: "app.example/{name}", version: "1.0.0", charge: ChargeV1, '
                f'sources: [("{name}.hirsel", "{name}")], dependencies: [{", ".join(deps)}])\n')
            (package / f'{name}.hirsel').write_text(
                (ROOT / source).read_text() if source else 'pub fn identity(value: u64) -> u64 { value }\n')
            with tempfile.TemporaryDirectory(dir=scratch) as store:
                selection = [package, '--target', 'wasm32-unknown-unknown', '--store', store,
                             '--entry', f'app.example/{name}@1/{name}/{entry}']
                wasm = scratch / f'{name}.wasm'
                subprocess.run([compiler, 'build', *selection, '-o', wasm], cwd=scratch, env=env, check=True)
                size = wasm.stat().st_size
                if size > kib * 1024:
                    raise ValueError(f'{name} compute module is {size} bytes, over {kib} KiB')
                if name == 'scalar':
                    sdk = scratch / 'sdk'
                    subprocess.run([compiler, 'sdk', 'ts', *selection, '--output', sdk],
                                   cwd=scratch, env=env, check=True)
                    if wasm.read_bytes() != (sdk / 'compute.wasm').read_bytes():
                        raise ValueError('installed build and sdk ts emitted different compute bytes')
                    if sum((sdk / file).stat().st_size for file in ('index.js', 'codec.js')) >= 32 * 1024:
                        raise ValueError('scalar compute loader and codec exceed 32 KiB')
                print(f'dist: installed {name} compute module {size} bytes (ceiling {kib} KiB)', flush=True)
