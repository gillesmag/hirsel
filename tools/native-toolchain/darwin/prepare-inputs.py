"""Materialize the kit's pinned compiler tools and headers in the caller's scratch."""
import hashlib
import json
from pathlib import Path, PurePosixPath
import platform
import shutil
import sys
import tarfile
import tempfile
import urllib.request


def sha256(path):
    with path.open('rb') as file:
        return hashlib.file_digest(file, 'sha256').hexdigest()


def fetch(pin, downloads):
    archive = downloads / pin['sha256']
    if archive.is_file() and archive.stat().st_size == pin['size'] and sha256(archive) == pin['sha256']:
        return archive
    request = urllib.request.Request(pin['url'], headers={'User-Agent': 'hirsel-darwin-kit'})
    with tempfile.NamedTemporaryFile(dir=downloads, delete=False) as file:
        temporary = Path(file.name)
        try:
            with urllib.request.urlopen(request, timeout=120) as response:
                shutil.copyfileobj(response, file)
            file.close()
            if temporary.stat().st_size != pin['size'] or sha256(temporary) != pin['sha256']:
                raise ValueError(f"{pin['url']}: size or SHA-256 differs from kit pin")
            temporary.replace(archive)
        finally:
            temporary.unlink(missing_ok=True)
    return archive


def extract(archive, output, keep=None):
    with tarfile.open(archive) as source:
        members = None if keep is None else (member for member in source if keep(member.name))
        source.extractall(output, members=members, filter='data')


def llvm_tree(host, pins, version, downloads, stage):
    llvm = stage / 'llvm'
    if host.startswith('Linux-'):
        extract(fetch(pins['bootstrap'], downloads), llvm)
        linker = llvm / 'bin/ld.lld'
        linker.unlink(missing_ok=True)
        shutil.copyfile(fetch(pins['linker'], downloads), linker)
        linker.chmod(0o755)
        return
    extract(fetch(pins['tools'], downloads), llvm)
    release = pins['compiler']['url'].rsplit('/', 1)[-1].removesuffix('.tar.xz')
    major = version.split('.')[0]
    compiler = f'{release}/bin/clang-{major}'
    resources = f'{release}/lib/clang/{major}'
    extract(fetch(pins['compiler'], downloads), stage,
            lambda name: name == compiler or name.startswith(resources + '/'))
    (stage / compiler).replace(llvm / 'bin/clang')
    (llvm / 'bin/clang++').symlink_to('clang')
    (llvm / 'bin/llvm-ranlib').symlink_to('llvm-ar')
    (llvm / 'lib/clang').mkdir(exist_ok=True)
    (stage / resources).replace(llvm / 'lib/clang' / major)
    shutil.rmtree(stage / release)


def install_zig(pin, downloads, stage):
    prefix = PurePosixPath('zig-' + pin['revision'])
    trees = [prefix / name for name in pin['trees']]
    unpack = stage / 'zig-source'
    extract(fetch(pin['archive'], downloads), unpack,
            lambda name: any(PurePosixPath(name).is_relative_to(tree) for tree in trees))
    for tree, expected in zip(trees, pin['trees'].values(), strict=True):
        source = unpack / tree
        digest = hashlib.sha256()
        files = {file.relative_to(source).as_posix(): file for file in source.rglob('*') if file.is_file()}
        for name, file in sorted(files.items()):
            digest.update(f'{name}\0{sha256(file)}\n'.encode())
        if digest.hexdigest() != expected:
            raise ValueError(f'{tree}: source tree SHA-256 differs from kit pin')
    (unpack / prefix).replace(stage / 'zig')
    unpack.rmdir()


def prepare(work):
    data = Path(__file__).with_name('inputs.json').read_bytes()
    inputs = json.loads(data)
    host = f'{platform.system()}-{platform.machine()}'
    if host not in inputs['llvm']:
        raise ValueError(f'unsupported host for Darwin archive kit: {host}')
    destination = work / f'darwin-inputs-{host}-{hashlib.sha256(data).hexdigest()}'
    if destination.is_dir():
        return destination
    downloads = work / 'downloads'
    downloads.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=work) as directory:
        stage = Path(directory) / 'inputs'
        stage.mkdir()
        llvm_tree(host, inputs['llvm'][host], inputs['llvm_version'], downloads, stage)
        install_zig(inputs['zig'], downloads, stage)
        try:
            stage.rename(destination)
        except OSError:
            if not destination.is_dir():
                raise
    return destination


if __name__ == '__main__':
    print(prepare(Path(sys.argv[1]).resolve()))
