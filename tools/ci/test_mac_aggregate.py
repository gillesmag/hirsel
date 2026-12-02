"""Exercise the Mac CI result, workflow job derivation, and planned exclusions."""

from pathlib import Path
import tempfile
import unittest

import mac_aggregate
from mac_aggregate import aggregate


def regular_run():
    return {
        "plan": {"result": "success", "outputs": {
            "packed_places_reason": "manual dispatch only",
            "nightly_cross_reason": "scheduled only",
            "nightly_native_reason": "scheduled only",
        }},
        "cross": {"result": "success"},
        "mac": {"result": "success"},
        "mac_driver_inputs": {"result": "success"},
        "mac_driver_build": {"result": "success"},
        "packed_places": {"result": "skipped"},
        "mac_driver": {"result": "success", "outputs": {"tests": "success"}},
        "mac_compute": {"result": "success"},
        "nightly_cross": {"result": "skipped"},
        "nightly_native": {"result": "skipped"},
        "ios_inputs": {"result": "success"},
        "ios_simulator": {"result": "success"},
    }


class AggregateTest(unittest.TestCase):
    def test_regular_run_requires_all_driver_and_ios_jobs(self):
        jobs = regular_run()
        self.assertEqual(aggregate(jobs)[0], {})
        for job in ("mac_driver_inputs", "mac_driver_build", "mac_driver",
                    "ios_inputs", "ios_simulator"):
            with self.subTest(job=job):
                missing = jobs.copy()
                del missing[job]
                self.assertIn(f"mac-{job}", aggregate(missing)[0])

    def test_ios_failure_and_unexpected_skip_fail_aggregate(self):
        for job in ("ios_inputs", "ios_simulator"):
            for result in ("failure", "cancelled", "skipped"):
                with self.subTest(job=job, result=result):
                    jobs = regular_run()
                    jobs["plan"]["outputs"].pop(f"{job}_reason", None)
                    jobs[job] = {"result": result}
                    self.assertIn(f"mac-{job}", aggregate(jobs)[0])

    def test_mac_step_failures_report_named_cases(self):
        jobs = regular_run()
        jobs["mac"] = {
            "result": "failure",
            "outputs": {
                "images": "failure",
                "images_failures": '["patch_macho_image"]',
                "laws": "failure",
                "laws_failures": '["darwin_abi_law"]',
            },
        }
        failures, _ = aggregate(jobs)
        self.assertEqual(set(failures), {"mac-patch_macho_image", "mac-darwin_abi_law"})

    def test_workflow_job_omitted_from_aggregate_needs_fails(self):
        workflow_text = mac_aggregate.WORKFLOW.read_text(encoding="utf-8") + """
  unwired_gate:
    name: Unwired gate
    runs-on: ubuntu-24.04
    steps: []
"""
        with tempfile.TemporaryDirectory() as tmp:
            workflow = Path(tmp) / "mac-ci.yml"
            workflow.write_text(workflow_text, encoding="utf-8")
            failures, _ = aggregate(regular_run(), workflow=workflow)
            self.assertIn("mac-workflow-needs", failures)
            self.assertIn("unwired_gate", failures["mac-workflow-needs"])
            self.assertIn("mac-unwired_gate", failures)

    def test_failed_and_cancelled_driver_cannot_use_an_exclusion(self):
        for result in ("failure", "cancelled"):
            with self.subTest(result=result):
                jobs = regular_run()
                jobs["plan"]["outputs"]["mac_driver_reason"] = "intentional control"
                jobs["mac_driver"]["result"] = result
                self.assertIn(f"mac-mac_driver", aggregate(jobs)[0])

    def test_successful_job_cannot_hide_a_skipped_test_step(self):
        jobs = regular_run()
        jobs["mac_driver"]["outputs"]["tests"] = "skipped"
        self.assertIn("mac-mac_driver", aggregate(jobs)[0])

    def test_unexplained_skip_control_flags_both_unplanned_skips(self):
        jobs = regular_run()
        jobs["plan"]["outputs"].update({
            "control": "unexplained-skip",
            "mac_reason": "fixture build deliberately skipped",
            "mac_driver_inputs_reason": "negative control needs no fixtures",
            "mac_driver_build_reason": "negative control needs no binaries",
            "mac_compute_reason": "negative control needs no compute toolchain",
            "ios_inputs_reason": "negative control needs no Apple embed packages",
            "ios_simulator_reason": "negative control needs no iOS simulator run",
        })
        for job in ("cross", "mac", "mac_driver_inputs", "mac_driver_build", "mac_driver", "mac_compute",
                    "ios_inputs", "ios_simulator"):
            jobs[job] = {"result": "skipped"}
        failures, _ = aggregate(jobs)
        self.assertEqual(set(failures), {"mac-cross", "mac-mac_driver"})

    def test_declared_driver_exclusions_are_visible(self):
        jobs = regular_run()
        for job in ("mac_driver_inputs", "mac_driver_build", "mac_driver"):
            jobs["plan"]["outputs"][f"{job}_reason"] = "platform control"
            jobs[job] = {"result": "skipped"}
        failures, rows = aggregate(jobs)
        self.assertEqual(failures, {})
        self.assertIn("- Run native Mac driver unittests: skipped · platform control", rows)


if __name__ == "__main__":
    unittest.main()
