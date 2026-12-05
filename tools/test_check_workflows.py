"""Unit tests for the workflow policies in tools/check_workflows.py and the CI reach census in
tools/check_ci_reach.py."""

from pathlib import Path
import tempfile
import unittest

import check_ci_reach
import check_workflows

GOOD_SHA = '11d5960a326750d5838078e36cf38b85af677262'
GOOD_DIGEST = 'sha256:' + 'a' * 64

VALID_WORKFLOW = f"""\
name: Valid
on: [workflow_dispatch]
permissions:
  contents: read
jobs:
  check:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@{GOOD_SHA} # v4
        with:
          persist-credentials: false
      - uses: ./.github/workflows/local.yml
      - name: Verified install
        run: |
          curl --proto '=https' --tlsv1.2 -fsSL -o tool.tar.gz https://example.invalid/tool.tar.gz
          echo "{'b' * 64}  tool.tar.gz" | sha256sum --check
          python3 -m pip install --require-hashes -r requirements.txt
"""


class WorkflowPolicyTests(unittest.TestCase):
    def test_valid_workflow_passes(self):
        self.assertEqual(check_workflows.workflow_problems('ok.yml', VALID_WORKFLOW), [])

    def test_refuses_mutable_uses_tag(self):
        bad = VALID_WORKFLOW.replace(f'actions/checkout@{GOOD_SHA} # v4', 'actions/checkout@v4')
        issues = check_workflows.workflow_problems('bad.yml', bad)
        self.assertTrue(any('not pinned to a full 40-char commit SHA' in i for i in issues), issues)

    def test_refuses_checkout_without_persist_credentials_false(self):
        bad = VALID_WORKFLOW.replace('          persist-credentials: false\n', '')
        issues = check_workflows.workflow_problems('bad.yml', bad)
        self.assertTrue(any('omits `persist-credentials: false`' in i for i in issues), issues)

    def test_refuses_missing_top_level_permissions(self):
        bad = VALID_WORKFLOW.replace('permissions:\n  contents: read\n', '')
        issues = check_workflows.workflow_problems('bad.yml', bad)
        self.assertTrue(any('missing top-level `permissions:`' in i for i in issues), issues)

    def test_refuses_unverified_curl_pipe(self):
        for snippet in (
            '          curl -fsSL https://sh.rustup.rs | sh\n',
            '          curl -fsSL https://example.invalid/t.gz \\\n            | gzip -d > tool\n',
            '          curl -fsSL https://example.invalid/t.tgz \\\n            | tar -xz -C /tmp\n',
        ):
            with self.subTest(snippet=snippet):
                bad = VALID_WORKFLOW + snippet
                issues = check_workflows.workflow_problems('bad.yml', bad)
                self.assertTrue(any('unverified `curl | ...`' in i for i in issues), issues)

    def test_refuses_pip_without_require_hashes_and_brew_install(self):
        bad = VALID_WORKFLOW + '          python3 -m pip install tree-sitter==0.25.2\n          brew install xcodegen\n'
        issues = check_workflows.workflow_problems('bad.yml', bad)
        self.assertTrue(any('--require-hashes' in i for i in issues), issues)
        self.assertTrue(any('brew install' in i for i in issues), issues)

    def test_supply_chain_scripts(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'tools/toolchain-dist').mkdir(parents=True)
            (root / 'tools/toolchain-dist/linux-release-setup.sh').write_text(
                'curl --proto "=https" --tlsv1.2 -fsSL https://sh.rustup.rs |\n  sh -s -- -y\n'
            )
            (root / 'tools/toolchain-dist/canary').write_text(
                'SMOKE_IMAGE = "ubuntu:24.04"\n'
                '"RUN curl -fsSL https://sh.rustup.rs | sh"\n'
            )
            issues = check_workflows.supply_chain_problems(root)
            self.assertTrue(any('linux-release-setup.sh:1' in i for i in issues), issues)
            self.assertTrue(any('canary:1' in i for i in issues), issues)
            self.assertTrue(any('canary:2' in i for i in issues), issues)

            # Now pin all of them and verify clean pass.
            (root / 'tools/toolchain-dist/linux-release-setup.sh').write_text(
                'curl --proto "=https" --tlsv1.2 -fsSL -o /tmp/rustup-init https://static.rust-lang.org/rustup/archive/1.29.3/x86_64-unknown-linux-gnu/rustup-init\n'
            )
            (root / 'tools/toolchain-dist/canary').write_text(
                f'SMOKE_IMAGE = "ubuntu:24.04@{GOOD_DIGEST}"\n'
                '"RUN curl -fsSL -o /tmp/rustup-init https://static.rust-lang.org/rustup/archive/1.29.3/x86_64-unknown-linux-gnu/rustup-init"\n'
            )
            self.assertEqual(check_workflows.supply_chain_problems(root), [])


# Hand-written census fixture: `//:law-a` runs on schedule, `//:law-b` only on pull_request, the
# `//:suite` suite expands to `//:law-c`, and `//:law-d` only through test-filter (a subset).
REACH_WORKFLOW = """\
on:
  schedule:
    - cron: '0 * * * *'
  pull_request:
    paths: ["core/**"]
  workflow_call:
    inputs:
      release_cut:
        type: boolean
        required: true
jobs:
  core:
    runs-on: ubuntu-latest
    steps:
      - name: Scheduled laws
        run: |
          .buck2/bin/buck2 test -j4 \\
            //:law-a //:suite
      - name: Pull-request laws
        if: ${{ !cancelled() && github.event_name == 'pull_request' }}
        run: .buck2/bin/buck2 test //:law-b
      - name: One case of law-d
        run: tools/test-filter //:law-d -- tests::one
      - name: Everything, on a cut only
        if: ${{ inputs.release_cut }}
        run: tools/toolchain-dist/full-tests
"""
REACH_UNIVERSE = {'//:law-a', '//:law-b', '//:law-c', '//:law-d'}
REACH_SUITES = {'//:suite': ['//:law-c']}
PR_ENTRY = {'workflow': 'ci.yml', 'job': 'core', 'step': 'Pull-request laws', 'owner': 'V', 'slice': 'B1',
            'reason': 'r'}


def reach_census(reach, workflow=REACH_WORKFLOW, universe=REACH_UNIVERSE, default=None):
    return check_ci_reach.census(universe, {'ci.yml': check_ci_reach.parse_yaml(workflow)}, reach,
                                 '//:', {}, REACH_SUITES, default)


def gap(*labels):
    return {'owner': 'V', 'slice': 'B2', 'reason': 'r', 'labels': list(labels)}


class CiReachCensusTests(unittest.TestCase):
    def test_unreached_targets_fail_until_declared(self):
        # law-b runs only on PRs, law-d only filtered, and full-tests only under release_cut.
        problems = reach_census({'pr_only': [PR_ENTRY]})
        unreached = sorted(p.split(':', 2)[0] + ':' + p.split(':', 2)[1] for p in problems if 'no hosted lane' in p)
        self.assertEqual(unreached, ['//:law-b', '//:law-d'], problems)
        self.assertEqual(reach_census({'pr_only': [PR_ENTRY], 'gap': [gap('//:law-b', '//:law-d')]}), [])

    def test_stale_gap_entries_fail(self):
        reach = {'pr_only': [PR_ENTRY], 'gap': [gap('//:law-b', '//:law-d', '//:law-c', '//:gone')]}
        problems = reach_census(reach)
        self.assertTrue(any('`//:law-c`' in p and 'reached by a hosted lane' in p for p in problems), problems)
        self.assertTrue(any('`//:gone`' in p and 'matches no test target' in p for p in problems), problems)
        self.assertEqual(len(problems), 2, problems)

    def test_pull_request_only_guards_fail_and_stale_declarations_fail(self):
        problems = reach_census({'gap': [gap('//:law-b', '//:law-d')]})
        self.assertTrue(any('`Pull-request laws`' in p and 'no landed event' in p for p in problems), problems)
        landed = REACH_WORKFLOW.replace("github.event_name == 'pull_request'", "github.event_name != 'push'")
        problems = reach_census({'pr_only': [PR_ENTRY], 'gap': [gap('//:law-d')]}, landed)
        self.assertTrue(any('no longer a pull_request-only' in p for p in problems), problems)

    def test_pull_request_paths_workflow_without_a_landed_trigger_fails(self):
        pr_only = REACH_WORKFLOW.replace("  schedule:\n    - cron: '0 * * * *'\n", '')
        pr_only = pr_only.replace('  workflow_call:\n    inputs:\n      release_cut:\n        type: boolean\n'
                                  '        required: true\n', '')
        problems = reach_census({'gap': [gap('//:law-a', '//:law-b', '//:law-c', '//:law-d')]}, pr_only)
        self.assertTrue(any('ci.yml: triggers on pull_request but not on schedule or push' in p
                            for p in problems), problems)

    def test_landed_full_tests_reaches_only_the_default_universe(self):
        always = REACH_WORKFLOW.replace('if: ${{ inputs.release_cut }}', "if: github.event_name == 'schedule'")
        self.assertEqual(reach_census({'pr_only': [PR_ENTRY]}, always), [])
        # A label filter in full-tests drops law-d from its default universe: tier N's shards miss it.
        shard = always.replace('run: tools/toolchain-dist/full-tests',
                               'run: tools/toolchain-dist/full-tests --shard ${{ matrix.shard }}/16')
        problems = reach_census({'pr_only': [PR_ENTRY]}, shard, default=REACH_UNIVERSE - {'//:law-d'})
        self.assertEqual([p.split(': ')[0] for p in problems], ['//:law-d'], problems)
        # Tier M's planned leaves are a capped subset: they reach nothing whole.
        planned = always.replace('run: tools/toolchain-dist/full-tests', 'run: |\n'
                                 '          mapfile -t leaves < <(python3 tools/ci/tiers.py shard plan.json 1/6)\n'
                                 '          tools/toolchain-dist/full-tests "${args[@]}"')
        problems = reach_census({'pr_only': [PR_ENTRY]}, planned)
        self.assertEqual(sorted(p.split(': ')[0] for p in problems), ['//:law-b', '//:law-d'], problems)

    def test_known_reds_rot(self):
        data = {'areas': {'//:law-': 'V'},
                'reds': {'//:law-a': {'ticket': 'T'}, '//:renamed': {'ticket': 'T'}, '//:law-c': {'ticket': ''},
                         'gate:h2spec': {'ticket': 'FIG-1'}, 'gate:gone': {'ticket': 'FIG-2'}}}
        problems = check_ci_reach.known_red_problems(data, REACH_UNIVERSE, gates={'h2spec'})
        self.assertEqual(len(problems), 3, problems)
        self.assertTrue(any('`gate:gone`' in p and 'no test target, workflow step id or job' in p for p in problems),
                        problems)
        self.assertTrue(any('`//:renamed`' in p and 'not in the full-tests universe' in p for p in problems), problems)
        self.assertTrue(any('`//:law-c`' in p and 'names no ticket' in p for p in problems), problems)
        self.assertIn('unrecognised shape', check_ci_reach.known_red_problems({'red': 'x'}, REACH_UNIVERSE)[0])

    def test_a_known_red_that_passed_on_ci_nightly_fails_until_deleted(self):
        # History: old -> nightly -> new. law-a went red at `old` and passed at `nightly`: stale.
        # law-b went red again at `new`, after the nightly: a re-added red is not judged by it.
        # law-c failed on the nightly; law-d was not selected (absent from `passed`).
        order = ['old', 'nightly', 'new']
        nightly = {'sha': 'nightly', 'passed': ['root//:law-a', '//:law-b']}
        data = {'reds': {label: {'ticket': 'T', 'first_red': first} for label, first in
                         (('//:law-a', 'old'), ('//:law-b', 'new'), ('//:law-c', 'old'), ('//:law-d', 'old'))}}
        problems = check_ci_reach.known_red_problems(data, REACH_UNIVERSE, nightly=nightly,
                                                     is_ancestor=lambda a, b: order.index(a) <= order.index(b))
        self.assertEqual(len(problems), 1, problems)
        self.assertIn('`//:law-a` passed on ci/nightly at nightly', problems[0])


if __name__ == '__main__':
    unittest.main()
