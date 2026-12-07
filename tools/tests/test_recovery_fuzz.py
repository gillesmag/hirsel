#!/usr/bin/env python3
"""Unit tests for H2.1 recovery_fuzz failure persistence and warm-cache rename checks."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(TOOLS))
import recovery_fuzz


def write_stub_compiler(path, body):
    path.write_text(f"#!{sys.executable}\n{body}\n")
    path.chmod(0o755)


STUB_COMPILER = r'''
import json
from pathlib import Path
import sys

cmd = sys.argv[1]
work = Path(sys.argv[2])
store = Path(sys.argv[sys.argv.index("--store") + 1])
packs = store / "g0"
packs.mkdir(parents=True, exist_ok=True)
existing = sorted(packs.glob("*.hpack"))
(packs / f"{len(existing):016x}.hpack").write_bytes(b"stub")

fail_seed_file = store.parent / "fail-on-use.txt"
use_count = len(existing) + 1

support = (work / "support.hirsel").read_text()
diags = []
if "pub fn number_renamed(" in support:
    if "stale-warm" not in str(store) and (work / "stale-marker").exists() and len(existing) > 0:
        pass  # Simulate a stale warm cache missing the cross-module rename.
    else:
        for name in ("probe.hirsel", "support.hirsel", "extra.hirsel"):
            for line_no, line in enumerate((work / name).read_text().splitlines(), 1):
                needle = "number(" if name == "support.hirsel" else "support.number("
                if needle in line and "pub fn number_renamed(" not in line:
                    diags.append({"kind": "refusal", "primary": {"module": name, "line": line_no}, "rule": "LANG-7"})

accepted = not diags
if (work / "force-mismatch").exists():
    diags = [{"kind": "refusal", "primary": {"module": "probe.hirsel", "line": 1}, "rule": "LANG-11"}]
    accepted = False

report = {"accepted": accepted, "rechecked": ["main"]}
payload = ({"result": {"check": report, "fix": {"converged": True, "applied": []}}, "diagnostics": diags}
           if cmd == "fix" else {"result": report, "diagnostics": diags})
print(json.dumps(payload))
raise SystemExit(0 if accepted else 1)
'''


class RecoveryFuzzTest(unittest.TestCase):
    def test_failure_persists_exact_bytes_and_warm_history(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            compiler = root / "stub-hirsel"
            write_stub_compiler(compiler, STUB_COMPILER)
            failures = root / "failures"
            args = type("Args", (), {"compiler": compiler, "libraries": None, "failure_dir": failures})()
            try:
                maps, _ = recovery_fuzz.generate(0)
                work = recovery_fuzz.worker_workspace()
                for file, source in recovery_fuzz.render(maps, set()).items():
                    (work / file).write_text(source)
                clean = recovery_fuzz.package_cli(args, work, "check", "clean_control")
                recovery_fuzz.expect_diagnostics(clean, maps, set(), "clean_control")
                recovery_fuzz.check_export_rename_restore(args, work, maps)

                # Now inject non-ASCII bytes and trigger a mismatch on warm epoch 0.
                raw_probe = "pub fn main() -> Result[(), Exit] { Ok(()) } // café\n".encode("utf-8")
                (work / "probe.hirsel").write_bytes(raw_probe)
                (work / "force-mismatch").write_bytes(b"1")
                bad = recovery_fuzz.package_cli(args, work, "check", "warm_mismatch")
                with self.assertRaises(recovery_fuzz.Failure) as ctx:
                    recovery_fuzz.expect_diagnostics(bad, maps, set(), "warm_mismatch")
                artifact = recovery_fuzz.save_failure(args, 7, ctx.exception)

                self.assertEqual((artifact / "probe.hirsel").read_bytes(), raw_probe)
                history = json.loads((artifact / "history.json").read_text())
                self.assertEqual(history["seed"], 7)
                self.assertEqual(history["cache_epoch"], 0)
                self.assertEqual(history["final_sources"]["probe.hirsel"], raw_probe.hex())
                self.assertEqual(history["failure"]["kind"], "warm_mismatch")
                self.assertEqual(history["failure"]["expected"], [])
                self.assertEqual(history["failure"]["observed"], [["probe.hirsel", 1, "LANG-11"]])
                phases = [cmd["phase"] for cmd in history["commands"]]
                self.assertEqual(phases, [
                    "clean_control", "export_rename_warm", "export_rename_fresh",
                    "export_restore_warm", "export_restore_fresh", "warm_mismatch",
                ])
                self.assertTrue(all("flags" in cmd and "packs_before" in cmd and "packs_after" in cmd
                                    for cmd in history["commands"]))
                self.assertTrue(history["commands"][-1]["packs_before"])
            finally:
                recovery_fuzz.cleanup_workers()
                if hasattr(recovery_fuzz._worker_local, "state"):
                    del recovery_fuzz._worker_local.state

    def test_export_rename_catches_stale_warm_cache(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            compiler = root / "stub-hirsel"
            write_stub_compiler(compiler, STUB_COMPILER)
            args = type("Args", (), {"compiler": compiler, "libraries": None, "failure_dir": root / "failures"})()
            try:
                maps, _ = recovery_fuzz.generate(3)
                work = recovery_fuzz.worker_workspace()
                for file, source in recovery_fuzz.render(maps, set()).items():
                    (work / file).write_text(source)
                recovery_fuzz.package_cli(args, work, "check", "clean_control")
                (work / "stale-marker").write_bytes(b"1")
                with self.assertRaises(recovery_fuzz.Failure) as ctx:
                    recovery_fuzz.check_export_rename_restore(args, work, maps)
                self.assertEqual(ctx.exception.kind, "export_rename_warm")
                self.assertTrue(ctx.exception.expected)
                self.assertEqual(ctx.exception.observed, [])
            finally:
                recovery_fuzz.cleanup_workers()
                if hasattr(recovery_fuzz._worker_local, "state"):
                    del recovery_fuzz._worker_local.state


if __name__ == "__main__":
    unittest.main()
