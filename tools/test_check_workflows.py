"""Unit tests for workflow and supply-chain pinning policies in tools/check_workflows.py."""

from pathlib import Path
import tempfile
import unittest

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

    def test_supply_chain_scripts_and_dockerfile(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'deploy/pkg').mkdir(parents=True)
            (root / 'tools/toolchain-dist').mkdir(parents=True)
            (root / 'deploy/pkg/Dockerfile').write_text('FROM ubuntu:24.04\n')
            (root / 'tools/toolchain-dist/linux-release-setup.sh').write_text(
                'curl --proto "=https" --tlsv1.2 -fsSL https://sh.rustup.rs |\n  sh -s -- -y\n'
            )
            (root / 'tools/toolchain-dist/canary').write_text(
                'SMOKE_IMAGE = "ubuntu:24.04"\n'
                '"RUN curl -fsSL https://sh.rustup.rs | sh"\n'
            )
            issues = check_workflows.supply_chain_problems(root)
            self.assertTrue(any('Dockerfile:1' in i for i in issues), issues)
            self.assertTrue(any('linux-release-setup.sh:1' in i for i in issues), issues)
            self.assertTrue(any('canary:1' in i for i in issues), issues)
            self.assertTrue(any('canary:2' in i for i in issues), issues)

            # Now pin all of them and verify clean pass.
            (root / 'deploy/pkg/Dockerfile').write_text(f'FROM ubuntu:24.04@{GOOD_DIGEST}\n')
            (root / 'tools/toolchain-dist/linux-release-setup.sh').write_text(
                'curl --proto "=https" --tlsv1.2 -fsSL -o /tmp/rustup-init https://static.rust-lang.org/rustup/archive/1.29.3/x86_64-unknown-linux-gnu/rustup-init\n'
            )
            (root / 'tools/toolchain-dist/canary').write_text(
                f'SMOKE_IMAGE = "ubuntu:24.04@{GOOD_DIGEST}"\n'
                '"RUN curl -fsSL -o /tmp/rustup-init https://static.rust-lang.org/rustup/archive/1.29.3/x86_64-unknown-linux-gnu/rustup-init"\n'
            )
            self.assertEqual(check_workflows.supply_chain_problems(root), [])


if __name__ == '__main__':
    unittest.main()
