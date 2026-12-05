#!/usr/bin/env python3
"""Negative-case unit tests for fmt.py checkers and the sanitizer runner."""

import contextlib
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))

import check_doc_refs
import check_repo_hygiene
import check_spec_narration
import check_workflows
import doc_gate


def load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


sanitizers_run = load_module("sanitizers_run", ROOT / "tools/sanitizers/run.py")


class GitRepoMixin:
    def make_repo(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.git(root, "init", "-q", "-b", "main")
        self.git(root, "config", "user.name", "test")
        self.git(root, "config", "user.email", "test@example.invalid")
        return root

    def git(self, root, *args):
        return subprocess.check_output(["git", *args], cwd=root, text=True)

    def write(self, root, rel, text):
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path


class SanitizerRunnerTests(unittest.TestCase):
    def test_empty_selection_exits_nonzero(self):
        for argv in (
            ["run.py", "miri", "--crates", "hirsel-cli-args"],
            ["run.py", "miri", "--crates", "hirsel-pack"],
            ["run.py", "tsan", "--crates", "hirsel-cli-args"],
        ):
            with self.subTest(argv=argv), tempfile.TemporaryDirectory() as tmp:
                json_out = Path(tmp) / "summary.json"
                with patch.object(sys, "argv", [*argv, "--json", str(json_out)]), \
                     patch.object(sanitizers_run, "check_toolchain", return_value=(True, "nightly")), \
                     contextlib.redirect_stderr(io.StringIO()):
                    try:
                        code = sanitizers_run.main()
                    except SystemExit as exc:
                        code = exc.code
                self.assertNotEqual(code, 0)
                self.assertFalse(json_out.exists())


class DocGateTests(GitRepoMixin, unittest.TestCase):
    def _fixture(self):
        root = self.make_repo()
        self.write(root, "docs/gated-documents.txt", "docs/guide.md fences\n")
        self.write(root, "docs/guide.md", "# Guide\n\n```hirsel\nfn main() {}\n```\n")
        self.git(root, "add", ".")
        self.git(root, "commit", "-qm", "init")
        return root

    def test_untracked_markdown_with_hirsel_fence_fails(self):
        root = self._fixture()
        self.write(root, "docs/untracked-note.md", "# Draft\n\n```hirsel\nfn bad() {}\n```\n")
        with patch.object(doc_gate.doc_constants, "check", return_value=iter(())):
            errors = list(doc_gate.check(root))
        self.assertTrue(any("docs/untracked-note.md" in err for err in errors), errors)

    def test_clean_fixture_passes_and_missing_listed_doc_fails(self):
        root = self._fixture()
        with patch.object(doc_gate.doc_constants, "check", return_value=iter(())):
            self.assertEqual(list(doc_gate.check(root)), [])
        (root / "docs/guide.md").unlink()
        with patch.object(doc_gate.doc_constants, "check", return_value=iter(())):
            errors = list(doc_gate.check(root))
        self.assertTrue(any("does not exist" in err for err in errors), errors)


class CheckDocRefsTests(GitRepoMixin, unittest.TestCase):
    def _fixture(self):
        root = self.make_repo()
        self.write(root, "crates/hirsel-cli-args/src/lib.rs", '''
commands! {
    "build", "hirsel build [PATH]"
    "test", "hirsel test [PATH]"
}
const HELP: Flag = Flag {
    names: &["--help"],
};
''')
        self.write(root, "crates/hirsel-cli-args/src/flags.rs", '''
flags! {
    RELEASE ["--release"]
}
''')
        self.write(root, "crates/hirsel-cli-args/src/parsing.rs", '''
if name == "--version" {}
''')
        self.write(root, "crates/hirsel-distribution/src/lib.rs",
                   'pub const STANDALONE_INSTALLER: &str = "curl -fsSL https://hirsel.ai/install.sh | sh";\n')
        self.write(root, "docs/building.md",
                   "# Build\n\n## The installation\nInstall with `curl -fsSL https://hirsel.ai/install.sh | sh`.\n\n## Next\n")
        for doc in check_doc_refs.DOCS:
            if doc != "docs/building.md":
                self.write(root, doc, "# Doc\n\nRun `hirsel build --release`.\n")
        self.write(root, "docs/spec/language.md", "# Spec\n\nUse `hirsel test`.\n")
        self.git(root, "add", ".")
        self.git(root, "commit", "-qm", "init")
        return root

    def test_rejects_missing_repo_path_unknown_flag_and_workshop_term(self):
        root = self._fixture()
        self.assertEqual(list(check_doc_refs.check(root)), [])
        self.write(root, "docs/spec/language.md",
                   "# Spec\n\nSee `crates/no-such-crate/src/lib.rs` and `hirsel build --bogus-flag` and workshop.\n")
        errors = list(check_doc_refs.check(root))
        self.assertTrue(any("missing repo path" in e for e in errors), errors)
        self.assertTrue(any("unknown Hirsel flag --bogus-flag" in e for e in errors), errors)
        self.assertTrue(any("workshop" in e.lower() for e in errors), errors)

    def test_rejects_unknown_command_and_installer_mismatch(self):
        root = self._fixture()
        self.write(root, "docs/building.md",
                   "# Build\n\n## The installation\nInstall with `curl https://wrong.example/install.sh`.\n\n## Next\n`hirsel bogus`\n")
        errors = list(check_doc_refs.check(root))
        self.assertTrue(any("STANDALONE_INSTALLER" in e for e in errors), errors)
        self.assertTrue(any("unknown Hirsel command bogus" in e for e in errors), errors)


class CheckSpecNarrationTests(GitRepoMixin, unittest.TestCase):
    def _fixture(self, spec_text, clean_list="docs/spec/sample.md\n"):
        root = self.make_repo()
        self.write(root, "docs/spec/sample.md", spec_text)
        self.write(root, "tools/spec_narration_clean.txt", clean_list)
        self.git(root, "add", ".")
        self.git(root, "commit", "-qm", "init")
        return root

    def test_blocking_fails_on_narration_version_stamp_and_empty_clean_list(self):
        clean_root = self._fixture("# Spec\n\nThe runtime enforces the configured memory bound.\n")
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertTrue(check_spec_narration.check(clean_root, blocking=True))

        dirty_root = self._fixture("# Spec\n\nPreviously the runtime used v1.2 and lane 5169.\n")
        with contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertFalse(check_spec_narration.check(dirty_root, blocking=True))
        self.assertIn("narration", err.getvalue())
        self.assertIn("version stamp", err.getvalue())
        self.assertIn("lane/ruling reference", err.getvalue())

        empty_list_root = self._fixture("# Spec\n\nClean.\n", clean_list="")
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertFalse(check_spec_narration.check(empty_list_root, blocking=True))


class CheckWorkflowsTests(GitRepoMixin, unittest.TestCase):
    def test_fails_on_empty_workflows_and_actionlint_error(self):
        root = self.make_repo()
        (root / ".github/workflows").mkdir(parents=True)
        fake_ok = self.write(root, "bin/actionlint-ok", "#!/bin/sh\nexit 0\n")
        fake_fail = self.write(root, "bin/actionlint-fail", "#!/bin/sh\necho 'bad workflow' >&2\nexit 1\n")
        fake_ok.chmod(0o755)
        fake_fail.chmod(0o755)

        with patch.object(check_workflows, "actionlint", return_value=fake_ok), \
             contextlib.redirect_stderr(io.StringIO()):
            self.assertFalse(check_workflows.check(root))

        self.write(root, ".github/workflows/ci.yml",
                   "name: CI\non: push\npermissions:\n  contents: read\njobs: {}\n")
        with patch.object(check_workflows, "actionlint", return_value=fake_fail), \
             contextlib.redirect_stderr(io.StringIO()):
            self.assertFalse(check_workflows.check(root))

        with patch.object(check_workflows, "actionlint", return_value=fake_ok):
            self.assertTrue(check_workflows.check(root))


class CheckRepoHygieneTests(GitRepoMixin, unittest.TestCase):
    def test_rejects_large_file_leaked_strings_and_missing_notice_path(self):
        root = self.make_repo()
        self.write(root, "ok.txt", "clean content\n")
        self.write(root, "third-party/NOTICES.md", "notice\n")
        self.write(root, "tools/toolchain-dist/notice-sources.json",
                   '{"adapted_source_notices": ["third-party/NOTICES.md"]}\n')
        # A private store key with a private cache, through scratch_xdg, or the caller's own state.
        self.write(root, "paired.py", "env = dict(os.environ, XDG_CACHE_HOME=c, XDG_STATE_HOME=s)\n"
                   "other = dict(os.environ, **scratch_xdg(c, s))\n"
                   "env['XDG_STATE_HOME'] = os.environ['XDG_STATE_HOME']\n")
        self.git(root, "add", ".")
        self.git(root, "commit", "-qm", "init")
        self.assertTrue(check_repo_hygiene.check(root))

        (root / "blob.bin").write_bytes(b"x" * (check_repo_hygiene.MAX_TRACKED_BYTES + 1))
        self.write(root, "leak.txt", "host=" + "bazelbox" + "-99\nurl=https://github.com/" + "SamGalanakis/" + "hirsel-lang\n")
        self.write(root, "tools/toolchain-dist/notice-sources.json",
                   '{"adapted_source_notices": ["third-party/MISSING.md"]}\n')
        self.write(root, "state_only.py", "ok = {'XDG_CACHE_HOME': c, 'XDG_STATE_HOME': s}\n"
                   "env = dict(os.environ, XDG_STATE_HOME=s)\n"
                   "env['XDG_STATE_HOME'] = s\n")
        self.git(root, "add", ".")
        with contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertFalse(check_repo_hygiene.check(root))
        output = err.getvalue()
        self.assertIn("blob.bin", output)
        self.assertIn("leak.txt", output)
        self.assertIn("third-party/MISSING.md", output)
        self.assertIn("state_only.py:2:", output)
        self.assertIn("state_only.py:3:", output)
        self.assertNotIn("state_only.py:1:", output)
        self.assertNotIn("paired.py", output)


if __name__ == "__main__":
    unittest.main()
