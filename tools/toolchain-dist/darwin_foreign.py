"""Install the relocatable Darwin foreign archive kit from distribution inputs."""
import hashlib
import json
from pathlib import Path
import shlex
import shutil
import sys

# The kit's files beside its `lib/` link stubs: copied from the sources, and written here.
COPIED = ('foreign-env.sh', 'foreign-archive.sh', 'foreign-lto.cmake', 'foreign-alloc.h', 'prepare-inputs.py')
WRITTEN = ('target.sh', 'darwin-cc', 'darwin-cxx', 'inputs.json')


def installed(libraries):
    """Every path `install` writes under its output, for the link kit's stub `libraries`."""
    return sorted([*(f'lib/{name}' for name in libraries), *COPIED, *WRITTEN])


def install(output, link_kit, llvm_lock, source, triple):
    row = json.loads((link_kit / 'manifest.json').read_bytes())['targets'][triple]
    output.mkdir(parents=True)
    stubs = output / 'lib'
    stubs.mkdir()
    for name in row['libraries']:
        shutil.copyfile(link_kit / triple / name, stubs / name)
    target = {
        'darwin_triple': row['llvm_triple'],
        'darwin_arch': row['llvm_triple'].split('-', 1)[0],
        'darwin_platform': row['platform_version_name'],
        'darwin_floor': row['floor'],
    }
    (output / 'target.sh').write_text(''.join(f'{name}={shlex.quote(value)}\n' for name, value in target.items()))
    for name in COPIED:
        shutil.copyfile(source / name, output / name)
    shutil.copyfile(source / 'foreign-cc.sh', output / 'darwin-cc')
    (output / 'darwin-cxx').symlink_to('darwin-cc')
    for name in ('darwin-cc', 'foreign-archive.sh'):
        (output / name).chmod(0o755)

    records = {}
    for line in llvm_lock.read_text().splitlines():
        fields = line.split()
        if fields and not fields[0].startswith('#'):
            records[fields[0]] = fields[1:]

    def llvm(key):
        digest, size, location = records[key]
        url = location if location.startswith('https://') else f"{records['asset_pool'][0]}/{location}"
        return {'url': url, 'size': int(size), 'sha256': digest}

    metadata = {
        'target': triple,
        'link_stubs': {name: hashlib.sha256((stubs / name).read_bytes()).hexdigest() for name in row['libraries']},
        'llvm': {
            'Linux-x86_64': {'bootstrap': llvm('bootstrap_llvm'), 'linker': llvm('static_lld')},
            'Linux-aarch64': {'bootstrap': llvm('bootstrap_llvm_aarch64'), 'linker': llvm('static_lld_aarch64')},
            'Darwin-arm64': {'tools': llvm('darwin_llvm'), 'compiler': llvm('darwin_clang')},
        },
        'llvm_version': records['llvm_version'][0],
        'zig': json.loads((source / 'zig-headers.lock.json').read_bytes()),
    }
    (output / 'inputs.json').write_text(json.dumps(metadata, indent=2, sort_keys=True) + '\n')
    # notices.py classifies the shipped kit from `installed` without building it.
    written = sorted(p.relative_to(output).as_posix() for p in output.rglob('*') if not p.is_dir())
    if written != installed(row['libraries']):
        raise ValueError(f'darwin_foreign.installed does not name what install wrote: {written}')


if __name__ == '__main__':
    output, link_kit, llvm_lock, source, triple = sys.argv[1:]
    install(Path(output), Path(link_kit), Path(llvm_lock), Path(source), triple)
