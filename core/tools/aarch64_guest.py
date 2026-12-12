#!/usr/bin/env python3
"""Execute std contracts that require a full ARM Linux kernel."""
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile


# The test runner supplies the designation and captures a binary outcome separately
# from stdout/stderr. Carry those exact streams back across the VM's serial port.
INIT = """#!/bin/busybox sh
set -eu
/bin/busybox --install -s /bin
mount -t proc proc /proc
mount -t sysfs sys /sys
mount -t devtmpfs dev /dev
mount -t cgroup2 none /sys/fs/cgroup
echo '+memory +pids' >/sys/fs/cgroup/cgroup.subtree_control
stty raw -echo
status=0
mkdir /work
{grants}
(cd /work && exec /test) >out 2>err 3>outcome || status=$?
printf 'HIRSEL %d %d %d %d\\n' "$status" "$(wc -c <out)" "$(wc -c <err)" "$(wc -c <outcome)"
cat out err outcome
poweroff -f
"""


def main():
    _, flag, sysroot, executable = sys.argv
    if flag != '-L':
        raise ValueError('expected -L SYSROOT IMAGE')
    vm = Path(os.environ['HIRSEL_ARM_VM'])
    worker = Path(os.environ['HIRSEL_ARM_WORKER'])
    kernel, = (vm / 'boot').glob('vmlinuz-*')
    args = []
    if 'HIRSEL_LAUNCH_COMPILER' in os.environ:
        args.append('HIRSEL_LAUNCH_COMPILER=/hirsel')
    if 'HIRSEL_OUTCOME_FD' in os.environ:
        args.append('HIRSEL_OUTCOME_FD=3')
    with tempfile.TemporaryDirectory(prefix='arm-guest-') as tmp:
        root = Path(tmp)
        for directory in ['bin', 'dev', 'proc', 'sys', 'lib', 'lib64', 'tmp']:
            (root / directory).mkdir()
        # UnixRoot names an absolute path, while Dir inherits its descriptor.
        # Recreate the same empty directory for both grants inside the VM.
        grants = []
        for fd in Path('/proc/self/fd').iterdir():
            if fd.is_dir():
                path = fd.resolve()
                if any(path.iterdir()):
                    raise ValueError(f'expected an empty directory grant, got {path}')
                directory = shlex.quote(str(path))
                grants.append(f'mkdir -p {directory} && exec {int(fd.name)}<{directory}')
        (root / 'init').write_text(INIT.format(grants='\n'.join(grants)))
        (root / 'init').chmod(0o755)
        (root / 'bin/busybox').symlink_to(vm / 'bin/busybox')
        if 'HIRSEL_LAUNCH_COMPILER' in os.environ:
            (root / 'hirsel').symlink_to(worker)
        (root / 'test').symlink_to(Path(executable).resolve())
        for name in ['lib/ld-linux-aarch64.so.1', 'lib64/libc.so.6', 'lib64/libm.so.6', 'usr/lib64/libgcc_s.so.1']:
            (root / name.removeprefix('usr/')).symlink_to(Path(sysroot) / name)
        names = [str(p.relative_to(root)) for p in root.rglob('*')]
        archive = root / 'initrd'
        with archive.open('wb') as output:
            subprocess.run(['cpio', '--quiet', '-oL', '-H', 'newc'], cwd=root, stdout=output,
                           input='\n'.join(names) + '\n', text=True, check=True)
        result = subprocess.run([
            vm / 'usr/bin/qemu-system-aarch64', '-machine', 'virt', '-cpu', 'cortex-a72', '-m', '768M',
            '-nodefaults', '-display', 'none', '-serial', 'stdio', '-no-reboot',
            '-kernel', kernel, '-initrd', archive, '-append',
            'console=ttyAMA0 panic=1 quiet loglevel=0 ' + ' '.join(args),
        ], env={'LD_LIBRARY_PATH': str(vm / 'usr/lib/x86_64-linux-gnu')},
            stdout=subprocess.PIPE, check=True)
    header, _, payload = result.stdout.partition(b'\n')
    if not header.startswith(b'HIRSEL '):
        raise RuntimeError(f'guest did not return a result: {result.stdout[-2048:]!r}')
    status, out, err, outcome = map(int, header.split()[1:])
    if len(payload) != out + err + outcome:
        raise RuntimeError(f'incomplete guest output: {header!r}, received {len(payload)} bytes')
    sys.stdout.buffer.write(payload[:out])
    sys.stderr.buffer.write(payload[out:out + err])
    if outcome:
        with os.fdopen(int(os.environ['HIRSEL_OUTCOME_FD']), 'wb') as dest:
            dest.write(payload[out + err:])
    return status


if __name__ == '__main__':
    raise SystemExit(main())
