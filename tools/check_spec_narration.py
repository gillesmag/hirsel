#!/usr/bin/env python3
"""Find revision history in the normative specs."""

import argparse
from collections import Counter
from pathlib import Path
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
CLEAN_LIST = 'tools/spec_narration_clean.txt'
FENCE = re.compile(r'^\s*(`{3,}|~{3,})(.*)$')
CODE_SPAN = re.compile(r'(?<!`)(`+)(?!`).*?(?<!`)\1(?!`)')
BYTE_STRING = re.compile(r'''\b(?:b|hex|x)(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')''')

REVISION = r'v\d+(?:\.\d+)+'
HASH = r'[0-9a-fA-F]{7,40}'
MONTH = (r'Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|Jun(?:e)?|Jul(?:y)?|'
         r'Aug(?:ust)?|Sep(?:t(?:ember)?)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?')
ISO_DATE = r'\d{4}-(?:0[1-9]|1[0-2])-(?:0[1-9]|[12]\d|3[01])'
SHORT_DATE = r'(?:0[1-9]|1[0-2])-(?:0[1-9]|[12]\d|3[01])'
MONTH_DATE = rf'(?:{MONTH})\.?\s+(?:0?[1-9]|[12]\d|3[01])'
DATE = rf'(?:{ISO_DATE}|{MONTH_DATE}|{SHORT_DATE})'
CODE_REFERENCE = re.compile(rf'(?:{REVISION}|{DATE}|{HASH})', re.IGNORECASE)

NARRATION = re.compile(
    rf'\b(?:formerly|previously(?=\s*[,;:]|\s+(?:the|it|we|was|were|had|used|ran|lacked|'
    rf'supported|required|meant|named|called|shipped|built|implemented|stored|kept)\b)'
    rf'|(?P<was>was\s+(?:(?:not\s+)?(?:implemented|introduced|superseded|deprecated|'
    rf'renamed|measured|revised)|originally|once)\b'
    rf'|(?:this|the)\s+(?:change|mechanism|implementation|spec|example|build|feature)'
    rf'\s+was\s+(?:built|added|checked|tested|written|removed)\b'
    rf'|(?:the|its)\s+(?:default|limit|policy|contract|rule)\s+was(?=\s+(?:\d|code\b)))'
    rf'|(?P<now>(?:(?:is|are|can)\s+)?now)(?=\s+\w)'
    rf'|since(?=[\s`*]+(?:version\s+\d+(?:\.\d+)*|{REVISION}|{DATE}|'
    rf'(?=[0-9a-f]*[a-f]){HASH}\b|commit\b))'
    rf'|(?P<replaced>(?:was|were|we|this\s+change)\s+replaced\b|(?-i:REPLACED)'
    rf'|replaced(?=\s+(?!by\b)[^.!?;:|]+?\s+with\b|\s*:))'
    rf'|(?P<no_longer>no\s+longer)(?=\s+(?:allows|accepts|constrains|decides|exposes|includes|'
    rf'needs|requires|supports|uses|works|(?:gets|is|are)\s+(?:required|reset|supported|used))\b)'
    rf'|(?P<used_to>used\s+to)(?=\s+\w))\b', re.IGNORECASE)
RUNTIME_CLAUSE = re.compile(
    r'\b(?:if|when|whenever|once|after|before|whose|whether|until)\b', re.IGNORECASE)
CHANGE_VERB = re.compile(
    r'\s+(?:accepts|adds|allows|binds|exposes|has|includes|keeps|limits|'
    r'reads|requires|shares|supports|takes|uses|writes)\b', re.IGNORECASE)
PASSIVE = re.compile(r'\b(?:is|are|was|were|be|been|being|gets?|got)\s+(?:\w+ly\s+)?$',
                     re.IGNORECASE)
REVISION_TAG = re.compile(rf'\b{REVISION}\b', re.IGNORECASE)
REVISION_HEADER = re.compile(
    r'^\s*(?:(?:#{1,6}\s+(?:\d+\.\s+)?|\*\*)\s*|(?=Version\s+[\d.]+\s*$))'
    r'(Version\s+\d+(?:\.\d+)+)\b',
    re.IGNORECASE)
WIRE_VERSION = re.compile(
    r'(?:\b(?:HTTP|TLS|DTLS|QUIC|PKCS#\d+|(?:wire|format|protocol)\s+version|version\s+(?:word|field))'
    r'[\s:`*=(]+|(?:^|[\s|])`?version`?[\s*]*[:=][\s*]*)[`*]*$', re.IGNORECASE)
COMMIT_HASH = re.compile(rf'\b{HASH}\b')
COMMIT_LABEL = re.compile(r'\b(?:commit|revision|sha)\s*[:=]?\s*[`(]*$', re.IGNORECASE)
EXTERNAL_REFERENCE_PIN = re.compile(
    r'\b(?:reference|oracle)\b.*\b(?:crate|implementation|suite|vectors?)\b.*\bcommit\b',
    re.IGNORECASE)
# A source locator pins its commit: `git:URL#REV` and a repository permalink alike.
GIT_SOURCE = re.compile(r'(?:\bgit:\S*#|\bgithub\.com/[\w.-]+/[\w.-]+/(?:blob|tree)/)$')
DATED_NOTE = re.compile(
    rf'(?<![\w./-])(?:{ISO_DATE}(?=T\d|(?![\w/-]|\.\w))|'
    rf'(?:{MONTH_DATE}|(?P<short>{SHORT_DATE}))(?![\w/-]|\.\w))',
    re.IGNORECASE)
RANGE_LABEL = re.compile(
    r'^\s*\|\s*$|\b(?:bits?|bytes?|lines?|offsets?|rows?|steps?|words?)\s*$',
    re.IGNORECASE)
RANGE_UNIT = re.compile(r'\s+(?:bits?|bytes?|lines?|offsets?|rows?|steps?|words?)\b', re.IGNORECASE)
RULING_REFERENCE = re.compile(
    r'\b(?i:lane\s+(?:[a-z][a-z0-9-]*-)?\d{3,}\b|rulings?\b(?!\s+out\b)|decisions?\s+\d+\b)'
    r'|\bDECISIONS\b|\b(?i:decisions\.md)\b|\bDecisions\b(?=[:.]?\s*(?:\*\*|$))')


def spec_paths(root):
    names = subprocess.check_output(
        ['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--',
         ':(glob)docs/spec/*.md', 'core/programs/store/STORE-SPEC.md',
         ':(glob)**/RUNNER-SPEC.md'],
        cwd=root, text=True)
    return sorted({name for name in names.split('\0') if name and (root / name).is_file()})


def prose_lines(document):
    fence = None
    for number, line in enumerate(document.splitlines(), 1):
        marker = FENCE.match(line)
        if fence:
            if marker and marker[1].startswith(fence) and not marker[2].strip():
                fence = None
        elif marker and (marker[1][0] == '~' or '`' not in marker[2]):
            fence = marker[1]
        else:
            yield number, line


def narration(line):
    # Keep code names out of the prose match, but retain quoted dates and commits
    # after "since".
    prose = CODE_SPAN.sub(
        lambda span: span[0] if CODE_REFERENCE.fullmatch(span[0].strip('`')) else 'code',
        line).replace('*', '')
    for match in NARRATION.finditer(prose):
        clause = re.split(r'[.!?;|]', prose[:match.start()])[-1]
        if match.lastgroup == 'used_to' and PASSIVE.search(clause):
            continue
        if match.lastgroup in ('now', 'no_longer', 'replaced', 'was') and RUNTIME_CLAUSE.search(clause):
            continue
        if match.lastgroup == 'replaced' and PASSIVE.search(clause):
            continue
        if (match.lastgroup == 'now' and match[0].lower() == 'now' and re.search(r'\w', clause)
                and not CHANGE_VERB.match(prose, match.end())):
            continue
        yield match[0]


def line_findings(line):
    line = BYTE_STRING.sub(lambda match: ' ' * len(match[0]), line)
    for match in narration(line):
        yield 'narration', match
    if header := REVISION_HEADER.match(line):
        yield 'version stamp', header[1]
    for match in REVISION_TAG.finditer(line):
        if not WIRE_VERSION.search(line[:match.start()]):
            yield 'version stamp', match[0]
    for match in COMMIT_HASH.finditer(line):
        prefix = line[:match.start()]
        token = match[0]
        if (token.lower() != 'ed25519' and not GIT_SOURCE.search(prefix)
                and not EXTERNAL_REFERENCE_PIN.search(line)
                and (not token.isdecimal() or COMMIT_LABEL.search(prefix))):
            yield 'commit hash', token
    for match in DATED_NOTE.finditer(line):
        if match['short'] and (RANGE_LABEL.search(line[:match.start()])
                               or RANGE_UNIT.match(line, match.end())):
            continue
        yield 'dated note', match[0]
    for match in RULING_REFERENCE.finditer(line):
        yield 'lane/ruling reference', match[0]


def check(root, *, blocking=False):
    paths = spec_paths(root)
    if blocking:
        clean = set((root / CLEAN_LIST).read_text(encoding='utf-8').split())
        if not clean:
            print(f'{CLEAN_LIST}: empty blocking spec list', file=sys.stderr)
            return False
        missing = clean - set(paths)
        for path in sorted(missing):
            print(f'{CLEAN_LIST}: {path} is not a spec file', file=sys.stderr)
        if missing:
            return False
        paths = sorted(clean)

    total = Counter()
    for path in paths:
        counts = Counter()
        for number, line in prose_lines((root / path).read_text(encoding='utf-8')):
            for kind, match in line_findings(line):
                print(f'{path}:{number}: {kind}: {match}',
                      file=sys.stderr if blocking else sys.stdout)
                counts[kind] += 1
        total.update(counts)
        if not blocking:
            print(f'{path}: {summary(counts)}')
    if not blocking:
        print(f'Total: {summary(total)}')
        return True
    if not total:
        print(f'spec narration: {len(paths)} blocking files pass', flush=True)
    return not total


def summary(counts):
    kinds = ', '.join(f'{kind}: {count}' for kind, count in sorted(counts.items()))
    return f'{sum(counts.values())} findings' + (f' ({kinds})' if kinds else '')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--blocking', action='store_true', help=f'enforce {CLEAN_LIST}')
    return 0 if check(ROOT, blocking=parser.parse_args().blocking) else 1


if __name__ == '__main__':
    sys.exit(main())
