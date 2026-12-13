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
import threading
from tempfile import TemporaryDirectory
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from archive_members import pack
import linux_cut
import release_failure
import release_prepare
import release_publish
import release_queue
from release_queue import CANARY_EVIDENCE, Queue, channel_floor, read_json, write_json
from release_record import sha

HERE = Path(__file__).resolve().parent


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
        self.enterContext(patch.dict(self.controller["main"].__globals__, ROOT=self.origin))
        self.dispatch = self.origin / "tools/ci-dispatch"
        self.dispatch.write_text("#!/bin/sh\nexit 0\n")
        self.dispatch.chmod(0o755)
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
        with patch.object(sys, "argv", ["cut", "--state-dir", str(self.queue.directory), *args]), \
             patch.dict(os.environ, HIRSEL_RELEASE_TMPDIR=str(self.root / "tmp")):
            return self.controller["main"]()

    def tag(self, commit):
        return self.queue.rolling_tag(commit, int(time.time()), channel_floor(self.channels.return_value))

    def ready(self, kind="canary", tag=None):
        tag = tag or self.tag(self.first)
        directory, request = self.queue.request(kind, self.first, tag, (self.first,))
        release = directory / "release"
        release.mkdir()
        sums = release / "SHA256SUMS"
        sums.write_bytes(b"fixture")
        candidate = directory / "candidate"
        candidate.mkdir()
        record = {"tag": tag, "commit": self.first, "class": kind, "sums_sha256": sha(sums)}
        write_json(candidate / "candidate.json", record)
        write_json(directory / "ready.json", {"candidate": record, "gates": {"release_gates": "passed"}})
        return directory, request

    def test_exact_request_survives_interruption_and_rejects_bad_identity(self):
        tag = self.tag(self.first)
        calls = []

        def interrupt(queue, directory, request):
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

        def finish(queue, directory, request):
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

        def build(queue, directory, request):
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

        def publish(queue, directory, request, ready, key, **flags):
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

    def test_promote_dispatches_tap_after_prerelease_publication_only(self):
        _, canary = self.ready()
        tag = "v0.4.5-pre"
        self.git("tag", "-a", tag, "-m", tag, self.first)
        self.dispatch.write_text('#!/bin/sh\nset -eu\n{ cat .channel; printf "%s\\n" "$@"; } >> .tap-refresh\n')
        channel = self.origin / ".channel"
        refresh = self.origin / ".tap-refresh"
        key = self.root / "key"
        key.touch()

        def publish(queue, directory, request, ready, key, *, bootstrap_format_cutover):
            channel.write_text(request["kind"] + "\n")

        with patch.object(release_queue, "QUALIFICATION", self.first), \
             patch.object(release_publish, "publish", publish), \
             patch.object(release_publish, "measure_hosts", side_effect=lambda *a, **k: {
                 "x86": {"finished_at": time.time()}}):
            self.ready("pre", tag)
            self.main("promote", canary["tag"], "--key", str(key))
            self.assertFalse(refresh.exists())
            self.main("promote", tag, "--key", str(key))
            self.main("promote", tag, "--key", str(key))

        self.assertTrue(refresh.is_file(), "prerelease promotion did not dispatch the tap refresh")
        self.assertEqual(refresh.read_text().splitlines(),
                         ["pre", "refresh.yml", "main", "-R", "hirsel-lang/homebrew-tap"])

    def test_a_prerelease_tag_is_pushed_only_after_its_release_gates_pass_at_its_commit(self):
        tag = "v0.4.5-pre"
        self.git("branch", "-f", "release/0.4.5", self.first)
        checkout = self.root / "checkout"
        checkout.mkdir()
        verdicts = iter([1, 0])

        def run(where, *args, **kwargs):
            if args[0] == "tools/ci-dispatch":
                self.assertEqual(args[1:], ("release.yml", tag, "--push-tag"))
                self.assertEqual(self.git("-C", where, "rev-parse", "HEAD"), self.first)
                self.git("tag", "-a", tag, "-m", tag, self.first)
            elif str(args[0]).endswith("release-gates") and next(verdicts):
                raise subprocess.CalledProcessError(1, args)
            return SimpleNamespace(stdout="")

        def build(queue, directory, request):
            gates = release_prepare.gates(directory, request, checkout)
            release, candidate = directory / "release", directory / "candidate"
            release.mkdir(exist_ok=True)
            candidate.mkdir(exist_ok=True)
            (release / "SHA256SUMS").write_bytes(b"fixture")
            record = dict(tag=tag, commit=self.first, sums_sha256=sha(release / "SHA256SUMS"))
            record["class"] = "pre"
            write_json(candidate / "candidate.json", record)
            return {"candidate": record, "gates": gates}

        with patch.object(release_queue, "QUALIFICATION", self.first), \
             patch.object(release_prepare, "run_in", run), patch.object(release_prepare, "build_candidate", build):
            with self.assertRaises(subprocess.CalledProcessError):
                self.main("pre", tag, "--commit", self.first)
            self.assertEqual(self.git("ls-remote", "--tags", "origin", f"refs/tags/{tag}*"), "")
            self.main("pre", tag, "--commit", self.first)
        self.assertEqual(self.git("ls-remote", "--tags", "origin", f"refs/tags/{tag}^{{}}").split()[0], self.first)

    def test_a_builder_daemon_outliving_the_build_lock_does_not_hold_it(self):
        # buck2 started under the build lock leaves its daemon running after the block.
        tag = "v0.4.5-pre"
        checkout, pidfile = self.root / "checkout", self.root / "daemon.pid"
        dispatch = checkout / "tools/ci-dispatch"
        dispatch.parent.mkdir(parents=True)
        dispatch.write_text(f"#!/bin/sh\n"
                            f"git -C '{self.origin}' -c user.name=Fixture -c user.email=fixture@example.invalid "
                            f"tag -a \"$2\" -m \"$2\" {self.first}\n"
                            f"sleep 60 </dev/null >/dev/null 2>&1 &\n"
                            f"echo $! > '{pidfile}'\n")
        dispatch.chmod(0o755)

        def stop_daemon():
            pid = pidfile.read_text().strip()
            if subprocess.run(["ps", "-o", "comm=", "-p", pid], capture_output=True, text=True).stdout.strip() == "sleep":
                os.kill(int(pid), 15)
        self.addCleanup(stop_daemon)

        directory = self.root / "candidate-dir"
        (directory / "release").mkdir(parents=True)
        (directory / "candidate").mkdir()
        (directory / "release/SHA256SUMS").write_bytes(b"fixture")
        request = dict(kind="pre", tag=tag, commit=self.first)
        record = dict(request, sums_sha256=sha(directory / "release/SHA256SUMS"))
        del record["kind"]
        record["class"] = "pre"
        write_json(directory / "candidate/candidate.json", record)
        write_json(directory / "ready.json", {"candidate": record, "gates": {"release_gates": "passed"}})
        with patch.object(release_prepare, "checkout_at", return_value=checkout):
            self.controller["push_tag"](self.queue, directory, request)

        def relock():
            with self.queue.lock("build"):
                pass
        later = threading.Thread(target=relock, daemon=True)
        later.start()
        later.join(timeout=5)
        self.assertFalse(later.is_alive(), "the builder daemon still holds build.lock")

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

    def test_format_cutover_flag_defers_only_the_stranger_gate(self):
        tag = "v0.4.5-pre"
        self.git("tag", "-a", tag, "-m", tag)
        directory = self.root / "candidate-dir"
        (directory / "release").mkdir(parents=True)
        (directory / "candidate").mkdir()
        (directory / "release/SHA256SUMS").write_bytes(b"fixture")
        request = dict(kind="pre", tag=tag, commit=self.first, commit_at=0)
        record = dict(tag=tag, commit=self.first, sums_sha256=sha(directory / "release/SHA256SUMS"),
                      published_at=1, hosts=[])
        record["class"] = "pre"
        write_json(directory / "candidate/candidate.json", record)
        write_json(directory / "ready.json", {"candidate": record, "gates": {"release_gates": "passed"}})
        catalog, smokes = [], []

        def sign(*args, stdout=None, **kwargs):
            stdout.write(b"envelope")

        def smoke(*args, public):
            smokes.append(public)
            return {"x86": {"finished_at": time.time()}}

        refused = subprocess.CalledProcessError(1, ["stranger-cold-start", tag])
        with patch.object(self.queue, "validate"), \
             patch.object(release_publish, "stranger_gate", side_effect=refused) as gate, \
             patch.object(release_publish, "github_publish", return_value=1) as github, \
             patch.object(release_publish, "invoke", sign), \
             patch.object(release_publish, "output", return_value=json.dumps({"record": record})), \
             patch.object(release_publish, "catalog", lambda directory, *args: catalog.append(args[0])), \
             patch.object(release_publish, "measure_hosts", smoke):
            promote = self.controller["promote"]
            with self.assertRaises(subprocess.CalledProcessError):
                promote(self.queue, directory, request, self.root / "key", time.time())
            self.assertEqual((gate.call_count, github.call_count, catalog, smokes), (1, 0, [], []))
            promote(self.queue, directory, request, self.root / "key", time.time(), bootstrap_format_cutover=True)
        self.assertEqual((gate.call_count, github.call_count, catalog, smokes), (1, 1, ["stage", "promote"], [True]))
        self.assertEqual(read_json(directory / "promotion.json")["stranger_gate"],
                         "deferred: --bootstrap-format-cutover")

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

    def test_github_stage_uploads_when_new_draft_is_absent_from_release_list(self):
        tag = "v0.4.5-pre"
        notes = f"docs/releases/{tag}.md"
        commit = self.commit(notes, "Release notes\n")
        self.git("tag", "-a", tag, "-m", tag)
        release = self.root / "release"
        release.mkdir()
        archive = release / f"hirsel-{tag}-x86_64-unknown-linux-gnu.tar.gz"
        archive.write_bytes(b"fixture archive")
        sums = release / "SHA256SUMS"
        sums.write_text(f"{sha(archive)}  {archive.name}\n")
        ready = {"candidate": {"sums_sha256": sha(sums)}}
        marker = f"<!-- hirsel-candidate-sha256 {sha(sums)} -->"
        metadata = dict(id=19, tag_name=tag, draft=True, prerelease=True, assets=[],
                        html_url="https://github.com/hirsel-lang/hirsel/releases/tag/untagged-fixture",
                        body=f"Release notes\n\n{marker}\n")
        releases = "repos/hirsel-lang/hirsel/releases"
        calls = []

        def gh(tool, command, *args, **kwargs):
            self.assertEqual((tool, command), ("gh", "api"))
            calls.append((tool, command, *args))
            if args == ("--paginate", "--slurp", releases):
                body = [[]]
            elif args[:3] == ("--method", "POST", releases):
                self.assertIn(f"target_commitish={commit}", args)
                self.assertIn(f"tag_name={tag}", args)
                self.assertIn("draft=true", args)
                self.assertIn("prerelease=true", args)
                self.assertIn("make_latest=false", args)
                self.assertIn(f"body=@{self.root / 'github-notes.md'}", args)
                self.assertEqual((self.root / "github-notes.md").read_text(), metadata["body"])
                body = metadata
            elif args == (f"{releases}/19",):
                body = metadata
            else:
                self.assertIn("https://uploads.github.com/repos/hirsel-lang/hirsel/releases/19/assets", args)
                path = args[args.index("--input") + 1]
                self.assertIn(path, (archive, sums))
                self.assertIn(f"name={path.name}", args)
                metadata["assets"].append(dict(name=path.name, state="uploaded", size=path.stat().st_size,
                                               digest="sha256:" + sha(path)))
                body = {}
            return SimpleNamespace(stdout=json.dumps(body))

        with patch.object(release_publish, "invoke", gh):
            staged, inventory = release_publish.github_stage(self.queue, self.root, dict(tag=tag, commit=commit), ready)
        self.assertTrue(staged["draft"])
        self.assertEqual(inventory, {path.name: (path.stat().st_size, sha(path)) for path in (archive, sums)})
        self.assertEqual(calls.count(("gh", "api", "--paginate", "--slurp", releases)), 1)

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
        metadata = dict(id=19, draft=True, prerelease=True, published_at=None, assets=[],
                        body=f"<!-- hirsel-candidate-sha256 {sha(sums)} -->")
        calls = []

        def asset(path):
            return dict(name=path.name, digest="sha256:" + sha(path), state="uploaded", size=path.stat().st_size)

        def gh(tool, command, method, action, endpoint, *options, **kwargs):
            self.assertEqual((tool, command, method), ("gh", "api", "--method"))
            if action == "POST":
                calls.append("upload")
                self.assertEqual(endpoint, "https://uploads.github.com/repos/hirsel-lang/hirsel/releases/19/assets")
                self.assertEqual(options[-1], sums)
                metadata["assets"].append(asset(sums))
                raise subprocess.CalledProcessError(1, ["connection lost"])
            self.assertEqual(action, "PATCH")
            self.assertEqual(endpoint, "repos/hirsel-lang/hirsel/releases/19")
            self.assertEqual(options, ("-F", "draft=false", "-f", "make_latest=false"))
            calls.append("edit")
            metadata.update(draft=False, published_at="2026-12-04T10:00:00Z")
            return SimpleNamespace(stdout=json.dumps(metadata))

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

            with self.assertRaisesRegex(ValueError, "missing signed docs manifest"):
                verify(prefix, build, "v0.4.6-pre", require_signed=True)

            manifest = docs / "manifest.v1"
            manifest.write_bytes(b'{"signed":"manifest"}')
            build["docs_manifest_sha256"] = sha(manifest)
            with self.assertRaisesRegex(ValueError, "missing docs index"):
                verify(prefix, build, "v0.4.6-pre", require_signed=True)

            (docs / "index.zst").write_bytes(b"zstd-index")
            build_bad = dict(build, docs_manifest_sha256="0" * 64)
            with self.assertRaisesRegex(ValueError, "docs_manifest_sha256"):
                verify(prefix, build_bad, "v0.4.6-pre", require_signed=True)

            bad_verifier = root / "bad-verifier"
            bad_verifier.write_text("#!/bin/sh\nexit 6\n")
            bad_verifier.chmod(0o755)
            with self.assertRaises(subprocess.CalledProcessError):
                verify(prefix, build, "v0.4.6-pre", require_signed=True, verifier=bad_verifier)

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


if __name__ == "__main__":
    unittest.main()
