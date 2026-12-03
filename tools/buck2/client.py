#!/usr/bin/env python3
"""Guard build/test entry before handing the original arguments to pinned Buck2."""
import json
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
# Buck's universal options may precede the command. Values can themselves be
# command names (notably --isolation-dir test); never scan subcommand arguments.
VALUE_OPTIONS = {'--isolation-dir', '-v', '--verbose', '--oncall', '--client-metadata',
                 '--setting', '--agent-context'}
TOOLCHAIN_TARGETS = {'//:hirsel-toolchain', 'root//:hirsel-toolchain', ':hirsel-toolchain'}
HEX_LOWER = set('0123456789abcdef')


def command_position(arguments):
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument in VALUE_OPTIONS:
            index += 2
        elif not argument.startswith('-'):
            return index, argument
        else:
            index += 1
    return None, None


def command(arguments):
    return command_position(arguments)[1]


def git_head_commit(root):
    dot_git = root / '.git'
    if dot_git.is_file():
        line = dot_git.read_text(encoding='utf-8').strip()
        if not line.startswith('gitdir:'):
            return None
        git_dir = Path(line.split(':', 1)[1].strip())
        if not git_dir.is_absolute():
            git_dir = (root / git_dir).resolve()
    elif dot_git.is_dir():
        git_dir = dot_git
    else:
        return None
    head_path = git_dir / 'HEAD'
    if not head_path.is_file():
        return None
    head = head_path.read_text(encoding='utf-8').strip()
    if head.startswith('ref:'):
        ref = head.split(':', 1)[1].strip()
        common = git_dir
        commondir = git_dir / 'commondir'
        if commondir.is_file():
            rel = commondir.read_text(encoding='utf-8').strip()
            common = (git_dir / rel).resolve() if not Path(rel).is_absolute() else Path(rel)
        sha = None
        for base in (git_dir, common):
            ref_file = base / ref
            if ref_file.is_file():
                sha = ref_file.read_text(encoding='utf-8').strip()
                break
        if sha is None:
            packed = common / 'packed-refs'
            if packed.is_file():
                for line in packed.read_text(encoding='utf-8').splitlines():
                    if not line or line.startswith(('#', '^')):
                        continue
                    parts = line.split(' ', 1)
                    if len(parts) == 2 and parts[1].strip() == ref:
                        sha = parts[0].strip()
                        break
    else:
        sha = head
    if sha and len(sha) == 40 and all(ch in HEX_LOWER for ch in sha):
        return sha
    return None


def with_toolchain_commit(arguments):
    position, cmd = command_position(arguments)
    if cmd != 'build':
        return arguments
    tail = arguments[position + 1:]
    if '--' in tail:
        tail = tail[:tail.index('--')]
    has_commit = False
    targets_toolchain = False
    index = 0
    while index < len(tail):
        arg = tail[index]
        if arg in ('-c', '--config'):
            if index + 1 < len(tail) and tail[index + 1].startswith('hirsel.commit='):
                has_commit = True
            index += 2
            continue
        if arg.startswith('--config=hirsel.commit=') or arg.startswith('-chirsel.commit='):
            has_commit = True
        elif arg in TOOLCHAIN_TARGETS:
            targets_toolchain = True
        index += 1
    if not targets_toolchain or has_commit:
        return arguments
    sha = git_head_commit(ROOT)
    if not sha:
        return arguments
    return [*arguments[:position + 1], '-c', f'hirsel.commit={sha}', *arguments[position + 1:]]


def explain_llvm_bootstrap_failure(llvm, output, wanted):
    receipt = output / llvm.RECEIPT
    try:
        installed = json.loads(receipt.read_text(encoding='utf-8'))
    except (json.JSONDecodeError, UnicodeError):
        return f'malformed LLVM receipt {receipt}'
    if not isinstance(installed, dict) or installed.keys() != wanted.keys():
        return f'malformed LLVM receipt {receipt} (expected fields: {", ".join(wanted)})'
    for field, expected in wanted.items():
        actual = installed[field]
        if actual != expected:
            shown = ascii(actual)[1:-1] if isinstance(actual, str) else repr(actual)
            return f'LLVM receipt {receipt}: {field} mismatch (expected {expected}, actual {shown})'
    for path in llvm.required(wanted['target']):
        required = output / path
        if not required.exists():
            return f'missing required LLVM path {required}'
    return f'LLVM tree {output} failed the private-inode check'


def main():
    if command(sys.argv[1:]) in ('build', 'test'):
        import generated
        try:
            import bootstrap_llvm
        except (OSError, ValueError) as error:
            sys.exit(f'buck2: {error}')
        problem = None
        try:
            for output, wanted in bootstrap_llvm.trees(bootstrap_llvm.DEFAULT_OUTPUT):
                if not bootstrap_llvm.current(output, wanted):
                    problem = explain_llvm_bootstrap_failure(bootstrap_llvm, output, wanted)
                    break
        except FileNotFoundError as error:
            problem = f'missing LLVM bootstrap path {error.filename}'
        except OSError as error:
            problem = f'cannot verify LLVM bootstrap path {error.filename}: {error.strerror}'
        except UnicodeError:
            problem = f'malformed LLVM receipt {bootstrap_llvm.DEFAULT_OUTPUT / bootstrap_llvm.RECEIPT}'
        if problem:
            sys.exit(f'buck2: {problem}; run python3 tools/buck2/prepare.py')
        if generated.stale(ROOT):
            sys.exit('buck2: generated inputs are stale; run python3 tools/buck2/sync.py --if-stale')
    import bootstrap_store
    pins = json.loads((ROOT / 'tools/buck2/pins.json').read_text())
    pin = bootstrap_store.host_pin(pins, 'buck2')['executable_sha256']
    executable = ROOT / f'.buck2/bin/buck2-{pin}'
    if not executable.is_file():
        sys.exit('buck2: the pinned Buck2 release is not installed; run python3 tools/buck2/prepare.py')
    os.execv(executable, [str(executable), *with_toolchain_commit(sys.argv[1:])])


if __name__ == '__main__':
    main()
