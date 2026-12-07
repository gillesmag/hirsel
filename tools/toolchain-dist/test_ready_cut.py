"""Exercise the ready-candidate controller with Git and scripted release services."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import platform
import runpy
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from archive_members import pack
import linux_cut
import pre_evidence
import release_failure
import release_prepare
import release_publish
import release_queue
from release_queue import CANARY_EVIDENCE, Queue, channel_floor, read_json, write_json
from release_record import sha

HERE = Path(__file__).resolve().parent


# The full-tests universe at the candidate as `full-tests --list` prints it; the sentinel runs PRIMARY
# (`--primary`) and `cut pre` runs the rest, the `nightly` delta.
UNIVERSE = ["root//:core-listed", "root//:core-unlisted", "root//:core-store-s1-llvm-release-a",
            "root//:core-store-s1-llvm-release-b"]
PRIMARY = UNIVERSE[:2]


def receipt(commit, labels, reds, shard=None):
    passes = set(labels) - set(reds)
    rows = {label: dict(revision=commit, status=1, provenance=dict(command_kind="LocalCommand", execution="fresh",
                        command_succeeded=True, signed_exit_code=0, suite=label[3:], configuration=dict(full_name="checked"),
                        event_timestamp=[int(time.time()), 0])) for label in passes}
    return dict(sha=commit, local_changes=False, partial=True, shard=shard, configured=dict.fromkeys(labels, "checked"),
                verdicts={label: "pass" if label in passes else "fail" for label in labels},
                executions=dict.fromkeys(passes, "fresh"), leaf_evidence=dict(claims={}, reused={}, fresh=rows),
                buck_exit_code=int(bool(set(labels) & set(reds))), errors=[])


def sentinel_cycle(commit, reds, **changes):
    """A finished main-sentinel tests record at commit over the primary selection (tools/main-sentinel)."""
    return dict(dict(sha=commit, selection="primary", chunks=2, chunk_runs=[{"chunk": "1/2"}, {"chunk": "2/2"}],
                     complete=True, verdict="red" if reds else "green", reds=dict.fromkeys(reds, commit),
                     leaf_receipts=[receipt(commit, [target.removeprefix("root")], reds, f"{i}/2")
                                    for i, target in enumerate(PRIMARY, 1)],
                     universe=len(PRIMARY), errors=[], previous_sha=None, finished_at="2026-12-06T12:00:00Z"),
                **changes)


def passing_command(args, commit, laws=(), delta_reds=()):
    """The release builder's commands at the subprocess edge: full-tests lists its selections and runs the
    nightly delta's leaves, Buck builds the toolchain and the law board writes its red labels."""
    if any(str(arg).endswith("full-tests") for arg in args):
        if "--list" in args:
            return SimpleNamespace(stdout="\n".join(PRIMARY if "--primary" in args else UNIVERSE) + "\n")
        leaves = [args[index + 1] for index, arg in enumerate(args) if arg == "--target"]
        write_json(Path(args[args.index("--verdict-report") + 1]), receipt(commit, leaves, delta_reds))
        return SimpleNamespace(stdout="")
    if args[0] == release_prepare.BUCK and args[1] == "build":
        return SimpleNamespace(stdout=json.dumps({release_prepare.TOOLCHAIN: "toolchain"}))
    if "--labels" in args:
        Path(args[args.index("--labels") + 1]).write_text(json.dumps(laws))
    return SimpleNamespace(stdout="")


class ReadyCutTest(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.origin = self.root / "origin"
        self.origin.mkdir()
        self.git("init", "--quiet", "-b", "main")
        self.git("remote", "add", "origin", str(self.origin))
        self.commit("docs/spec/package-minimum-base", "0.4.4\n")
        self.commit(CANARY_EVIDENCE, "schema 3")
        self.first = self.commit("tools/toolchain-dist/archive_members.py", "packager")
        self.git("tag", "v0.4.4-pre")
        self.queue = Queue(self.root / "state", self.origin)
        self.controller = runpy.run_path(str(HERE / "cut"))
        self.channels = self.enterContext(patch.object(release_publish, "rolling_channels",
                                                       return_value={"pre": "v0.4.4-pre"}))

    def git(self, *args):
        env = dict(os.environ, GIT_AUTHOR_NAME="Fixture", GIT_AUTHOR_EMAIL="fixture@example.invalid",
                   GIT_COMMITTER_NAME="Fixture", GIT_COMMITTER_EMAIL="fixture@example.invalid")
        return subprocess.check_output(["git", "-C", self.origin, *args], env=env, text=True).strip()

    def commit(self, path, text):
        file = self.origin / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
        self.git("add", path)
        self.git("commit", "--quiet", "-m", path)
        return self.git("rev-parse", "HEAD")

    def main(self, *args):
        with patch.dict(self.controller["main"].__globals__, ROOT=self.origin), \
             patch.object(sys, "argv", ["cut", "--state-dir", str(self.queue.directory), *args]), \
             patch.dict(os.environ, HIRSEL_RELEASE_TMPDIR=str(self.root / "tmp")):
            return self.controller["main"]()

    def tag(self, commit):
        return self.queue.rolling_tag(commit, int(time.time()), channel_floor(self.channels.return_value))

    def ready(self):
        tag = self.tag(self.first)
        directory, request = self.queue.request("canary", self.first, tag, (self.first,))
        release = directory / "release"
        release.mkdir()
        sums = release / "SHA256SUMS"
        sums.write_bytes(b"fixture")
        candidate = directory / "candidate"
        candidate.mkdir()
        record = {"tag": tag, "commit": self.first, "class": "canary", "sums_sha256": sha(sums)}
        write_json(candidate / "candidate.json", record)
        write_json(directory / "ready.json", {"candidate": record, "gates": {"release_gates": "passed"}})
        return directory, request

    def test_exact_request_survives_interruption_and_rejects_bad_identity(self):
        tag = self.tag(self.first)
        calls = []

        def interrupt(queue, directory, request, lock):
            calls.append(request)
            self.assertEqual(read_json(directory / "request.json"), request)
            raise KeyboardInterrupt

        with patch.object(release_prepare, "prepare", interrupt):
            with self.assertRaises(KeyboardInterrupt):
                self.main("prepare", self.first, tag)
            with self.assertRaises(KeyboardInterrupt):
                self.main("prepare", self.first, tag)
            with self.assertRaisesRegex(ValueError, "full source commit"):
                self.main("prepare", self.first[:10], tag)
            self.git("checkout", "--quiet", "-b", "outside")
            outside = self.commit("outside", "only on branch")
            with self.assertRaisesRegex(ValueError, "origin ancestry"):
                self.main("prepare", outside, self.tag(outside))

        self.assertEqual(len(calls), 2)
        self.assertEqual(*calls)
        self.assertFalse((self.queue.candidates / tag / "ready.json").exists())

    def test_warm_resumes_active_commit_then_coalesces_new_heads(self):
        def interrupt(*args):
            raise KeyboardInterrupt

        with patch.object(release_prepare, "prepare", interrupt), self.assertRaises(KeyboardInterrupt):
            self.main("warm")
        skipped = self.commit("pending", "obsolete")
        later = self.commit("pending", "current")
        builds = []

        def finish(queue, directory, request, lock):
            builds.append(request["commit"])
            write_json(directory / "ready.json", {"candidate": request})
            return {"candidate": request}

        with patch.object(release_prepare, "prepare", finish):
            self.main("warm")
        self.assertEqual(builds, [self.first, later])
        self.assertFalse(any(skipped == read_json(path / "request.json")["commit"]
                             for path in self.queue.candidates.iterdir()))
        self.assertEqual(self.queue.ready_canary(later, time.time())[1]["commit"], later)
        self.assertEqual(self.queue.ready_canary(later, time.time(), self.first)[1]["commit"], self.first)

    def test_signed_version_floor_supersedes_an_older_ready_tag(self):
        _, old = self.ready()
        self.channels.return_value = {"pre": "v0.4.14-pre", "nightly": "v0.4.17-nightly.20261204090000.g0123456"}
        _, selected = self.controller["select"](self.queue, "canary", self.first, None, None)
        self.assertNotEqual(selected["tag"], old["tag"])
        self.assertTrue(selected["tag"].startswith("v0.4.17-canary."))
        self.assertEqual(selected["commit"], self.first)

    def test_background_cools_down_exact_failed_inputs_and_runs_after_a_source_change(self):
        self.first = self.commit("compiler/front.rs", "broken")
        built = []

        def build(queue, directory, request, lock):
            built.append(request["commit"])
            if len(built) == 1:
                release_failure.remember(directory / "failure-gates.json", self.origin, request["commit"],
                                         "build", "stale call", ["compiler/front.rs"])
                raise ValueError("stale call")
            write_json(directory / "ready.json", {"candidate": request})
            return {"candidate": request}

        with patch.object(release_prepare, "prepare", build):
            with self.assertRaisesRegex(ValueError, "stale call"):
                self.main("warm")
            unchanged = self.commit("docs/help.md", "does not affect the action")
            self.main("warm")
            fixed = self.commit("compiler/front.rs", "fixed")
            self.main("warm")
        self.assertEqual(built, [self.first, fixed])
        self.assertIsNone(self.queue.pending_canary(unchanged, time.time(), floor=(0, 0, 0)))

    def test_exact_status_persists_a_failed_attempt_and_keeps_original_request_on_retry(self):
        tag = self.tag(self.first)
        with patch.object(release_prepare, "build_candidate", side_effect=ValueError("build failed")):
            with self.assertRaisesRegex(ValueError, "build failed"):
                self.main("prepare", self.first, tag)
        directory, request = self.queue.get(tag)
        self.assertEqual(read_json(directory / "preparation.json")["result"], "failed")
        self.assertFalse((directory / "ready.json").exists())
        with patch.object(release_prepare, "build_candidate", return_value={"candidate": request}):
            self.main("prepare", self.first, tag)
        self.assertEqual(self.queue.get(tag)[1], request)
        self.assertEqual(read_json(directory / "preparation.json")["result"], "ready")

    def test_interrupted_public_install_resumes_once_with_original_clock(self):
        directory, request = self.ready()
        promote = self.controller["promote"]
        calls = []
        start = time.time() - 3

        def publish(queue, directory, request, ready, key):
            calls.append(request["tag"])

        def install(*args, **kwargs):
            installs.append(kwargs["public"])
            if len(installs) == 1:
                raise RuntimeError("interrupted install")
            return {"x86": {"finished_at": start + 5}, "arm": {"finished_at": start + 10}}

        installs = []
        with patch.object(release_publish, "publish", publish), patch.object(release_publish, "measure_hosts", install):
            with self.assertRaisesRegex(RuntimeError, "interrupted install"):
                promote(self.queue, directory, request, self.root / "key", start)
            with ThreadPoolExecutor(max_workers=2) as pool:
                retries = [pool.submit(promote, self.queue, directory, request, self.root / "key", start + 4)
                           for _ in range(2)]
                for retry in retries:
                    retry.result()
        self.assertEqual(calls, [request["tag"]])
        self.assertEqual(installs, [True, True])
        progress = read_json(directory / "promotion.json")
        self.assertEqual(progress["received_at"], start)
        self.assertEqual(progress["request_to_install_seconds"], 10)

    def cut_pre(self, records, delta_reds=()):
        """Run `cut pre` for v0.4.5-pre at self.first once per sentinel state.json record in `records`, with
        `delta_reds` failing in the nightly delta run; return the pushed tag's commit or each refusal."""
        tag = "v0.4.5-pre"
        self.git("branch", "-f", "release/0.4.5", self.first)
        checkout = self.root / "checkout"
        (checkout / "tools/ci").mkdir(parents=True, exist_ok=True)
        (checkout / "buck-out").mkdir(exist_ok=True)
        (checkout / "tools/ci/known-reds.toml").write_text(PrereleaseRedsTest.BASELINE)
        state = self.root / "sentinel.json"

        def run(where, lock, *args, **kwargs):
            if args[0] == "tools/ci-dispatch":
                self.assertEqual(args[1:], ("release.yml", tag, "--push-tag"))
                self.assertEqual(self.git("-C", where, "rev-parse", "HEAD"), self.first)
                self.git("tag", "-a", tag, "-m", tag, self.first)
            return passing_command(args, self.first, delta_reds=delta_reds)

        def build(queue, directory, request, lock):
            gates = release_prepare.gates(directory, request, checkout, lock)
            release, candidate = directory / "release", directory / "candidate"
            release.mkdir(exist_ok=True)
            candidate.mkdir(exist_ok=True)
            (release / "SHA256SUMS").write_bytes(b"fixture")
            record = dict(tag=tag, commit=self.first, sums_sha256=sha(release / "SHA256SUMS"))
            record["class"] = "pre"
            write_json(candidate / "candidate.json", record)
            return {"candidate": record, "gates": gates}

        outcomes = []
        with patch.object(release_queue, "QUALIFICATION", self.first), \
             patch.object(release_prepare, "SENTINEL", state), \
             patch.object(release_prepare, "run_in", run), patch.object(release_prepare, "build_candidate", build):
            for record in records:
                write_json(state, record)
                try:
                    self.main("pre", tag, "--commit", self.first)
                except ValueError as refusal:
                    outcomes.append(refusal)
                    self.assertEqual(self.git("ls-remote", "--tags", "origin", f"refs/tags/{tag}*"), "")
                else:
                    outcomes.append(self.git("ls-remote", "--tags", "origin", f"refs/tags/{tag}^{{}}").split()[0])
        return outcomes

    def test_a_prerelease_tag_follows_only_a_finished_clean_sentinel_cycle_at_its_commit(self):
        other = "f" * 40
        finished = sentinel_cycle(self.first, ["//:core-listed"])
        refused = {
            "no cycle": ({}, "no finished sentinel test cycle"),
            "a cycle at another commit": ({"tests_finished": sentinel_cycle(other, [])},
                                          f"the latest finished cycle is at {other}"),
            "an unfinished cycle": ({"tests": dict(finished, verdict="running"),
                                     "tests_finished": sentinel_cycle(other, [])}, "has not finished"),
            "a superseded cycle": ({"tests": dict(sentinel_cycle(other, []), verdict="running",
                                                  previous_sha=self.first)}, "was superseded"),
            "the universe selection": ({"tests_finished": dict(finished, selection="universe")},
                                       "requires the primary selection"),
            "an incomplete cycle": ({"tests_finished": dict(finished, complete=False, errors=["chunk 2/2 did not run"])},
                                    "chunk 2/2 did not run"),
            "a red outside known-reds": ({"tests_finished": sentinel_cycle(self.first, ["//:core-unlisted"])},
                                         r"not in tools/ci/known-reds.toml: //:core-unlisted$"),
        }
        records = [record for record, _ in refused.values()]
        records.append({"tests": sentinel_cycle(other, [], verdict="running"), "tests_finished": finished})
        *refusals, pushed = self.cut_pre(records)
        for (case, (_, reason)), refusal in zip(refused.items(), refusals):
            with self.subTest(case):
                self.assertRegex(str(refusal), reason)
        self.assertEqual(pushed, self.first)
        gates = read_json(self.queue.candidates / "v0.4.5-pre" / "ready.json")["gates"]
        self.assertEqual(gates["known_reds"], [
            {"label": "//:core-listed", "ticket": "lane-1/TICKET.md#listed", "owner": "Compiler"}])

    def test_an_unlisted_red_in_the_nightly_delta_blocks_the_tag_after_a_clean_primary_cycle(self):
        (refusal,) = self.cut_pre([{"tests_finished": sentinel_cycle(self.first, [])}],
                                  delta_reds=["//:core-store-s1-llvm-release-b"])
        self.assertRegex(str(refusal), r"not in tools/ci/known-reds.toml: //:core-store-s1-llvm-release-b$")

    def test_pre_rechecks_each_signed_leaf_through_the_tag_decision(self):
        labels = ["//:core-listed", "//:hirsel-zstd-unittest"]
        rows = [receipt(self.first, [label], [], f"{i}/2") for i, label in enumerate(labels, 1)]
        label = labels[1]
        claim = dict(domain=pre_evidence.sentinel_depot.DOMAIN, outcome="Passed", label=label, platform="checked")
        original = {"signed": "original run"}
        rows[1].update(executions={label: "depot"}, leaf_evidence=dict(claims={label: claim}, reused={label: original}, fresh={}))
        cycle = sentinel_cycle(self.first, [], leaf_receipts=rows)
        state = {"tests_finished": cycle}
        depot = pre_evidence.sentinel_depot
        required = {label: claim}
        with patch.object(depot, "may_count", return_value=True) as accepts:
            self.assertEqual(pre_evidence.sentinel_reds(state, self.first, required), [])
            self.assertEqual(pre_evidence.nightly_delta(state, self.first, labels, labels), [])
            with self.assertRaisesRegex(ValueError, "candidate primary selection"):
                pre_evidence.nightly_delta(state, self.first, [*labels, "//:other"], [labels[0], "//:other"])
            self.assertEqual(accepts.call_args.args[:3], (original, "release", claim))
        directory, request = self.ready()
        ready = read_json(directory / "ready.json")
        request["kind"] = ready["candidate"]["class"] = "pre"
        write_json(directory / "candidate/candidate.json", ready["candidate"])
        proof = ready["gates"]
        proof.update(known_reds=[], nightly_delta=[], workspace_laws="passed", selected_tests="passed",
                     leaf_manifest=dict(commit=self.first, primary=labels, universe=labels, cycle=cycle,
                                        primary_claims=required, delta_report={}, delta_jobs="2", delta_claims={}))
        write_json(directory / "ready.json", ready)
        with patch.object(depot, "may_count", return_value=False) as rejects:
            with self.assertRaisesRegex(ValueError, "signed producer"):
                release_prepare.evidence(directory, request)
            self.assertEqual(rejects.call_args.args[:3], (original, "release", claim))
        with patch.object(depot, "may_count", return_value=True):
            self.assertEqual(release_prepare.evidence(directory, request), ready)
            rows[1]["leaf_evidence"]["reused"].clear()
            write_json(directory / "ready.json", ready)
            with self.assertRaisesRegex(ValueError, "cover the passing leaves"):
                release_prepare.evidence(directory, request)
            del proof["leaf_manifest"]
            write_json(directory / "ready.json", ready)
            with self.assertRaisesRegex(ValueError, "missing candidate leaf manifest"):
                release_prepare.evidence(directory, request)

    def test_missing_primary_receipts_and_unwitnessed_delta_cannot_qualify(self):
        cycle = sentinel_cycle(self.first, [])
        del cycle["leaf_receipts"]
        (refusal,) = self.cut_pre([{"tests_finished": cycle}])
        self.assertIn("incomplete per-leaf sentinel receipts", str(refusal))
        label = "//:delta"
        report = receipt(self.first, [label], [])
        report["executions"][label] = "cached"
        del report["leaf_evidence"]
        with self.assertRaisesRegex(ValueError, "missing per-leaf"):
            pre_evidence.delta_reds(report, self.first, [label], [], {})
        report["executions"][label] = "fresh"
        report["leaf_evidence"] = dict(fresh={}, reused={})
        with self.assertRaisesRegex(ValueError, "cover the passing leaves"):
            pre_evidence.delta_reds(report, self.first, [label], [], {})

    def test_changed_inventory_blocks_promotion_before_signing(self):
        directory, request = self.ready()
        (directory / "release/SHA256SUMS").write_bytes(b"changed")
        with patch.object(release_publish, "publish") as signing:
            with self.assertRaisesRegex(ValueError, "inventory changed"):
                self.controller["promote"](self.queue, directory, request, self.root / "key", time.time())
        signing.assert_not_called()

    def test_stranger_failure_blocks_draft_and_promotion(self):
        tag = "v0.4.5-pre"
        request = dict(kind="pre", tag=tag, commit=self.first)
        target = f"{platform.machine()}-unknown-linux-gnu"
        record = dict(tag=tag, commit=self.first, sums_sha256="a" * 64,
                      hosts=[dict(host=target, sha256="b" * 64)])
        ready = {"candidate": record}
        failure = subprocess.CalledProcessError(1, ["stranger-cold-start", tag])
        with patch.object(release_publish, "invoke", side_effect=failure) as invoke, \
             patch.object(release_publish, "github_stage") as draft, \
             patch.object(release_publish, "github_publish") as publish:
            with self.assertRaises(subprocess.CalledProcessError):
                release_publish.stage_assets(self.queue, self.root, request, ready)
            with self.assertRaises(subprocess.CalledProcessError):
                release_publish.publish(self.queue, self.root, request, ready, self.root / "key")
        draft.assert_not_called()
        publish.assert_not_called()
        self.assertEqual(invoke.call_count, 2)
        for call in invoke.call_args_list:
            self.assertEqual(call.args[1:4], (tag, "--candidate", self.root / "candidate"))

    def test_ready_cut_does_not_wait_behind_a_background_build(self):
        directory, request = self.ready()
        start = time.time()
        promote = self.controller["promote"]
        hosts = {"x86": {"finished_at": start + 1}, "arm": {"finished_at": start + 2}}
        with patch.object(release_publish, "publish") as publish, \
             patch.object(release_publish, "measure_hosts", return_value=hosts):
            with ThreadPoolExecutor(max_workers=1) as pool:
                with self.queue.lock("build"):
                    cut = pool.submit(promote, self.queue, directory, request, self.root / "key", start,
                                      prepare_missing=True)
                    cut.result(timeout=5)
        self.assertEqual(publish.call_count, 1)
        self.assertEqual(read_json(directory / "promotion.json")["request_to_install_seconds"], 2)

    def test_host_complete_payload_requires_the_sealed_darwin_receipt(self):
        tag = "v0.4.5-pre"
        self.git("tag", "-a", tag, "-m", tag)
        record = {"tag": tag, "commit": self.first, "class": "pre", "hosts": []}
        request = dict(kind="pre", tag=tag, commit=self.first)
        release = self.root / "release"
        release.mkdir()
        linux = release / "install.sh"
        linux.write_bytes(b"Linux installer")
        (release / "SHA256SUMS").write_text(f"{sha(linux)}  {linux.name}\n")
        record["sums_sha256"] = sha(release / "SHA256SUMS")
        ready = {"candidate": record}
        require_darwin = self.controller["require_darwin"]
        with self.assertRaisesRegex(ValueError, "exact qualified Darwin"):
            require_darwin(self.root, request, ready)

        def prepare(*args):
            assets = Path(args[-1])
            assets.mkdir()
            archive = assets / f"hirsel-{tag}-aarch64-apple-darwin.tar.gz"
            archive.write_bytes(b"Darwin archive")
            sums = assets / "SHA256SUMS-macos"
            sums.write_text(f"{sha(archive)}  {archive.name}\n")
            return json.dumps(dict(tag=tag, commit=self.first, run=8, sums_sha256=sha(sums),
                                   hosts=[dict(host="aarch64-apple-darwin", name=archive.name,
                                               sha256=sha(archive), assets=[])]))

        with patch.object(release_publish, "output", prepare):
            receipt = release_publish.prepare_darwin(self.root, request, 8)
            self.assertEqual(release_publish.prepare_darwin(self.root, request, 8), receipt)
            with self.assertRaisesRegex(ValueError, "another workflow run"):
                release_publish.prepare_darwin(self.root, request, 9)
        require_darwin(self.root, request, ready)
        combined = release_publish.prerelease_payload(self.root, ready)
        self.assertNotEqual(combined["sums_sha256"], record["sums_sha256"])
        self.assertEqual(combined["hosts"], receipt["hosts"])

    def test_github_draft_resumes_after_an_upload_succeeds_before_disconnect(self):
        tag = "v0.4.5-pre"
        self.git("tag", "-a", tag, "-m", tag)
        commits = dict(tag=tag, commit=self.first)
        release = self.root / "release"
        release.mkdir()
        archive = release / f"hirsel-{tag}-x86_64-unknown-linux-gnu.tar.gz"
        archive.write_bytes(b"fixture archive")
        sums = release / "SHA256SUMS"
        sums.write_text(f"{sha(archive)}  {archive.name}\n")
        ready = {"candidate": {"sums_sha256": sha(sums)}}
        metadata = dict(draft=True, prerelease=True, published_at=None, assets=[],
                        body=f"<!-- hirsel-candidate-sha256 {sha(sums)} -->")
        calls = []

        def asset(path):
            return dict(name=path.name, digest="sha256:" + sha(path), state="uploaded", size=path.stat().st_size)

        def gh(tool, command, action, *options):
            self.assertEqual((tool, command), ("gh", "release"))
            calls.append(action)
            if action == "upload":
                self.assertEqual(options[-1], sums)
                metadata["assets"].append(asset(sums))
                raise subprocess.CalledProcessError(1, ["connection lost"])
            self.assertEqual(action, "edit")
            metadata.update(draft=False, published_at="2026-12-04T10:00:00Z")

        metadata["assets"].append(asset(archive))
        with patch.object(release_publish, "github_metadata", return_value=metadata), \
             patch.object(release_publish, "invoke", gh):
            with self.assertRaises(subprocess.CalledProcessError):
                release_publish.github_stage(self.queue, self.root, commits, ready)
            release_publish.github_stage(self.queue, self.root, commits, ready)
            self.assertTrue(metadata["draft"])
            self.assertEqual(calls, ["upload"])
            published = release_publish.github_publish(self.queue, self.root, commits, ready)
            self.assertEqual(release_publish.github_publish(self.queue, self.root, commits, ready), published)
            self.assertEqual(calls, ["upload", "edit"])
            archive.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "changed release asset"):
                release_publish.github_publish(self.queue, self.root, commits, ready)
            self.assertEqual(calls, ["upload", "edit"])


class EvidenceTest(unittest.TestCase):
    def test_candidate_refuses_an_archive_changed_after_host_completion(self):
        checkout = HERE.parents[1]
        with TemporaryDirectory() as raw:
            work = Path(raw)
            release = work / "release"
            release.mkdir()
            name = "hirsel-v1.2.3-canary.20231114221320.g0000000-x86_64-unknown-linux-gnu.tar.gz"
            (release / name).write_bytes(b"changed")

            def invoke(*args):
                return linux_cut.run_at(checkout, *args, stderr=subprocess.PIPE, text=True)

            with self.assertRaises(subprocess.CalledProcessError) as refused:
                linux_cut.qualify(checkout, linux_cut.TARGETS, "v1.2.3-canary.20231114221320.g0000000",
                                  "0" * 40, work, release, rolling=True, invoke=invoke,
                                  asset_digests={name: "a" * 64})
            self.assertIn(f"{name} differs from SHA256SUMS", refused.exception.stderr)
            self.assertFalse((work / "qualified.json").exists())

    def test_streaming_and_system_tar_see_every_fragment_and_reuse_only_identical_inputs(self):
        with TemporaryDirectory() as raw:
            root = Path(raw)
            prefix = root / "prefix"
            (prefix / "bin").mkdir(parents=True)
            (prefix / "bin/ld.lld").write_bytes(b"tool" * 10000)
            (prefix / "bin/ld.lld").chmod(0o755)
            (prefix / "bin/ld").symlink_to("ld.lld")
            (prefix / "hirsel-build.json").write_text("first")
            one, two, three = (root / f"{n}.tar.gz" for n in range(3))
            cache = root / "cache"

            first = pack(prefix, one, cache, "x86")
            again = pack(prefix, two, cache, "x86")
            self.assertGreater(first["compressed_bytes"], 0)
            self.assertEqual(again, {"compressed_bytes": 0, "reused_bytes": first["compressed_bytes"]})
            self.assertEqual(sha(one), sha(two))
            (prefix / "hirsel-build.json").write_text("second")
            next_version = pack(prefix, three, cache, "x86")
            self.assertEqual(again, next_version)
            self.assertNotEqual(sha(one), sha(three))
            with tarfile.open(three, "r|gz") as archive:
                files = {}
                for entry in archive:
                    self.assertNotIn(entry.name, files)
                    files[entry.name] = archive.extractfile(entry).read() if entry.isfile() else entry.linkname
                self.assertEqual(files, {".": "", "./bin": "", "./bin/ld": "ld.lld",
                                         "./bin/ld.lld": b"tool" * 10000, "./hirsel-build.json": b"second"})
            unsealed = root / "unsealed"
            unsealed.mkdir()
            subprocess.run(["tar", "-xzf", three, "-C", unsealed], check=True)
            self.assertEqual((unsealed / "bin/ld").read_bytes(), b"tool" * 10000)
            self.assertEqual((unsealed / "bin/ld.lld").stat().st_mode & 0o777, 0o755)
            self.assertEqual((unsealed / "hirsel-build.json").read_text(), "second")

            (part,) = cache.glob("*.deflate")
            part.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "fragment .* has changed"):
                pack(prefix, three, cache, "x86")

    def test_pack_release_refuses_missing_tampered_or_unverified_docs_sidecar(self):
        pack_release = runpy.run_path(str(HERE / "pack-release"))
        verify = pack_release["verify_docs_sidecar"]
        with TemporaryDirectory() as raw:
            root = Path(raw)
            prefix = root / "prefix"
            docs = prefix / "share/hirsel/docs"
            docs.mkdir(parents=True)
            build = {"hirsel_sha256": "a" * 64}

            # 1. Required signed docs fails when manifest.v1 is omitted.
            with self.assertRaisesRegex(ValueError, "missing signed docs manifest"):
                verify(prefix, build, "v0.4.6-pre", require_signed=True)

            # 2. Missing index.zst fails even when manifest.v1 exists.
            manifest = docs / "manifest.v1"
            manifest.write_bytes(b'{"signed":"manifest"}')
            build["docs_manifest_sha256"] = sha(manifest)
            with self.assertRaisesRegex(ValueError, "missing docs index"):
                verify(prefix, build, "v0.4.6-pre", require_signed=True)

            # 3. Digest mismatch between hirsel-build.json and manifest.v1 fails.
            (docs / "index.zst").write_bytes(b"zstd-index")
            build_bad = dict(build, docs_manifest_sha256="0" * 64)
            with self.assertRaisesRegex(ValueError, "docs_manifest_sha256"):
                verify(prefix, build_bad, "v0.4.6-pre", require_signed=True)

            # 4. Failing cryptographic verifier blocks packing.
            bad_verifier = root / "bad-verifier"
            bad_verifier.write_text("#!/bin/sh\nexit 6\n")
            bad_verifier.chmod(0o755)
            with self.assertRaises(subprocess.CalledProcessError):
                verify(prefix, build, "v0.4.6-pre", require_signed=True, verifier=bad_verifier)

            # 5. Passing verifier receives exact verify-docs arguments and succeeds.
            seen = root / "seen-args.txt"
            ok_verifier = root / "ok-verifier"
            ok_verifier.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$@\" > {seen}\n")
            ok_verifier.chmod(0o755)
            verify(prefix, build, "v0.4.6-pre", require_signed=True, verifier=ok_verifier)
            recorded = seen.read_text().splitlines()
            self.assertEqual(recorded[0], "verify-docs")
            self.assertEqual(recorded[3], "v0.4.6-pre")
            self.assertEqual(recorded[4], build["hirsel_sha256"])
            self.assertEqual(recorded[5], str(manifest))



class PrereleaseRedsTest(unittest.TestCase):
    """A `-pre` gate passes a red only with a known-reds entry and names it in the notes; stable is strict."""
    BASELINE = """[areas]
"//:core-" = "Compiler"
"law:" = "S&R"

[reds."//:core-listed"]
ticket = "lane-1/TICKET.md#listed"
owner = "Compiler"
first_red = "aaaa"

[reds."law:runner@1/runner/listed_law"]
ticket = "lane-2/TICKET.md"
owner = "S&R"
first_red = "bbbb"
"""
    COMMIT = "c" * 40

    def gates(self, tag, reds, laws):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        checkout, directory = root / "checkout", root / "candidate"
        (checkout / "tools/ci").mkdir(parents=True)
        (checkout / "buck-out").mkdir()
        (checkout / "tools/ci/known-reds.toml").write_text(self.BASELINE)
        directory.mkdir()
        write_json(root / "sentinel.json", {"tests_finished": sentinel_cycle(self.COMMIT, reds)})

        def run(where, lock, *args, **kwargs):
            return passing_command(args, self.COMMIT, laws)

        with patch.object(release_prepare, "run_in", run), \
             patch.object(release_prepare, "SENTINEL", root / "sentinel.json"):
            return release_prepare.gates(directory, dict(kind="pre", tag=tag, commit=self.COMMIT), checkout, 0)

    def test_an_unlisted_red_fails_a_prerelease_beside_a_listed_one(self):
        with self.assertRaisesRegex(ValueError, r"not in tools/ci/known-reds.toml: //:core-unlisted$"):
            self.gates("v0.4.5-pre", ["//:core-listed", "//:core-unlisted"], [])

    def test_only_listed_reds_pass_a_prerelease_and_the_notes_name_each(self):
        proof = self.gates("v0.4.5-pre", ["//:core-listed"],
                           ["law:runner@1/runner/listed_law"])
        self.assertEqual(proof["known_reds"], [
            {"label": "//:core-listed", "ticket": "lane-1/TICKET.md#listed", "owner": "Compiler"},
            {"label": "law:runner@1/runner/listed_law", "ticket": "lane-2/TICKET.md", "owner": "S&R"},
        ])
        notes = pre_evidence.release_notes("# v0.4.5-pre\n", proof["known_reds"]).splitlines()
        self.assertIn("| `//:core-listed` | lane-1/TICKET.md#listed | Compiler |", notes)
        self.assertIn("| `law:runner@1/runner/listed_law` | lane-2/TICKET.md | S&R |", notes)

    def test_a_board_that_wrote_no_labels_is_an_unlisted_red(self):
        with self.assertRaisesRegex(ValueError, r"law:board:infra$"):
            self.gates("v0.4.5-pre", [], "not a list")

    def test_a_listed_red_fails_a_stable_release(self):
        with self.assertRaisesRegex(ValueError, r"not in tools/ci/known-reds.toml: //:core-listed$"):
            self.gates("v0.4.5", ["//:core-listed"], [])


if __name__ == "__main__":
    unittest.main()
