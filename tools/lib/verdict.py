"""Content keys and the Hirsel verdict CLI boundary for external verification tools."""

import hashlib
import json
import os
import subprocess
import sys
import time


def file_hash(path):
    with open(path, 'rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def key(namespace, *parts):
    framed = json.dumps([namespace, *parts], sort_keys=True, separators=(',', ':'))
    return hashlib.sha256(framed.encode()).hexdigest()


class Verdict:
    def __init__(self, hirsel, domain, digest):
        self.hirsel = hirsel
        self.options = ['--domain', domain, '--key', digest, '--config', digest, '--json']
        if tier := os.environ.get('HIRSEL_VERDICT_TIER'):
            self.options.extend(['--tier', tier])

    def _run(self, command, options):
        try:
            result = subprocess.run([self.hirsel, 'cache', 'verdict', command, *self.options, *options],
                                    capture_output=True, text=True)
            if not result.stdout:
                raise RuntimeError(result.stderr.strip() or f'exit {result.returncode}')
            reply = json.loads(result.stdout)
            if (not isinstance(reply, dict) or reply.get('v') != 2
                    or reply.get('exit') != result.returncode):
                raise RuntimeError('invalid verdict envelope')
            data = reply.get('result')
            refusal = reply.get('error') or {}
            miss = command == 'get' and result.returncode == 1 and refusal.get('code') == 'verdict_missing'
            if isinstance(data, dict) and (result.returncode == 0 or miss):
                return data
            raise RuntimeError(refusal.get('message') or f'exit {result.returncode}')
        except (OSError, ValueError, RuntimeError) as error:
            print(f'hirsel cache verdict {command}: {error}', file=sys.stderr, flush=True)
            return {}

    def get(self, *options):
        data = self._run('get', options)
        return data.get('outcome') if data.get('hit') is True else None

    def put(self, outcome, started, *options):
        self._run('put', ['--outcome', json.dumps(outcome), '--wall-ms',
                          str(round((time.monotonic() - started) * 1000)), *options])
