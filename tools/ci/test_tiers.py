"""ci/main and ci/nightly are green iff the failing labels are a subset of the known reds; tier M
never runs more than the fixed set plus a small affected set; tier N's shards partition one universe."""

import json
from pathlib import Path
import re
import sys
import tempfile
import unittest

import tiers

sys.path.insert(0, str(tiers.ROOT / "tools"))
from check_ci_reach import parse_yaml  # noqa: E402

BASELINE = {
    "//:core-store-s2-llvm-c-1": {"ticket": "FIG-1", "owner": "S&R", "first_red": "aaaa"},
    "gate:fmt-full-tree": {"ticket": "FIG-2", "owner": "Compiler", "first_red": "bbbb"},
}
AREAS = {"//:core-": "Compiler", "//:core-store-": "S&R", "gate:": "Verification"}
WINDOW = "1111111..2222222"


class StatusRule(unittest.TestCase):
    def test_known_reds_only_is_green_and_counted(self):
        state, description, _ = tiers.evaluate(
            {"//:core-store-s2-llvm-c-1", "gate:fmt-full-tree"}, [], BASELINE, AREAS, WINDOW)
        self.assertEqual((state, description), ("success", "green, 2 known reds"))

    def test_no_reds_is_green(self):
        self.assertEqual(tiers.evaluate(set(), [], BASELINE, AREAS, WINDOW)[:2], ("success", "green, 0 known reds"))

    def test_a_label_outside_the_baseline_is_red_with_window_and_owner(self):
        state, description, lines = tiers.evaluate(
            {"//:core-store-s2-llvm-c-1", "//:core-store-no-sync"}, [], BASELINE, AREAS, WINDOW)
        self.assertEqual(state, "failure")
        self.assertEqual(description, f"1 new red: //:core-store-no-sync (S&R) in {WINDOW}")
        self.assertIn("| `//:core-store-no-sync` | S&R |", lines)

    def test_a_shard_with_no_report_is_red(self):
        state, description, _ = tiers.evaluate(set(), ["2/4"], BASELINE, AREAS, WINDOW)
        self.assertEqual(state, "failure")
        self.assertTrue(description.startswith("1 new red: shard:2/4"), description)

    def test_failures_read_gates_jobs_and_every_non_pass_verdict(self):
        needs = {
            "plan": {"result": "success", "outputs": {}},
            "shards": {"result": "failure", "outputs": {}},
            "core": {"result": "failure", "outputs": {"gates": json.dumps(
                {"build": "success", "fmt-full-tree": "failure", "h2spec": "skipped"})}},
            "cargo": {"result": "failure", "outputs": {}},
            "proofs": {"result": "success", "outputs": {}},
        }
        with tempfile.TemporaryDirectory() as reports:
            for index, verdicts in ((1, {"//:a": "pass", "//:b": "fail"}), (2, {"//:c": "unknown"})):
                path = Path(reports) / f"tier-m-verdicts-{index}"
                path.mkdir()
                (path / "verdicts.json").write_text(json.dumps({"verdicts": verdicts}))
            failing, missing = tiers.failures(needs, tiers.read_reports(reports, "tier-m-verdicts", 3), 3)
        self.assertEqual(failing, {"gate:fmt-full-tree", "job:cargo", "//:b", "//:c"})
        self.assertEqual(missing, ["3/3"])

    def test_an_entry_without_an_owner_is_refused(self):
        with tempfile.NamedTemporaryFile("w", suffix=".toml") as baseline:
            baseline.write('[areas]\n[reds."//:x"]\nticket = "FIG-1"\nfirst_red = "aaaa"\n')
            baseline.flush()
            with self.assertRaises(ValueError):
                tiers.load_baseline(baseline.name)


class ClippyGate(unittest.TestCase):
    def test_a_clippy_error_on_main_makes_ci_main_red(self):
        """The real linux-ci.yml, with only its tools/buck2/clippy.py step failed, against the real
        known reds: ci/main is red, naming that gate. Red when no job runs clippy.py, when the job's
        gates output drops its step, when Post ci/main does not wait for the job, or when the gate is
        baselined."""
        workflow = parse_yaml((tiers.ROOT / ".github/workflows/linux-ci.yml").read_text())
        jobs = workflow["jobs"]
        runs = [(name, step["id"]) for name, job in jobs.items() for step in job.get("steps") or ()
                if "tools/buck2/clippy.py" in str(step.get("run")) and step.get("id")]
        self.assertEqual(len(runs), 1, "exactly one tier-M step with an id runs tools/buck2/clippy.py")
        job, step = runs[0]
        self.assertIn(job, jobs["status"]["needs"])
        template = next(s["env"]["OUTCOMES"] for s in jobs[job]["steps"] if s.get("id") == "gates")
        outcomes = re.sub(r"\$\{\{ steps\.([\w-]+)\.outcome \}\}",
                          lambda m: "failure" if m.group(1) == step else "success", template)
        needs = {name: {"result": "success", "outputs": {}} for name in jobs["status"]["needs"]}
        needs[job] = {"result": "failure", "outputs": {"gates": outcomes}}
        baseline, areas = tiers.load_baseline()
        failing, missing = tiers.failures(needs, {index: {"verdicts": {}} for index in range(1, 7)}, 6)
        state, description, _ = tiers.evaluate(failing, missing, baseline, areas, WINDOW)
        self.assertEqual((failing, state), ({f"gate:{step}"}, "failure"))
        self.assertTrue(description.startswith(f"1 new red: gate:{step} "), description)


class LawBoard(unittest.TestCase):
    """The law board's parts reach the verdict one label per law; a board missing a part's labels or
    with no completed body anywhere is never green."""
    LAW = "law:runner@1/runner/http_stream_route_round_trip"
    BASELINE = {LAW: {"ticket": "FIG-3", "owner": "Network", "first_red": "cccc"}}
    AREAS = {"law:runner@1": "S&R", "law:board:": "Verification"}
    INFRA = ("failure", f"1 new red: law:board:infra (Verification) in {WINDOW}")

    def verdict(self, result, parts):
        """PARTS: one (labels text or None, bodies text or None) per board part."""
        with tempfile.TemporaryDirectory() as reports:
            for index, (labels, bodies) in enumerate(parts, 1):
                directory = Path(reports) / f"{tiers.LAW_PART}-{index}"
                directory.mkdir()
                if labels is not None:
                    (directory / tiers.LAW_LABELS).write_text(labels)
                if bodies is not None:
                    (directory / tiers.LAW_BODIES).write_text(bodies)
            failing, _ = tiers.failures({"law-board": {"result": result, "outputs": {}}}, {}, 0,
                                        tiers.read_law_board(reports, len(parts)))
        return tiers.evaluate(failing, [], self.BASELINE, self.AREAS, WINDOW, "ci/nightly")[:2]

    def test_a_red_law_outside_the_baseline_is_red_under_its_own_label(self):
        other = "law:runner@1/runner/test_wire_session"
        self.assertEqual(self.verdict("failure", [(json.dumps([self.LAW]), "3"), (json.dumps([other]), "1")]),
                         ("failure", f"1 new red: {other} (S&R) in {WINDOW}"))

    def test_a_baselined_red_law_alone_is_green(self):
        self.assertEqual(self.verdict("failure", [(json.dumps([self.LAW]), "2")]), ("success", "green, 1 known reds"))

    def test_a_part_whose_members_declare_no_tests_is_green_beside_parts_that_ran(self):
        self.assertEqual(self.verdict("success", [("[]", "0"), ("[]", "4")]), ("success", "green, 0 known reds"))

    def test_a_board_with_no_labels_is_never_green(self):
        for result, labels in (("failure", None), ("cancelled", None), ("success", None),
                               ("failure", "[]"), ("failure", '{"law": 1}'), ("failure", "[\"//:x\"]")):
            with self.subTest(result=result, labels=labels):
                self.assertEqual(self.verdict(result, [(labels, None)]), self.INFRA)

    def test_a_missing_part_or_no_body_anywhere_is_board_infra_beside_the_named_reds(self):
        for parts in ([(json.dumps([self.LAW]), "5"), (None, None)],
                      [(json.dumps([self.LAW]), "5"), ("[]", None)],
                      [(json.dumps([self.LAW]), "5"), ("[]", "true")],
                      [(json.dumps([self.LAW]), "0"), ("[]", "0")]):
            with self.subTest(parts=parts):
                self.assertEqual(self.verdict("failure", parts), self.INFRA)


class TestedBase(unittest.TestCase):
    def test_the_newest_ci_main_is_found_however_far_back_it_is(self):
        # 130 untested landings after the last ci/main (main on 2026-12-05) once shrank tier M to
        # the fixed set.
        history = [f"{i:040x}" for i in range(400)]
        real_run, real_completed = tiers.run, tiers.completed
        tiers.run = lambda *command: "\n".join(history)
        tiers.completed = lambda repo, shas, contexts: {history[130]} & set(shas)
        try:
            self.assertEqual(tiers.tested("o/r", history[0]), history[130])
        finally:
            tiers.run, tiers.completed = real_run, real_completed


    def test_a_green_ci_sentinel_counts_as_tested_only_in_the_watchdog_set(self):
        # The GraphQL answer for: ci/main failed on c2; ci/sentinel failed on c0 and passed on c1.
        shas = ["0" * 40, "1" * 40, "2" * 40]
        statuses = [{"s1": {"state": "FAILURE"}}, {"s0": None, "s1": {"state": "SUCCESS"}},
                    {"s0": {"state": "FAILURE"}, "s1": None}]
        answer = {"data": {"repository": {f"c{i}": {"oid": sha, "status": status}
                                          for i, (sha, status) in enumerate(zip(shas, statuses))}}}
        real_run = tiers.run
        tiers.run = lambda *command: json.dumps(answer)
        try:
            self.assertEqual(tiers.completed("o/r", shas, tiers.COVERED), {shas[1], shas[2]})
            self.assertEqual(tiers.completed("o/r", shas, tiers.TIER_M), {shas[2]})
        finally:
            tiers.run = real_run


class TierMPlan(unittest.TestCase):
    FIXED = {"//:f1", "//:f2"}

    def test_an_oversized_affected_set_runs_the_fixed_set_only(self):
        affected = {f"//:a{i}" for i in range(tiers.CAP + 1)} | self.FIXED
        selected, source = tiers.select(self.FIXED, affected, "c0ffee" * 7)
        self.assertEqual(selected, ["//:f1", "//:f2"])
        self.assertIn(f"{tiers.CAP + 1} affected leaves exceed {tiers.CAP}", source)

    def test_an_oversized_affected_set_keeps_its_past_cap_leaves(self):
        differential = "//:hirsel-core-program-tests-test-native_differential"
        affected = {f"//:a{i}" for i in range(tiers.CAP + 1)} | {differential}
        selected, _ = tiers.select(self.FIXED, affected, "c0ffee" * 7)
        self.assertEqual(selected, ["//:f1", "//:f2", differential])

    def test_a_small_affected_set_runs_with_the_fixed_set(self):
        affected = {f"//:a{i}" for i in range(tiers.CAP)} | {"//:f1"}
        selected, _ = tiers.select(self.FIXED, affected, "c0ffee" * 7)
        self.assertEqual(set(selected), affected | self.FIXED)

    def test_the_wasm_parity_shards_are_never_planned(self):
        # The fixed smoke leaf shares the nightly-only prefix and still runs.
        fixed = self.FIXED | {"//:core-wasm-parity-smoke"}
        affected = {"//:a1", "//:core-wasm-parity-std-3", "//:core-wasm-parity-front-1"}
        selected, _ = tiers.select(fixed, affected, "c0ffee" * 7)
        self.assertEqual(selected, ["//:a1", "//:core-wasm-parity-smoke", "//:f1", "//:f2"])

    def test_an_unplannable_affected_set_never_runs_the_universe(self):
        self.assertEqual(tiers.select(self.FIXED, None, "")[0], ["//:f1", "//:f2"])


HEAD = "a" * 40


def report(index, selected, verdict="pass", **overrides):
    return {"sha": HEAD, "shard": f"{index}/2", "universe": ["//:a", "//:b", "//:c"],
            "configured": {f"root{label}": "cfg" for label in selected},
            "verdicts": {f"root{label}": verdict for label in selected}} | overrides


class TierNUnion(unittest.TestCase):
    def test_shards_that_partition_the_universe_pass(self):
        found = {1: report(1, ["//:a", "//:c"]), 2: report(2, ["//:b"], "fail")}
        self.assertEqual(tiers.union_problems(found, 2, HEAD), [])
        self.assertEqual(tiers.passed_leaves(found), ["//:a", "//:c"])

    def test_a_shard_union_other_than_the_universe_fails(self):
        cases = {
            "no shard ran //:b": {1: report(1, ["//:a", "//:c"]), 2: report(2, [])},
            "//:a ran in shards 1 and 2": {1: report(1, ["//:a", "//:c"]), 2: report(2, ["//:a", "//:b"])},
            "different or empty universes": {1: report(1, ["//:a", "//:c"]),
                                             2: report(2, ["//:b"], universe=["//:b"])},
            "not aaaaaaaaaaaa": {1: report(1, ["//:a", "//:c"]), 2: report(2, ["//:b"], sha="b" * 40)},
        }
        for expected, found in cases.items():
            with self.subTest(expected):
                problems = tiers.union_problems(found, 2, HEAD)
                self.assertTrue(any(expected in problem for problem in problems), problems)


class TierNRot(unittest.TestCase):
    def test_a_known_red_that_passed_on_two_consecutive_nightlies_is_rot(self):
        # History old -> previous -> now. s1 passed on both nightlies: rot. s2 passed only now
        # (it failed on the previous nightly): one pass of an intermittent red keeps its entry.
        order = ["old", "previous", "now"]
        baseline = {label: {"ticket": "T", "owner": "S&R", "first_red": "old"}
                    for label in ("//:core-store-s1", "//:core-store-s2")}
        previous = {"sha": "previous", "passed": ["root//:core-store-s1"]}
        rot = tiers.rotted(baseline, {"//:core-store-s1", "//:core-store-s2"}, previous,
                           lambda a, b: order.index(a) <= order.index(b))
        self.assertEqual(rot, ["//:core-store-s1"])
        text = '[reds."//:core-store-s1"]\nticket = "T"\nowner = "S&R"\nfirst_red = "old"\n\n[reds."//:x"]\n'
        self.assertEqual(tiers.entry_lines(text, "//:core-store-s1"),
                         ['[reds."//:core-store-s1"]', 'ticket = "T"', 'owner = "S&R"', 'first_red = "old"'])


if __name__ == "__main__":
    unittest.main()
