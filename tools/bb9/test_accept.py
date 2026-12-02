"""Exercise the BB-9 command with synthetic observations and rejected evidence."""

from copy import deepcopy
import json
from pathlib import Path
import subprocess
import tempfile
import unittest

from accept import CELLS


HERE = Path(__file__).resolve().parent
DIGEST = "a" * 64


def install():
    inodes = {"tcp/80": 1001, "tcp/443": 1002, "udp/443": 1003}
    first = dict(uid=410, caps_effective="0" * 16, caps_ambient="0" * 16, delegate=True,
                 private_operator=True, memory_max=2**30, pids_max=128, service="hirsel.service",
                 ready=True, artifact_sha256=DIGEST, installed_sha256="b" * 64, verified_digest=DIGEST,
                 socket_inodes=inodes, launcher_inodes=deepcopy(inodes), boot_id="initial",
                 catalog_id="cat-a", host_key="key-a", head="15", store_id="store-a")
    reboot = dict(deepcopy(first), boot_id="rebooted",
                  socket_inodes={name: inode + 10 for name, inode in inodes.items()},
                  launcher_inodes={name: inode + 10 for name, inode in inodes.items()})
    return {
        "bad-artifact": dict(exit=1, serving=False, operation="digest", diagnostic="bad payload digest"),
        "missing-management": dict(exit=1, serving=False, operation="clone3", diagnostic="needs clone3"),
        "first": first,
        "repeat": deepcopy(first),
        "reboot": reboot,
        "upgrade": dict(deepcopy(reboot), artifact_sha256="c" * 64, installed_sha256="d" * 64,
                        verified_digest="c" * 64, submitted_requests=["r8", "r9", "r10"],
                        requests={"r8": "completed", "r9": "retriable", "r10": "deadline"}),
        "local-operator": dict(owner_exit=0, other_uid_exit=1, other_uid_operation_committed=False),
        "stop": dict(descendants_before=[501, 502, 503], descendants_after=[], live_pids_after=[500]),
    }


def join():
    first = dict(catalog_id="cat-a", node_id=3, incarnation="boot-a", host_key="key-a")
    second = dict(catalog_id="cat-b", node_id=4, incarnation="boot-b", host_key="key-b")
    before = dict(fleet="fleet-a", roster=[first])
    joined = dict(fleet="fleet-a", roster=[first, second], host_key="key-b", exit=0)
    return {
        "before": before,
        "join": joined,
        "replay": dict(deepcopy(joined), exit=3, reason="replay"),
        "expired": dict(deepcopy(joined), exit=3, reason="expired"),
    }


def placement():
    order = dict(kind="Assign", node=4, sequence=17)
    deploy = dict(exit=0, receipt=dict(request_id="r17", order=order), verified_signer="control-a",
                  signed_orders=[order], store_id="store-aa", origin="admitted-a", head=10)
    return {
        "before": dict(controller_key="control-a", eligible_nodes=[4, 6]),
        "deploy": deploy,
        "retry": deepcopy(deploy),
        **{reason: dict(exit=3, reason=reason, assignment=order, signed_orders=[])
           for reason in CELLS["placement"][4:-1]},
        "denied": dict(exit=3, reason="authority", assignment=order, signed_orders=[]),
        "move": dict(verified_signer="control-a", order=dict(kind="Move", node=6, sequence=18),
                     store_id="store-aa", origin="admitted-a", reopened_head=15, acknowledged_head=15,
                     overlapping_writes=[dict(node=4, result="fenced"), dict(node=6, result="acknowledged")],
                     acknowledged_rows=["id:8", "id:9", "id:15"], reopened_rows=["id:8", "id:9", "id:15"]),
    }


def secrets():
    return {
        name: dict(plaintext_locations=[], **facts)
        for name, facts in {
            "sealed": dict(seal_mode="host", host="key-a", generation=3, proof="proof-one", blob="cipher-one"),
            "restart": dict(host="key-a", generation=3, proof="proof-one"),
            "wrong-host": dict(host="key-b", exit=3, refusal="wrong-host", blob="cipher-one", proof=None),
            "recover": dict(host="key-b", generation=4, proof="proof-one", blob="cipher-two",
                            without_recovery_exit=3),
            "rotate": dict(host="key-b", generation=5, proof="proof-two"),
            "old-generation": dict(generation=4, exit=3, proof=None, refusal="retired-generation"),
        }.items()
    }


def edge():
    challenges = {name: dict(chain_verified=True, identifier=identity, cleaned=True)
                  for name, identity in (("http-01", "site.test"), ("tls-alpn-01", "tls.test"),
                                         ("dns-01", "*.site.test"))}
    return {
        "issued": dict(serial="serial-1", challenges=challenges),
        "denied": dict(exit=3, reason="consent", serial="serial-1"),
        "wrong-kek": dict(exit=3, reason="kek", serial="serial-1"),
        "renewed": dict(serial="serial-2", session_before="sess-4", session_after="sess-4",
                        stream_before=True, stream_after=True),
        "recovered": dict(
            serial="serial-2", chain_verified=True, issuer_restarted=True, ingress_restarted=True,
            limits={name: dict.fromkeys(("1.1", "2", "3"), status)
                    for name, status in (("rate", 429), ("concurrency", 503), ("body", 413), ("timeout", 408))},
            no_store=True, stripped_cookie=True, canonical_path_refused=True,
            untrusted_forwarded_address_ignored=True, fallback_preserved=True),
    }


def registry():
    return {"install": dict(origin="https://pkg.hirsel.ai", content_version=5, empty_store=True,
                            frozen_check_exit=0, version="1.0.0", expected_version="1.0.0",
                            root="sha256:" + DIGEST, expected_root="sha256:" + DIGEST)}


FIXTURES = {"install": install, "join": join, "placement": placement, "secrets": secrets,
            "edge": edge, "public-registry": registry}


class Acceptance(unittest.TestCase):
    def run_cell(self, cell, facts, arch="amd64"):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            fixture = root / "fixture.json"
            fixture.write_text(json.dumps({cell: facts}))
            output = root / "out"
            result = subprocess.run(["python3", "-B", HERE / "accept.py", cell,
                                     "--arch", arch, "--fixture", fixture, "--output", output],
                                    capture_output=True, text=True)
            self.assertEqual(json.loads((output / "run.json").read_text())["mode"], "fixture")
            return result

    def test_cells_select_independently_on_both_targets(self):
        for arch in ("amd64", "arm64"):
            for cell, make in FIXTURES.items():
                with self.subTest(cell=cell, arch=arch):
                    result = self.run_cell(cell, make(), arch)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn(f"{cell} {arch}: PASS (fixture)", result.stdout)

    def test_observed_failures_block_each_cell(self):
        cases = [
            ("install", "upgrade", "requests", {"r9": "retriable"}, "account for live requests"),
            ("install", "repeat", "launcher_inodes", {}, "listener identities"),
            ("join", "replay", "roster", [], "without changing the roster"),
            ("placement", "retry", "signed_orders", [], "one durable signed assignment"),
            ("placement", "move", "reopened_rows", ["id:8", "id:15"], "every acknowledged write"),
            ("secrets", "wrong-host", "proof", "proof-one", "wrong host key"),
            ("secrets", "rotate", "plaintext_locations", ["exec environment"], "plaintext leaked"),
            ("edge", "renewed", "session_after", "sess-5", "preserve an open stream"),
            ("edge", "recovered", "limits", {"rate": {"1.1": 429, "2": 429, "3": 503}}, "client refusal"),
            ("public-registry", "install", "content_version", 4, "qualified v5 package"),
        ]
        for cell, stage, field, value, message in cases:
            with self.subTest(cell=cell, stage=stage, field=field):
                facts = FIXTURES[cell]()
                facts[stage][field] = value
                result = self.run_cell(cell, facts)
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertIn(message, result.stderr)

    def test_public_registry_requires_explicit_qualification_before_contacting_host(self):
        with tempfile.TemporaryDirectory() as work:
            output = Path(work) / "out"
            result = subprocess.run(["python3", "-B", HERE / "accept.py", "public-registry",
                                     "--arch", "amd64", "--host", "invalid.test", "--driver", "/missing",
                                     "--output", output], capture_output=True, text=True)
            self.assertEqual(result.returncode, 2, result.stdout)
            self.assertIn("--registry-qualified", result.stderr)
            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
