"""Build the native Store retain adapter and link it to the host receiver."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

import hcfg
from toolchain_programs import store_tool_root


def link_darwin_host(archive, objects, output):
    """Link a Darwin host tool with the Mac's system linker against the SDK.

    Host tools (the compiler, this helper) are ordinary Mac executables: they
    install hirsel_guard, whose allocator registers a malloc zone, and may use
    any libSystem name. The link kit's stubs hold only the names a Hirsel
    program may import, so they link programs and never a host tool.
    """
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'buck2'))
    from apple_records import AppleRecords, SOURCE

    root = Path(__file__).resolve().parents[2]
    floor = AppleRecords((root / SOURCE).read_text()).rows['macos']['floor']
    subprocess.run(['cc', '-arch', 'arm64', f'-mmacosx-version-min={floor}',
                    '-Wl,-dead_strip', '-Wl,-dead_strip_dylibs', '-Wl,-S', '-Wl,-adhoc_codesign',
                    archive, *objects, '-lSystem', '-liconv',
                    '-framework', 'CoreFoundation', '-framework', 'Security',
                    '-o', output], check=True)


def store_retain_adapter(compiler, product, libraries, llvm_ar, work, output, target):
    """Compile the Hirsel Store adapter shared by the host link and archive laws."""
    product = hcfg.product(product, compiler)
    store_root = store_tool_root(product)
    helpers = product['helpers']
    with tempfile.TemporaryDirectory(dir=work, prefix='store-retain-') as directory:
        directory = Path(directory)
        staged = directory / 'libraries'
        programs = staged / 'programs'
        programs.mkdir(parents=True)
        for library in ('core', 'std'):
            (staged / library).symlink_to((libraries / library).resolve(), target_is_directory=True)
        for package in ('claim_rule', 'platform', 'runner', 'store'):
            shutil.copytree(libraries / 'programs' / package, programs / package,
                            ignore=shutil.ignore_patterns('hirsel.lock', 'corpus'))
        (programs / 'hirsel.hcfg').write_text('pkg_v1.Workspace(members: ["claim_rule", "platform", "runner", "store"])\n')
        objects = directory / 'objects'
        subprocess.run([compiler, '--emit-store-retain-objects', programs / 'platform',
                        '--entry', f"platform@1/{helpers['store_tool']['entry']}", '--emit', 'module',
                        '--target', target,
                        '--source-core', '--source-std', '--libraries', staged,
                        '--set', f'build.root_limit={store_root}', '--store', directory / 'cas',
                        '-o', objects], stdout=subprocess.DEVNULL, check=True)
        # Relative, fixed member names keep the link independent of the scratch path.
        (objects / 'members.rsp').write_text(''.join(f'{p.name}\n' for p in sorted(objects.glob('*.o'))))
        archive_format = 'darwin' if target.endswith('-darwin') else 'gnu'
        subprocess.run([llvm_ar.resolve(), 'rcsD', f'--format={archive_format}', output.resolve(),
                        '@members.rsp'], cwd=objects, check=True)


def store_retain(compiler, product, libraries, archive, kit, llvm_ar, work, output, target=None):
    if target is None:
        environment = json.loads(subprocess.check_output([compiler, 'env', '--json']))['result']
        target = environment['target']
    work.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=work, prefix='store-retain-link-') as directory:
        native = Path(directory) / 'store.a'
        store_retain_adapter(compiler, product, libraries, llvm_ar, work, native, target)
        if target.endswith('-darwin'):
            link_darwin_host(archive, [native], output)
        else:
            from link_exec_helper import main as link_kit_host
            link_kit_host(kit, target, archive, output, [native])


if __name__ == '__main__':
    command, *args = sys.argv[1:]
    if command == 'link':
        store_retain(*map(Path, args[:8]), *(args[8:9]))
    elif command == 'adapter':
        store_retain_adapter(*map(Path, args[:6]), args[6])
    else:
        sys.exit(f'store_retain.py: unknown command {command}')
