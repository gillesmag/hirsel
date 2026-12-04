#!/usr/bin/env python3
"""Check the registry of gated documents, docs/gated-documents.txt.

Each tracked or untracked Markdown file with a `hirsel` or untagged fence must be listed, as gated or
exempt with a reason; docs/spec/*.md and core/std/api/*.md are gated as directories. A
listed file must exist, and an exempt one must still have such a fence. The Buck fence
harness derives its inputs from this registry. A `max-bytes=N` gate caps the file at N bytes. The
limits and defaults the Store, search, vector and doc specs quote must equal the
constants that define them (tools/doc_constants.py).
Optional --recipes runs the registered rendered recipes in isolated homes.
"""

import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

import doc_constants

ROOT = Path(__file__).resolve().parents[1]
REGISTRY = 'docs/gated-documents.txt'
RENDERED = 'rendered:'
DIRECTORIES = ('docs/spec/', 'core/std/api/')
GATES = ('fences', 'fences-std', 'commands')
CAP = re.compile(r'max-bytes=([1-9][0-9]*)')
FENCE = re.compile(r'^\s*```(hirsel\b.*)?\s*$')


def registry(root):
    entries = {}
    lines = (root / REGISTRY).read_text(encoding='utf-8').splitlines()
    for number, line in enumerate(lines, 1):
        if not line.strip() or line.startswith('#'):
            continue
        path, _, rest = line.partition(' ')
        location = f'{REGISTRY}:{number}'
        if path in entries:
            raise ValueError(f'{location}: {path} is listed twice')
        if path.startswith(RENDERED):
            relative = Path(path.removeprefix(RENDERED))
            kind, _, recipe = rest.partition('=')
            if relative.is_absolute() or '..' in relative.parts or relative.suffix != '.md':
                raise ValueError(f'{location}: expected a relative rendered Markdown path')
            if kind != 'recipe' or recipe not in RECIPES:
                raise ValueError(f'{location}: unknown rendered recipe {rest!r}')
            entries[path] = [rest]
            continue
        if rest.startswith('exempt:'):
            if not rest.removeprefix('exempt:').strip():
                raise ValueError(f'{location}: an exempt entry needs a reason')
            entries[path] = None
            continue
        gates = rest.split()
        for gate in gates:
            if gate not in GATES and not CAP.fullmatch(gate):
                raise ValueError(f'{location}: unknown gate {gate!r}')
        if not gates:
            raise ValueError(f'{location}: name a gate or exempt: with a reason')
        entries[path] = gates
    return entries


def fenced(text):
    """Whether `text` opens a `hirsel` or untagged fence."""
    inside = False
    for line in text.splitlines():
        if not line.strip().startswith('```'):
            continue
        if not inside and FENCE.match(line):
            return True
        inside = not inside
    return False


def check(root):
    entries = registry(root)
    files = subprocess.run(
        ['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', '*.md'],
        cwd=root, check=True, capture_output=True, text=True).stdout.split('\0')
    for path in sorted(set(files)):
        if not path or path.startswith(DIRECTORIES) or path in entries or not (root / path).is_file():
            continue
        if fenced((root / path).read_text(encoding='utf-8')):
            yield f'{path}: has hirsel or untagged fences; list it in {REGISTRY} as gated or exempt'
    for path, gates in entries.items():
        if path.startswith(RENDERED):
            continue
        file = root / path
        if not file.is_file():
            yield f'{REGISTRY}: {path} does not exist'
        elif gates is None and not fenced(file.read_text(encoding='utf-8')):
            yield f'{REGISTRY}: {path} has no hirsel or untagged fence; drop its exempt entry'
            continue
        for gate in gates or ():
            cap = CAP.fullmatch(gate)
            size = file.stat().st_size if file.is_file() else 0
            if cap and size > int(cap[1]):
                yield f'{path}: {size} bytes, over its cap of {cap[1]}; cut it or raise {gate} with a reason'
    yield from doc_constants.check(root)


PREFIX = '/opt/hirsel'
WORK = '/work'


def require(condition, message):
    if not condition:
        raise ValueError(message)


def block(markdown, heading, language, contains=''):
    sections = re.split(r'^## (.+)$', markdown, flags=re.M)
    matches = [body for title, body in zip(sections[1::2], sections[2::2]) if title == heading]
    require(len(matches) == 1, f'expected one heading {heading!r}')
    fences = re.findall(r'^```([^\n]*)\n(.*?)^```\s*$', matches[0], re.M | re.S)
    selected = [body for info, body in fences if info == language and contains in body]
    require(len(selected) == 1, f'{heading}: expected one {language} fence containing {contains!r}')
    return selected[0]


def command_line(script, prefix):
    matches = [line for line in script.splitlines()
               if line.split(' #', 1)[0].strip() == prefix]
    require(len(matches) == 1, f'expected one documented {prefix!r} command')
    return matches[0]


def shell(work, toolchain, script, *, directory=WORK, expected=0):
    # The clean root exposes the installation, a new writable home, and OS tools.
    # The recipe can reach neither the checkout nor any caller caches or credentials.
    (work / 'home').mkdir(exist_ok=True)
    sandbox = [
        'bwrap', '--unshare-all', '--die-with-parent', '--proc', '/proc', '--dev', '/dev',
        '--tmpfs', '/tmp', '--ro-bind', '/usr', '/usr', '--ro-bind', '/bin', '/bin',
        '--ro-bind', '/lib', '/lib', '--ro-bind-try', '/lib64', '/lib64',
        '--ro-bind', str(toolchain), PREFIX, '--bind', str(work), WORK, '--chdir', directory,
        '--setenv', 'HOME', f'{WORK}/home', '--setenv', 'PATH', f'{PREFIX}:/usr/bin:/bin',
        '--setenv', 'TMPDIR', '/tmp', '--setenv', 'LC_ALL', 'C', '--setenv', 'HIRSEL_JOBS', '2',
    ]
    # Match the Buck2 launcher: /proc/self/net follows the calling namespace.
    require_offline = '''{
    read -r header
    read -r columns
    IFS=' :' read -r interface counters
    [ "$interface" = lo ]
    if read -r extra; then
        exit 2
    fi
} </proc/self/net/dev
'''
    result = subprocess.run([*sandbox, '--', '/bin/sh', '-ex'], input=require_offline + script,
                            text=True, capture_output=True, env={'PATH': os.defpath})
    require(result.returncode == expected,
            f'expected exit {expected}, got {result.returncode}\n{result.stderr}{result.stdout}')
    print(result.stderr, end='', flush=True)
    print(result.stdout, end='', flush=True)
    return result.stdout + result.stderr


def passed(output, count):
    summary = f'test result: {count} passed, 0 failed, 0 timed out, 0 cached, 0 not run'
    require(summary in output.splitlines(), f'expected a fresh test pass: {summary}')


def first_project(work, toolchain, markdown):
    script = block(markdown, 'Your first project', 'sh')
    require(re.search(r'^hirsel build .*--release .*build\.root_limit=[1-9][0-9]*\b', script, re.M),
            'the first-project recipe must build a release with an explicit root limit')
    output = shell(work, toolchain, 'hirsel --version\n' + script)
    require(re.match(r'hirsel [0-9]+\.[0-9]+\.[0-9]+', output), 'missing installed version on the first line')
    require(any(line.startswith('accepted: ') for line in output.splitlines()),
            'check did not accept the project')
    passed(output, 1)
    require('Hello, Hirsel!' in output.splitlines(), 'run did not print the scaffold greeting')
    released = shell(work, toolchain, './hello\n', directory=f'{WORK}/hello')
    require('Hello, Hirsel!' in released.splitlines(), 'release executable did not print the scaffold greeting')


def grant_repair(work, toolchain, markdown):
    greeting_test = '@test\nfn greets('
    sources = block(markdown, '9. Tests and packages', 'hirsel', greeting_test)
    commands = block(markdown, '10. The loop', 'sh')
    scaffold = command_line(commands, 'hirsel new app && cd app')
    check = command_line(commands, 'hirsel check')
    test = command_line(commands, 'hirsel test')
    shell(work, toolchain, scaffold + '\n')
    project = work / 'app'
    (project / 'tests.hirsel').write_text(sources[sources.index(greeting_test):], encoding='utf-8')
    directory = f'{WORK}/app'
    output = shell(work, toolchain, check + '\n', directory=directory)
    require(any(line.startswith('accepted: ') for line in output.splitlines()),
            'check did not accept the test source')
    refused = shell(work, toolchain, test + '\n', directory=directory, expected=1)
    require('local/app@1/tests/greets: did not start' in refused
            and 'grant `Stdout` for parameter `out`' in refused
            and '`tests.grants` in `hirsel.hcfg`' in refused,
            'test did not refuse the missing manifest grant with the documented repair')
    config = project / 'hirsel.hcfg'
    text = config.read_text(encoding='utf-8')
    require(text.count('grants: []') == 1, 'scaffold needs one empty test grants list')
    config.write_text(text.replace('grants: []', 'grants: [Stdout]'), encoding='utf-8')
    passed(shell(work, toolchain, test + '\n', directory=directory), 1)


def offline_pack(work, toolchain, markdown):
    script = block(markdown, 'Pack a library offline', 'sh')
    output = shell(work, toolchain, script)
    passed(output, 1)
    require(re.search(r'^example\.com/bytesize@\d+ \S+ sha256:[0-9a-f]{64}$', output, re.M),
            'pack did not report the scoped package and content root')
    require('pub fn answer(' in output, 'inspect did not show the scaffolded library interface')
    for name in ('bytesize.hpkg', 'bytesize.closure'):
        with (work / name).open('rb') as result:
            require(result.read(8) == b'HIRSCLOS', f'{name} has no closure header')


RECIPES = {'first-project': first_project, 'grant-repair': grant_repair, 'offline-pack': offline_pack}


def execute(entries, rendered, toolchain, site_revision, hirsel_revision):
    require(sorted(entries.values()) == sorted(RECIPES), 'the rendered gate must register each recipe once')
    toolchain = toolchain.resolve(strict=True)
    require((toolchain / 'hirsel-core-toolchain.json').is_file() and os.access(toolchain / 'hirsel', os.X_OK),
            'expected an installed Hirsel fixture with its bundled toolchain')
    print(f'rendered sources: Hirsel {hirsel_revision}, site {site_revision}', flush=True)
    with (toolchain / 'hirsel').open('rb') as binary:
        compiler = hashlib.file_digest(binary, 'sha256').hexdigest()
    print(f'installed toolchain: {toolchain} (compiler sha256:{compiler})', flush=True)
    failures = []
    for path, recipe in entries.items():
        try:
            document = (rendered / path).read_bytes()
            digest = hashlib.sha256(document).hexdigest()
            print(f'recipe {recipe}: {path} (sha256:{digest})', flush=True)
            with tempfile.TemporaryDirectory(prefix=f'hirsel-doc-{recipe}-') as scratch:
                RECIPES[recipe](Path(scratch), toolchain, document.decode('utf-8'))
            print(f'recipe {recipe}: passed', flush=True)
        except (OSError, ValueError) as error:
            failures.append(f'recipe {recipe}: {error}')
    return failures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--recipes', type=Path, metavar='RENDERED_SITE',
                        help="execute recipes from the trusted site build's Markdown output")
    parser.add_argument('--fixture-toolchain', type=Path, metavar='PREFIX',
                        help='the installed toolchain fixture built by //:place-test-install')
    parser.add_argument('--site-revision', help='site source commit used by the renderer')
    parser.add_argument('--hirsel-revision', help='Hirsel source commit used by the renderer')
    args = parser.parse_args()
    recipe_args = (args.recipes, args.fixture_toolchain, args.site_revision, args.hirsel_revision)
    if any(recipe_args) and not all(recipe_args):
        parser.error('--recipes requires --fixture-toolchain, --site-revision and --hirsel-revision')
    if args.recipes and not all(re.fullmatch(r'[0-9a-f]{40}', revision)
                                for revision in (args.site_revision, args.hirsel_revision)):
        parser.error('rendered source revisions must be full commit SHAs')
    try:
        errors = list(check(ROOT))
        if args.recipes and not errors:
            recipes = {path.removeprefix(RENDERED): gates[0].removeprefix('recipe=')
                       for path, gates in registry(ROOT).items() if path.startswith(RENDERED)}
            errors.extend(execute(recipes, args.recipes, args.fixture_toolchain,
                                  args.site_revision, args.hirsel_revision))
    except (OSError, ValueError) as error:
        errors = [str(error)]
    for error in errors:
        print(error, file=sys.stderr)
    return int(bool(errors))


if __name__ == '__main__':
    sys.exit(main())
