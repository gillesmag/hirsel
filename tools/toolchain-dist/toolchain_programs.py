"""Pack toolchain packages and build the installed host helpers."""

import fnmatch
import json
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile

import hcfg


def place(compiler, source, destination, libraries=None):
    package = hcfg.read(source / 'hirsel.hcfg', 'pkg_v1.Package', compiler)
    shutil.copytree(source, destination, dirs_exist_ok=True)
    manifest = destination / 'hirsel.hcfg'
    stage = [compiler, '--stage-toolchain-package', destination]
    if libraries is not None:
        stage.append(libraries)
    edited = subprocess.check_output(stage)
    # A Buck action's staged source files can have read-only permissions.
    with tempfile.NamedTemporaryFile(dir=destination, delete=False) as output:
        output.write(edited)
    Path(output.name).replace(manifest)
    return package['name'], package['version'].split('.')[0]


def stage_helper(compiler, sources, work, package, members, source_package):
    if source_package is not None:
        staged = work / source_package
        shutil.copytree(sources.parent / source_package, staged)
        manifest = hcfg.package(staged, compiler)
        bound, major = manifest['name'], manifest['version'].split('.')[0]
        libraries = []
    elif members is None:
        staged = work / package
        bound, major = place(compiler, sources / package, staged)
        libraries = []
    else:
        root = work / 'source-workspaces' / package
        workspace = root / 'programs'
        for member in members:
            shutil.copytree(sources / member, workspace / member,
                            ignore=shutil.ignore_patterns('hirsel.lock', 'corpus'))
        hcfg.workspace(workspace, members)
        for library in ('core', 'std'):
            (root / library).symlink_to((sources.parent / library).resolve(strict=True), target_is_directory=True)
        staged = workspace / package
        manifest = hcfg.package(staged, compiler)
        bound, major = manifest['name'], manifest['version'].split('.')[0]
        libraries = ['--libraries', root]
    return staged, f'{bound}@{major}', libraries


def helper_args(grants, values):
    args = []
    network = []
    for grant in grants:
        kind, fields = grant['case'], grant['fields']
        if kind == 'Net':
            rule = fields[0]
            case, body = rule['case'], rule['fields']
            if case.startswith('Unix'):
                network.append(f"{case} {body['label']} {body['path'].format_map(values)}")
            elif case in ('Resolve', 'Tls'):
                network.append(f'{case} {body[0]}')
            else:
                public = ' public' if case == 'Connect' and hcfg.option(body['public_only']) else ''
                network.append(f"{case} {body['cidr']} {body['first_port']}-{body['last_port']}{public}")
        elif kind == 'Env':
            args.extend(['--grant', 'Env=' + ','.join(fields[0])])
        elif kind == 'Secret':
            binding = fields['source']
            source = {'Environment': 'env', 'File': 'file'}[binding['case']]
            args.extend(['--grant', f"Secret:{fields['parameter']}={source}:{binding['fields'][0]} {fields['policy']}"])
        elif kind == 'Cred':
            args.extend(['--grant', f"Cred:{fields['parameter']}={fields['source']} {fields['policy']}"])
        elif kind == 'Dir':
            args.extend(['--dir', fields[0].format_map(values)])
        elif kind == 'ReadOnlyDir':
            args.extend(['--grant', 'ReadOnlyDir=' + fields[0].format_map(values)])
        elif not fields:
            args.extend(['--grant', kind])
        else:
            raise ValueError(f'unsupported installed helper grant {kind}')
    if network:
        args.extend(['--grant', 'Net=' + ';'.join(network)])
    return args


def pack(compiler, sources, output, work, names, installed=()):
    """Pack each package sources/<name>, in order, as output/<name>-<major>.hpkg.
    A package binds the toolchain packages packed before it and the archives
    in `installed`, which must hold its whole toolchain dependency closure."""
    output.mkdir(parents=True, exist_ok=True)
    work.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=work, prefix='prefix-') as directory:
        prefix = Path(directory)
        subprocess.run([compiler, 'std-product', '--install', prefix],
                       stdout=subprocess.DEVNULL, check=True)
        for archive in installed:
            shutil.copyfile(archive, prefix / 'core-packages' / archive.name)
        pack_into(prefix, sources, output, work, names)


def pack_into(prefix, sources, output, work, names):
    """Pack in dependency order with the compiler registered in prefix."""
    compiler = prefix / 'hirsel'
    libraries = work / 'libraries'
    (libraries / 'programs').mkdir(parents=True)
    for library in ('core', 'std'):
        (libraries / library).symlink_to((sources.parent / library).resolve(), target_is_directory=True)
    for name in names:
        staged = work / name
        (libraries / 'programs' / name).symlink_to(staged.resolve(), target_is_directory=True)
        bound, major = place(compiler, sources / name, staged, libraries)
        archive = output / f"{bound}-{major}.hpkg"
        subprocess.run([compiler, 'pack', staged, '--libraries', libraries, '--package-store', work / 'packages',
                        '--output', archive], stdout=subprocess.DEVNULL, check=True)
        installed = prefix / 'core-packages' / archive.name
        if archive != installed:
            shutil.copyfile(archive, installed)


def store_tool_root(product):
    root = int(product['build']['store_tool']['root_bytes'])
    if root < 288:
        raise ValueError(f'build.store_tool.root_bytes: {root} bytes supplied, root startup needs 288 bytes')
    return root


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
        for package in ('platform', 'runner', 'store'):
            shutil.copytree(libraries / 'programs' / package, programs / package,
                            ignore=shutil.ignore_patterns('hirsel.lock', 'corpus'))
        (programs / 'hirsel.hcfg').write_text('pkg_v1.Workspace(members: ["platform", "runner", "store"])\n')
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
        environment = json.loads(subprocess.check_output([compiler, 'env', '--json']))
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


class Helpers:
    """Build the host programs product.hcfg names with the installation at `root`."""

    def __init__(self, product, root, source, work, target=None):
        cwd, fd = ('.', '/dev/fd') if platform.system() == 'Darwin' else ('/proc/self/cwd', '/proc/self/fd')
        self.product = hcfg.product(product, root / 'hirsel')
        self.store_root = store_tool_root(self.product)
        self.values = dict(self.product['sockets'], cwd=cwd, fd=fd)
        self.root, self.source, self.work = root, source, work
        self.target = target
        self.staged = {}

    def build(self, name, image):
        helper = self.product['helpers'][name]
        package_name = helper.get('package', self.source.name)
        members = helper.get('source_workspace')
        source_package = helper.get('source_package')
        key = package_name, tuple(members or ()), source_package
        if key not in self.staged:
            self.staged[key] = stage_helper(self.root / 'hirsel', self.source.parent, self.work,
                                            package_name, members, source_package)
        staged, identity, libraries = self.staged[key]
        grants = helper_args(helper['grants'], self.values)
        default_limit = self.store_root if name in ('store_tool', 'store_desk', 'archive_tool', 'bucket_tool') else 1 << 30
        limit = helper.get('root_limit', default_limit)
        subprocess.run([self.root / 'hirsel', 'build', staged, '--entry', f"{identity}/{helper['entry']}",
                        *(['--target', self.target] if self.target else []),
                        *(['--frozen'] if source_package is not None else []),
                        *libraries, *grants, '--set', f'build.root_limit={limit}', '-o', image],
                       stdout=subprocess.DEVNULL, check=True)
        # The build writes the program's debug bundle beside it (docs/debug-bundle.md).
        # It is a build by-product, no part of the program, so the toolchain does not ship it.
        image.with_name(image.name + '.hirsel-debug').unlink()


def helpers(product, root, source, work, host_image, retain_image):
    build = Helpers(product, root, source, work)
    directory = root / 'libexec/hirsel'
    directory.mkdir(parents=True, exist_ok=True)
    for name, helper in build.product['helpers'].items():
        if name == 'store_retain':
            shutil.copy2(retain_image, directory / name)
        else:
            build.build(name, host_image if helper.get('embedded') else directory / name)


def built(name, digest='0' * 64):
    """What the build of helper `name` leaves in its directory: the image and the
    detached DWARF `hirsel build -o` writes for an ELF image with no GNU build ID
    (docs/spec/profiling.md). `digest` stands for the image's."""
    return [f'.hirsel-debug/{digest}.debug', name]


def installed(product):
    """Every path the helpers put under an ELF installation's libexec/hirsel. The
    embedded helper goes into `hirsel`; store_retain is linked, not built."""
    paths = []
    for name, helper in product['helpers'].items():
        if name == 'store_retain':
            paths.append(name)
        elif not helper.get('embedded'):
            paths += built(name)
    return paths


def helper(product, root, source, work, name, output, target=None):
    output.mkdir(parents=True, exist_ok=True)
    Helpers(product, root, source, work, target=target).build(name, output / name)
    # notices.py classifies the shipped helpers from `installed` without building them.
    left = sorted(p.relative_to(output).as_posix() for p in output.rglob('*') if not p.is_dir())
    if platform.system() != 'Darwin' and not (
            len(left) == 2 and all(fnmatch.fnmatchcase(*pair) for pair in zip(left, built(name, '[0-9a-f]' * 64)))):
        raise ValueError(f'toolchain_programs.built does not name what the {name} build left: {left}')

if __name__ == '__main__':
    command, *args = sys.argv[1:]
    if command == 'pack':
        # pack COMPILER SOURCES OUTPUT WORK NAME... [-- INSTALLED.hpkg...]
        rest = args[4:] + ['--'] * ('--' not in args)
        split = rest.index('--')
        pack(*map(Path, args[:4]), rest[:split], [Path(archive) for archive in rest[split + 1:]])
    elif command == 'helpers':
        helpers(*map(Path, args))
    elif command == 'helper':
        helper(*map(Path, args[:4]), args[4], Path(args[5]), *(args[6:7]))
    elif command == 'store-retain':
        store_retain(*map(Path, args[:8]), *(args[8:9]))
    elif command == 'store-retain-adapter':
        store_retain_adapter(*map(Path, args[:6]), args[6])
    else:
        sys.exit(f'toolchain_programs.py: unknown command {command}')
