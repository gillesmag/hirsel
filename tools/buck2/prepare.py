#!/usr/bin/env python3
"""Make this checkout ready for Buck2: every pinned tool, the generated build
files, and the execution configuration.

    prepare.py           the remote-execution pool, or fail saying why
    prepare.py --local   every action on this host (`hirsel.execution = local`)

Sets up the client and remote execution, then generates config projections
and stale build files on RE before installing LLVM. Each step runs only when
its own fingerprint says it is stale: the pinned tools' receipts, the
generated build inputs' stamp (generated.py) and the projections' stamp
(project_config.Stamp), so a current checkout sends nothing to RE. The remote-execution
hook is the executable named by `$HIRSEL_BUCK2_REMOTE_CONFIG`, or
`~/.config/hirsel/buck2-remote-config` when that exists, called with the
checkout's root. The hook writes the gitignored `.buckconfig.local` for a
private pool: its endpoint, credentials and the platform properties its workers
match (`hirsel.remote_properties`), rewriting the file only when its content
changes. When the hook is missing or fails, an existing remote
`.buckconfig.local` is kept; with no remote configuration at all, prepare.py
fails. A changed `.buckconfig.local` stops the checkout's running Buck2 daemon:
a daemon builds its remote-execution client once, at start, so one started
before the file was written would send every action to no engine. Running
everything on this host requires `--local`.

Buck2 itself is installed at `.buck2/bin/buck2`, not on PATH; on success
prepare.py prints that path and an example invocation.
"""
from pathlib import Path
import os
import re
import subprocess
import sys

import bootstrap
import generated
import merging
import project_config
import remote_prepare
import rust_environment

ROOT = Path(__file__).resolve().parents[2]
HERE = ROOT / 'tools/buck2'
LOCAL_CONFIG = ('# Every action runs on this host (tools/buck2/prepare.py --local).\n'
                '[hirsel]\nexecution = local\n')


def remote_hook():
    configured = os.environ.get('HIRSEL_BUCK2_REMOTE_CONFIG')
    if configured:
        return Path(configured)
    default = Path.home() / '.config/hirsel/buck2-remote-config'
    return default if default.is_file() else None


def is_remote(config):
    """Whether a `.buckconfig.local` configures a remote-execution client."""
    if not config.is_file():
        return False
    text = config.read_text()
    return '[buck2_re_client]' in text and 'execution = local' not in text


def test_executor_setting(root):
    return f'v2_test_executor = {root.resolve() / "tools/buck2/test_executor.py"}\n'


def configure_test_executor(root):
    """Pin the executor to this checkout after either setup entry point.

    Do not create a local config: its absence tells callers to install their
    remote configuration, and sync must not silently select local execution.
    """
    local = root / '.buckconfig.local'
    if not local.is_file():
        return False
    before = local.read_text()
    text = re.sub(r'(?m)^[ \t]*v2_test_executor\s*=.*\n?', '', before)
    setting = test_executor_setting(root)
    if re.search(r'(?m)^\[test\][ \t]*(?:\n|$)', text):
        text = re.sub(r'(?m)^\[test\][ \t]*(?:\n|$)', lambda m: '[test]\n' + setting, text, count=1)
    else:
        text += '\n[test]\n' + setting
    if text == before:
        return False
    local.write_text(text)
    return True


def main(arguments=None, *, projection_output=None):
    arguments = sys.argv[1:] if arguments is None else arguments
    if arguments not in ([], ['--local']):
        print(__doc__, file=sys.stderr)
        return 2
    state = ROOT / '.buck2'
    try:
        with bootstrap.preparation_lock(state) as lock_fd:
            configure(state, lock_fd, bool(arguments), projection_output)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        print(f'prepare: {error}', file=sys.stderr)
        return 1
    if projection_output is None:
        buck = state / 'bin/buck2'
        print(f'prepare: ready; Buck2 is {buck} (not on PATH), e.g. `{buck.relative_to(ROOT)} build //:hirsel-toolchain`',
              file=sys.stderr)
    return 0


def configure(state, lock_fd, local_execution, projection_output):
    env = rust_environment.environment(ROOT)
    executable = bootstrap.prepare_client(state, lock_fd)
    local = ROOT / '.buckconfig.local'
    before = local.read_bytes() if local.is_file() else None
    configure_execution(local, local_execution, env)
    configure_test_executor(ROOT)
    prelude_replaced = bootstrap.prepare_prelude(executable, lock_fd)
    if local.read_bytes() != before or prelude_replaced:
        subprocess.run([executable, 'kill'], cwd=ROOT, capture_output=True)

    rust_replaced = bootstrap.prepare_tool('bootstrap_rust_toolchain.py', lock_fd, env)
    full = projection_output is None
    destination = ROOT / project_config.PROJECTIONS if full else projection_output
    needs_sync = full and not generated.current(ROOT)
    sync = ['--if-stale'] if needs_sync else None
    if full:
        bootstrap.prepare_tool('bootstrap_reindeer.py', lock_fd, env)
    identity = remote_prepare.projection_identity(env, local_execution)
    projections = project_config.Stamp(ROOT, destination, identity)
    if sync is not None or not projections.current():
        if local_execution:
            from bootstrap_config_exporter import write_projections

            write_projections(destination)
        else:
            remote_prepare.run(executable, env, destination=destination, sync=sync)
        if remote_prepare.projection_identity(env, local_execution) != identity:
            raise ValueError('config projection inputs changed during preparation. Run prepare.py again.')
        projections.record()
    if not full:
        return
    env.pop('HIRSEL_CONFIG_EXPORTER', None)
    env['HIRSEL_CONFIG_PROJECTIONS'] = str(destination)
    llvm_replaced = bootstrap.prepare_tool('bootstrap_llvm.py', lock_fd, env)
    if local_execution and needs_sync:
        subprocess.run([sys.executable, str(HERE / 'sync.py'), '--if-stale'], check=True, cwd=ROOT,
                       env=env, pass_fds=(lock_fd,))
    if rust_replaced or llvm_replaced:
        # A daemon's watcher can miss files in a replaced toolchain tree.
        subprocess.run([executable, 'kill'], cwd=ROOT, capture_output=True)
    merging.install(ROOT)


def configure_execution(local, local_execution, env):
    if local_execution:
        generated.write(local, LOCAL_CONFIG + '\n[test]\n' + test_executor_setting(ROOT))
        print('prepare: every action runs on this host (--local)', file=sys.stderr)
        return
    hook = remote_hook()
    reason = ('no remote-execution hook ($HIRSEL_BUCK2_REMOTE_CONFIG or '
              '~/.config/hirsel/buck2-remote-config)')
    if hook:
        remote = subprocess.run([str(hook), str(ROOT)], cwd=ROOT, capture_output=True, text=True, env=env)
        if remote.returncode == 0 and is_remote(local):
            return
        reason = f'{hook} exited {remote.returncode}' + (f': {remote.stderr.strip()}' if remote.stderr.strip() else '')
    if is_remote(local):
        print(f'prepare: kept {local.name}; {reason}', file=sys.stderr)
        return
    raise ValueError(f'no remote-execution configuration: {reason}')


if __name__ == '__main__':
    sys.exit(main())
