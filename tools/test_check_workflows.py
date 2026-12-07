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
        run: tools/toolchain-dist/full-tests --shard ${{ matrix.shard }}/16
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
        problems = reach_census({'pr_only': [PR_ENTRY]}, always, default=REACH_UNIVERSE - {'//:law-d'})
        self.assertEqual([p.split(': ')[0] for p in problems], ['//:law-d'], problems)
        # full-tests refuses a run with no --shard or --target, and tier M's planned leaves are a capped
        # subset: neither reaches anything whole.
        sharded = 'run: tools/toolchain-dist/full-tests --shard ${{ matrix.shard }}/16'
        bare = always.replace(sharded, 'run: tools/toolchain-dist/full-tests')
        planned = always.replace(sharded, 'run: |\n'
                                 '          mapfile -t leaves < <(python3 tools/ci/tiers.py shard plan.json 1/6)\n'
                                 '          tools/toolchain-dist/full-tests "${args[@]}"')
        for workflow in (bare, planned):
            problems = reach_census({'pr_only': [PR_ENTRY]}, workflow)
            self.assertEqual(sorted(p.split(': ')[0] for p in problems), ['//:law-b', '//:law-d'], problems)

    def test_known_reds_rot(self):
        data = {'areas': {'//:law-': 'V'},
                'reds': {'//:law-a': {'ticket': 'a/T.md'}, '//:renamed': {'ticket': 'T.md'}, '//:law-c': {'ticket': ''},
                         'gate:h2spec': {'ticket': 'T.md#reds'}, 'gate:gone': {'ticket': 'T.md'}}}
        problems = check_ci_reach.known_red_problems(data, REACH_UNIVERSE, gates={'h2spec'})
        self.assertEqual(len(problems), 3, problems)
        self.assertTrue(any('`gate:gone`' in p and 'no test target, workflow step id or job' in p for p in problems),
                        problems)
        self.assertTrue(any('`//:renamed`' in p and 'not in the full-tests universe' in p for p in problems), problems)
        self.assertTrue(any('`//:law-c`' in p and 'is not `<path>.md' in p for p in problems), problems)
        self.assertIn('unrecognised shape', check_ci_reach.known_red_problems({'red': 'x'}, REACH_UNIVERSE)[0])
        laws = {'reds': {label: {'ticket': 'T.md'} for label in (
            'law:runner@1/runner/test_wire_session', 'law:hirsel.ai/fleet@1:infra', 'law:board:infra',
            'law:runner/test_wire_session', 'law:runner@1')}}
        problems = check_ci_reach.known_red_problems(laws, REACH_UNIVERSE)
        self.assertEqual(sorted(p.split('`')[1] for p in problems), ['law:runner/test_wire_session', 'law:runner@1'])

    def test_release_cut_runs_no_duplicate_shards_plan_or_tests(self):
        workflows = check_ci_reach.load_workflows(check_ci_reach.ROOT)
        self.assertEqual(check_ci_reach.release_cut_problems(workflows), [])
        linux_ci = (check_ci_reach.ROOT / '.github/workflows/linux-ci.yml').read_text()

        # Dropping the release_cut guard on shards, plan, evaluator-probe or proofs-tla must fail.
        for label, old, new, expected in (
            ('shards', '  shards:\n    name: Laws shard ${{ matrix.shard }}/6\n    needs: plan\n    if: ${{ !inputs.release_cut }}',
             '  shards:\n    name: Laws shard ${{ matrix.shard }}/6\n    needs: plan', 'job `shards`'),
            ('plan', '  plan:\n    name: Plan the tested window and target set\n    if: ${{ !inputs.release_cut }}',
             '  plan:\n    name: Plan the tested window and target set', 'job `plan`'),
            ('evaluator-probe',
             "if: ${{ !cancelled() && steps.build.outcome == 'success' && !inputs.release_cut && github.event_name == 'workflow_dispatch' }}",
             "if: ${{ !cancelled() && steps.build.outcome == 'success' && github.event_name == 'workflow_dispatch' }}",
             'Recheck provisional native-only laws on the evaluator'),
            ('proofs-tla',
             '  proofs-tla:\n    # The Store, Runner and Fleet model cells of each area changed since TESTED (every cell without\n'
             '    # a base). A plan failure still runs them; ci/main then reports job:plan.\n'
             '    needs: plan\n    if: ${{ !cancelled() && !inputs.release_cut }}',
             '  proofs-tla:\n    # The Store, Runner and Fleet model cells of each area changed since TESTED (every cell without\n'
             '    # a base). A plan failure still runs them; ci/main then reports job:plan.\n'
             '    needs: plan\n    if: ${{ !cancelled() }}',
             'both call formal-proofs.yml'),
        ):
            with self.subTest(label=label):
                self.assertIn(old, linux_ci)
                mutated = dict(workflows)
                mutated['linux-ci.yml'] = check_ci_reach.parse_yaml(linux_ci.replace(old, new, 1))
                problems = check_ci_reach.release_cut_problems(mutated)
                self.assertTrue(any(expected in p for p in problems), problems)

if __name__ == '__main__':
    unittest.main()
