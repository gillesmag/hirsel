#!/usr/bin/env python3
"""Check repository paths, Hirsel CLI names and Packing terminology.

An adjacent <!-- doc-ref: historical --> preserves a path quoted from an old
revision. Use <!-- doc-ref: planned --> for planned CLI and
<!-- doc-ref: external --> for options outside the driver CLI. A marker applies
only to the preceding code span.
"""

from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
DOCS = (
    'README.md',
    'docs/building.md',
    'docs/PRIMER.md',
    'docs/COOKBOOK.md',
    'core/programs/store/STORE-SPEC.md',
    'core/programs/runner/RUNNER-SPEC.md',
)
DRIVER = 'crates/hirsel-cli-args/src/lib.rs'
EXEMPT = r'<!-- doc-ref: (historical|planned|external) -->'
CODE_SPAN = re.compile(r'(?<!`)(`+)(?!`)(.+?)(?<!`)\1(?!`)(?:[ \t]*' + EXEMPT + r')?')
FENCE = re.compile(r'^\s*(`{3,}|~{3,})([^`~]*)$')
REPO_PATH = re.compile(r'(?:core|crates|docs|tools)/[^\s:#]+(?::\d+(?:-\d+)?)?(?:#[^\s]+)?$')
FLAG = re.compile(r'(?<![\w/-])--[a-zA-Z][\w-]*')
COMMAND = re.compile(r'^hirsel\s+([a-zA-Z][\w-]*)(?=\s|$)(?:\s+([a-zA-Z][\w-]*)(?=\s|$))?')
SHELL_SEPARATOR = re.compile(r'\s+(?:&&|\|\||[;|])\s+|\s+#.*$')


def cli_names(root):
    driver = root / DRIVER
    source = driver.read_text(encoding='utf-8')
    catalogue = source.split('\ncommands! {', 1)[1].split('\n}', 1)[0]
    commands = {}
    for name, usage in re.findall(r'^\s*"([\w -]+)", "((?:[^"\\]|\\.)*)"', catalogue, re.M):
        parent, _, child = name.partition(' ')
        children = commands.setdefault(parent, set())
        if child:
            children.add(child)
        elif match := re.match(r'[\w-]+ ([a-z][\w-]*)\b', usage):
            children.add(match[1])

    flag_source = driver.with_name('flags.rs').read_text(encoding='utf-8')
    options = flag_source.split('\nflags! {', 1)[1].split('\n}', 1)[0]
    flags = {
        flag
        for names in re.findall(r'^\s*\w+ \[([^\]]+)\]', options, re.M)
        for flag in FLAG.findall(names)
    }
    if not flags:
        raise ValueError('empty flag declarations')
    help_flag = source.split('\nconst HELP: Flag = Flag {', 1)[1].split('\n};', 1)[0]
    flags.update(FLAG.findall(help_flag))
    # Top-level switches such as --version are handled directly by parse().
    parser = driver.with_name('parsing.rs').read_text(encoding='utf-8')
    flags.update(re.findall(r'\bif name == "(--[\w-]+)"', parser))
    if not commands or not flags:
        raise ValueError('empty command or option catalogue')
    return commands, flags


def references(document):
    fence = None
    for line_no, line in enumerate(document.splitlines(), 1):
        marker = FENCE.fullmatch(line)
        info = marker[2].strip() if marker else ''
        if fence:
            delimiter, shell = fence
            if marker and not info and marker[1].startswith(delimiter):
                fence = None
            elif shell:
                for command in SHELL_SEPARATOR.split(line):
                    command = command.strip().removeprefix('$ ').lstrip()
                    if command.startswith('hirsel '):
                        yield line_no, command
        elif marker:
            fence = marker[1], info in ('', 'sh', 'bash', 'shell', 'console', 'text')
        else:
            for span in CODE_SPAN.finditer(line):
                if not span[3]:
                    yield line_no, span[2].strip()


def check(root):
    packing_terms = subprocess.run(
        ['git', 'grep', '--untracked', '-nIiE', '(^|[^[:alnum:]])workshops?([^[:alnum:]]|$)',
         '--', 'docs/spec', 'crates', 'tools/buck2'],
        cwd=root, capture_output=True, text=True)
    if packing_terms.returncode > 1:
        raise ValueError(packing_terms.stderr.strip())
    for hit in packing_terms.stdout.splitlines():
        yield f'{hit} (use the actual Packing grant or native entry name)'

    installer_source = (root / 'crates/hirsel-distribution/src/lib.rs').read_text(encoding='utf-8')
    installer = re.search(r'^pub const STANDALONE_INSTALLER: &str = "([^"]+)";$', installer_source, re.M)
    building = (root / 'docs/building.md').read_text(encoding='utf-8')
    section = building.partition('## The installation\n')[2].partition('\n## ')[0]
    documented = re.search(r'with `(curl [^`]+)`', section)
    if not installer or not documented or installer[1] != documented[1]:
        yield 'docs/building.md: The installation command must match STANDALONE_INSTALLER'

    commands, flags = cli_names(root)
    docs = sorted([*(root / name for name in DOCS), *(root / 'docs/spec').glob('*.md')])
    for doc in docs:
        refs = list(references(doc.read_text(encoding='utf-8')))
        # Positive control: every checked doc quotes code, so a doc with no
        # references means extraction (CODE_SPAN, FENCE) stopped matching.
        if not refs:
            yield f'{doc.relative_to(root)}: no code spans or shell commands extracted'
        for line, ref in refs:
            location = f'{doc.relative_to(root)}:{line}'
            if REPO_PATH.fullmatch(ref):
                path = re.split(r'[:#]', ref, maxsplit=1)[0]
                if not (root / path).exists():
                    yield f'{location}: missing repo path {path}'
                continue

            command = COMMAND.match(ref)
            if command:
                name, child = command.groups()
                if name not in commands:
                    yield f'{location}: unknown Hirsel command {name}'
                elif child and commands[name] and child not in commands[name]:
                    yield f'{location}: unknown Hirsel command {name} {child}'
                elif name == 'help' and child and child not in commands:
                    yield f'{location}: unknown Hirsel command {child}'
            if command or ref.startswith(('--', 'hirsel --')) or ref.split(' ', 1)[0] in commands:
                # A bare -- forwards the rest of the example to the program.
                arguments = re.split(r'(?<![\w/-])--(?=\s|$)|\s+#', ref, maxsplit=1)[0]
                for flag in FLAG.findall(arguments):
                    if flag not in flags:
                        yield f'{location}: unknown Hirsel flag {flag}'


def main():
    try:
        errors = list(check(ROOT))
    except (IndexError, OSError, ValueError) as error:
        print(f'{DRIVER}: could not check documentation references ({error})', file=sys.stderr)
        return 1
    if errors:
        print('\n'.join(errors), file=sys.stderr)
    return bool(errors)


if __name__ == '__main__':
    sys.exit(main())
