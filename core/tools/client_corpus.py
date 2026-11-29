#!/usr/bin/env python3
"""Regenerate the client conformance corpus from real Runner sessions checked against the Store."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

from contract_exec import source_manifest
from store_tests import ROOT, inputs, place_fixture


PROBE = """pub fn main(out: Stdout, tasks: Tasks) -> Result[(), Exit] waits {
    match stdout.write(out, runner_calls.client_corpus(tasks)) {
        Ok(()) => Ok(()),
        Error(_) => Error(Exit(status: 1u8)),
    }
}
"""


def contract_digest(root, step_schema, corpus):
    """CLIENT-SPEC section 7: the domain, then the digest of each input in order."""
    parts = [(root / 'docs/spec/CLIENT-SPEC.md').read_bytes(),
             (root / 'core/programs/runner/frame-schema.bin').read_bytes(), step_schema, corpus]
    whole = hashlib.sha256(b'hirsel.client.contract.v1')
    for part in parts:
        whole.update(hashlib.sha256(part).digest())
    return whole.hexdigest()


def generate(root, compiler, runtime, node=None, controls=()):
    """Returns the manifest bytes and, with node, the digest the SDK emits and the one it owes."""
    digests = None
    with tempfile.TemporaryDirectory(prefix='hirsel-client-corpus-') as directory:
        work = Path(directory)
        source = work / 'probe.hirsel'
        source.write_text(PROBE)
        manifest = inputs(root, tests=True, package='runner')
        manifest['packages'][-1]['sources'].append(
            {'file': str(source), 'modules': ['corpus_probe'], 'signatures': False})
        package = place_fixture(work / 'fixture', manifest, 'runner@1/corpus_probe/main', [])
        executable = work / 'probe'
        command = [compiler, 'build', *package, '--source-core', '--source-std',
                   '--store', work / 'store', '--set', 'build.root_limit=1342177280',
                   '-o', executable]
        for capability in ('Tasks', 'Stdout'):
            command.extend(['--grant', capability])
        if runtime:
            command.extend(['--runtime', runtime])
        subprocess.run(command, cwd=work, check=True, stdout=subprocess.DEVNULL)
        corpus = subprocess.check_output([executable], cwd=work)
        if node:
            # The witness replays Runner's recorded bytes into the TypeScript client. Its
            # expected values are the manifest's, which the probe took from the Store.
            # Any Place yields the Frame codec. This one is the recovery laws' Place.
            tests = root / 'core/programs/runner/tests'
            place = place_fixture(work / 'place-fixture',
                                  source_manifest(root, 'runner', ['runner'], tests / 'client_recovery_place.hirsel'),
                                  'runner@1/runner/recovery_main', [('replay', 'runner', 'recovery_replay')])
            build = [compiler, 'build', *place, '--source-core', '--source-std', '--store', work / 'store',
                     '--set', 'build.root_limit=268435456', '-o', work / 'place']
            for capability in ('Clock', 'Random', 'Tasks', 'Stdin', 'Stdout', 'Net=Listen 127.0.0.0/8 0-65535'):
                build.extend(['--grant', capability])
            if runtime:
                build.extend(['--runtime', runtime])
            subprocess.run(build, cwd=work, check=True, stdout=subprocess.DEVNULL)
            sdk = work / 'sdk'
            subprocess.run([compiler, 'sdk', 'ts', work / 'place', '--set', 'place.n_place=1048576',
                            '--output', sdk], cwd=work, check=True, stdout=subprocess.DEVNULL)
            (work / 'corpus.json').write_bytes(corpus)
            program = (f'import * as c from {json.dumps((sdk / "codec.js").as_uri())};'
                       f'import {{corpusLaws}} from {json.dumps((tests / "client.mjs").as_uri())};'
                       'await corpusLaws(c.Frame,process.argv[1],process.argv.slice(2));')
            subprocess.run([node, '--input-type=module', '--eval', program, work / 'corpus.json',
                            *controls], cwd=work, check=True)
            digests = (json.loads((sdk / 'package.json').read_text())['clientContractDigest'],
                       contract_digest(root, (sdk / 'step-schema.json').read_bytes(), corpus))
        return corpus, digests


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--compiler', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, default=os.environ.get('HIRSEL_CORE_RT_ARCHIVE'))
    parser.add_argument('--node', type=Path, help='replay the corpus into the TypeScript client')
    parser.add_argument('--control', action='append', default=[],
                        help='a mutation control the replay must reject; "all" runs each')
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    path = ROOT / 'core/programs/runner/tests/client-corpus.json'
    current, digests = generate(ROOT, args.compiler.resolve(), args.runtime.resolve() if args.runtime else None,
                       args.node.resolve() if args.node else None, args.control)
    if args.check:
        if not path.is_file() or path.read_bytes() != current:
            raise SystemExit('client-corpus.json is stale. Regenerate it with core/tools/client_corpus.py.')
    else:
        path.write_bytes(current)
    if digests and digests[0] != digests[1]:
        message = (f'clientContractDigest is {digests[0]} and its inputs hash to {digests[1]}. '
                   'Set CLIENT_CONTRACT_DIGEST in crates/hirsel-sdk/src/contract.rs.')
        if args.check:
            raise SystemExit(message)
        print(message)
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
