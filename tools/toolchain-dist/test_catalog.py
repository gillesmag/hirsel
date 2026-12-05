"""Catalog publication regression, run with HIRSEL_RELEASE_TOOL set to hirsel-release."""
import base64
from collections import Counter
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
SOURCE = runpy.run_path(str(HERE / "catalog"))
Catalog, Object = SOURCE["Catalog"], SOURCE["Object"]
CHANNELS = SOURCE["CHANNELS"]


class Store:
    def __init__(self, objects):
        self.objects = {key: self.object(body) for key, body in objects.items()}

    def object(self, body):
        return Object(body, hashlib.sha256(body).hexdigest())

    def get(self, key, limit=None):
        return self.objects.get(key)

    def list(self, prefix):
        return [(key, obj.etag) for key, obj in self.objects.items() if key.startswith(prefix)]

    def put(self, key, body, *, previous=None, cache=None, size=None, content_type=None):
        current = self.get(key)
        if previous != (current.etag if current else None):
            raise ValueError("concurrent write")
        if size is not None:
            body = body.read()
            if len(body) != size:
                raise ValueError("wrong upload size")
        self.objects[key] = self.object(body)


class CatalogTest(unittest.TestCase):
    def test_stable_qualification_refuses_an_incomplete_or_failed_run_before_receipt_use(self):
        source = runpy.run_path(str(HERE / "sign-release"))
        evidence = source["evidence"]
        tag, commit = "v1.2.3", "a" * 40
        run = dict(path=source["WORKFLOW"], head_sha=commit, head_branch=tag, event="push",
                   status="completed", conclusion="success", run_attempt=3)
        hosts = dict.fromkeys(source["LINUX"], "b" * 64)
        receipt_calls = []
        jobs = [dict(name=name, head_sha=commit, conclusion="success")
                for name in source["required_jobs"]().values()]

        def receipt(*args):
            receipt_calls.append(args)
            return dict(tag=tag, hosts=hosts, sums_sha256="c" * 64, record={})

        with patch.dict(evidence.__globals__, api=lambda _: run, attempt_jobs=lambda _: jobs, receipt=receipt):
            run["conclusion"] = "failure"
            with self.assertRaisesRegex(ValueError, "completed stable tag run"):
                evidence(tag, commit, 42)
            run["conclusion"] = "success"
            jobs[2]["conclusion"] = "skipped"
            with self.assertRaisesRegex(ValueError, "has not passed"):
                evidence(tag, commit, 42)
            self.assertFalse(receipt_calls)
            jobs[2]["conclusion"] = "success"
            self.assertEqual(evidence(tag, commit, 42), ("c" * 64, hosts, {}))
            self.assertEqual(receipt_calls, [(42, f"qualified-{tag}-attempt-3", source["WORKFLOW"],
                                             f"refs/tags/{tag}", commit)])

    def test_expired_pointer_renews_from_checkpoint_without_overwriting_a_concurrent_snapshot(self):
        fixtures = HERE.parents[1] / "crates/hirsel-distribution/src/statements/fixtures/corpus.json"
        corpus = json.loads(fixtures.read_bytes())
        stable = json.loads(corpus["inputs"]["pointer"])
        snapshot = SOURCE["encode"](dict(stable=stable, pre=None, latest=None))
        store = Store({
            SOURCE["KEYS"]: corpus["inputs"]["keys1"].encode(),
            CHANNELS: snapshot,
            SOURCE["V2"] + "records/" + corpus["digest"] + ".json": corpus["inputs"]["release"].encode(),
        })
        tool = Path(os.environ["HIRSEL_RELEASE_TOOL"]).resolve()
        with TemporaryDirectory() as temporary:
            directory = Path(temporary)
            catalog = Catalog(store, tool, directory, now=300)
            catalog.root = catalog.file("root.pub", base64.b64decode(corpus["root"]))
            catalog.load_keys()
            seed = hashlib.sha256(b"Hirsel v2 public fixture pointer").digest()
            signer = catalog.file("fixture.der", bytes.fromhex("302e020100300506032b657004220420") + seed)
            signer.chmod(0o600)
            previous, channels = catalog.snapshot(CHANNELS)
            current = catalog.current("stable", channels["stable"])
            self.assertEqual(current[0]["sequence"], 8)
            catalog.renew("stable", signer, lifetime=100, retention=0, renew_after=0)
            promoted = store.get(CHANNELS).body
            signed = json.loads(promoted)
            self.assertIsNone(signed["pre"])
            self.assertIsNone(signed["latest"])
            pointer, record = catalog.current("stable", signed["stable"])
            self.assertGreater(pointer["sequence"], 8)
            self.assertEqual((pointer["valid_from"], pointer["expires"], record.digest), (300, 400, corpus["digest"]))
            with self.assertRaisesRegex(ValueError, "concurrent write"):
                catalog.apply({CHANNELS: (previous, channels)})
            self.assertEqual(store.get(CHANNELS).body, promoted)

    def test_canary_publication_checks_each_signed_asset_once_before_selecting_it(self):
        from fixtures.synthetic_releases import write_release
        from release_record import sha

        corpus = json.loads((HERE.parents[1] / "crates/hirsel-distribution/src/statements/fixtures/corpus.json").read_bytes())
        tool = Path(os.environ["HIRSEL_RELEASE_TOOL"]).resolve()
        tag = "v1.2.3-canary.20231114221320.g0000000"
        linux = ("aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu")
        with TemporaryDirectory() as temporary:
            work = Path(temporary)
            release = work / "release"
            write_release(release, tag[1:], linux)
            hosts = []
            for target in linux:
                archive = release / f"hirsel-{tag}-{target}.tar.gz"
                assets = []
                for role, prefix in (("worker", "hirsel-install"), ("launcher", "hirsel-launcher")):
                    asset = release / f"{prefix}-{target}"
                    asset.write_bytes(asset.name.encode())
                    assets.append(dict(role=role, host=target, name=asset.name, sha256=sha(asset)))
                hosts.append(dict(host=target, name=archive.name, size=archive.stat().st_size,
                                  sha256=sha(archive), assets=assets, targets=[target]))
            sums = release / "SHA256SUMS"
            sums.write_text("".join(f"{sha(p)}  {p.name}\n" for p in sorted(release.iterdir()) if p != sums))
            receipt = dict(schema=3, tag=tag, commit="0" * 40, published_at=1700000000,
                           sums_sha256=sha(sums), hosts=hosts)
            receipt["class"] = "canary"
            proof = dict(record=receipt, notices="passed",
                         install_run={entry["host"]: entry["sha256"] for entry in hosts})
            store = Store({SOURCE["KEYS"]: corpus["inputs"]["keys-rolling"].encode()})
            catalog = Catalog(store, tool, work, now=1700000000)
            catalog.root = catalog.file("root.pub", base64.b64decode(corpus["root"]))
            catalog.load_keys()
            seed = hashlib.sha256(b"Hirsel v2 public fixture rolling").digest()
            key = catalog.file("fixture.der", bytes.fromhex("302e020100300506032b657004220420") + seed)
            key.chmod(0o600)
            sign = runpy.run_path(str(HERE / "sign-release"))["canary_mode"]
            out = work / "canary.json"
            args = ["--evidence", str(work), "--tool", str(tool), "--key", str(key), "--output", str(out)]
            main = SOURCE["main"]
            publish = runpy.run_path(str(HERE / "canary"))["publish"]
            asset_paths = {f"assets/{tag}/{path.name}": path for path in release.iterdir()}
            bad_name = f"hirsel-install-{linux[0]}"
            corrupt = f"assets/{tag}/{bad_name}"
            fetched = Counter()
            published = {}
            selectors = ("commit:" + receipt["commit"], "canary")
            pointers = [SOURCE["pointer_path"](selector) for selector in selectors]

            def public(url, *, method="GET"):
                self.assertEqual(method, "GET")
                if url.startswith(SOURCE["DOWNLOAD"]):
                    path = url.removeprefix(SOURCE["DOWNLOAD"])
                    self.assertIn(path, asset_paths)
                    for pointer in pointers:
                        self.assertIsNone(store.get(pointer))
                    fetched[path] += 1
                    body = store.objects[path].body
                    return io.BytesIO(bytes([body[0] ^ 1]) + body[1:] if path == corrupt else body)
                self.assertTrue(url.startswith(SOURCE["LIVE"]))
                return io.BytesIO(store.objects[url.removeprefix(SOURCE["LIVE"])].body)

            def invoke(*arguments):
                with patch.object(sys, "argv", ["catalog", "--tool", str(tool), *map(str, arguments)]):
                    main()

            def run(python, script, *arguments, **kwargs):
                if script.name == "sign-release":
                    mode, *options = arguments
                    self.assertEqual(mode, "canary")
                    sign(list(map(str, options)))
                else:
                    self.assertEqual(script.name, "catalog")
                    tool_flag, verifier, *command = arguments
                    self.assertEqual((tool_flag, verifier), ("--tool", tool))
                    invoke(*command)

            with patch.dict(sign.__globals__, TRUST=work), \
                 patch.dict(main.__globals__, R2=lambda *args: store, public=public, TRUST=work), \
                 patch.object(main.__globals__["time"], "time", return_value=receipt["published_at"]), \
                 patch.dict(os.environ, XDG_CACHE_HOME=str(work / "cache"), XDG_STATE_HOME=str(work / "state")), \
                 patch.dict(publish.__globals__, KEY=key, catalog_env=dict, run=run):
                stale = dict(proof, install_run=dict(proof["install_run"], **{linux[0]: hosts[1]["sha256"]}))
                catalog.file("qualified.json", SOURCE["encode"](stale))
                with self.assertRaisesRegex(ValueError, "install-run receipt differs"):
                    sign(args)
                self.assertFalse(out.exists())
                catalog.file("qualified.json", SOURCE["encode"](proof))
                archive = release / hosts[0]["name"]
                qualified_body = archive.read_bytes()
                archive.write_bytes(qualified_body[:-1])
                with self.assertRaisesRegex(ValueError, "differs from SHA256SUMS"):
                    sign(args)
                archive.write_bytes(qualified_body)
                self.assertFalse(out.exists())

                with self.assertRaisesRegex(ValueError, f"wrong served digest for {bad_name}"):
                    invoke("upload", tag, release)
                self.assertEqual(set(store.objects), {SOURCE["KEYS"], corrupt})
                previous = store.get(corrupt)

                with self.assertRaisesRegex(ValueError, f"wrong digest for {bad_name}"):
                    publish(tag, work, tool, published)
                self.assertIs(store.get(corrupt), previous)
                self.assertEqual(set(store.objects), {SOURCE["KEYS"], *asset_paths})
                self.assertEqual(published, {})
                envelope = work / "record.json"
                with self.assertRaisesRegex(ValueError, f"wrong digest for {bad_name}"):
                    invoke("publish", tag, envelope, "--key", key)

                local = asset_paths[corrupt]
                good_body = local.read_bytes()
                local.write_bytes(bytes([good_body[0] ^ 1]) + good_body[1:])
                fetched.clear()
                with self.assertRaisesRegex(ValueError, f"wrong local digest for {bad_name}"):
                    invoke("publish", tag, envelope, "--key", key, "--upload-from", release)
                self.assertFalse(fetched)
                local.write_bytes(good_body)

                corrupt = None
                publish(tag, work, tool, published)

            self.assertEqual(fetched, Counter({path: 1 for path in asset_paths}))
            self.assertEqual(published, {tag: receipt["published_at"]})
            record = catalog.record(tag, envelope.read_bytes())
            self.assertEqual(record.fields, receipt)
            for selector, path in zip(selectors, pointers):
                pointer, selected = catalog.current(selector, json.loads(store.get(path).body))
                self.assertEqual((pointer["record_sha256"], selected.body), (record.digest, record.body))
            before = {path: store.get(path) for path in pointers}
            later = "v1.2.3-canary.20231114221321.g1111111"
            newer = dict(receipt, tag=later, commit="1" * 40, published_at=receipt["published_at"] + 1,
                         hosts=[dict(host, name=host["name"].replace(tag, later)) for host in hosts])
            wire = catalog.run("sign-record", catalog.root, catalog.keys, key, later,
                               catalog.file("stale-source.json", SOURCE["encode"](newer)))
            stale = catalog.record(later, wire)
            catalog.now += 2
            checked = []

            def ancestry(old, new):
                checked.append((old, new))
                return False

            with self.assertRaisesRegex(ValueError, "older or divergent commit"):
                catalog.publish(stale, key, lifetime=60, retention=120, ancestry=ancestry)
            self.assertEqual(checked, [(receipt["commit"], stale.fields["commit"])])
            self.assertEqual({path: store.get(path) for path in pointers}, before)

            pre_tag = "v2.3.5-pre"
            pre = catalog.record(pre_tag, corpus["inputs"]["pre-release"].encode())
            catalog.write_record(pre)
            pointer_seed = hashlib.sha256(b"Hirsel v2 public fixture pointer").digest()
            pointer_key = catalog.file("tagged.der", bytes.fromhex("302e020100300506032b657004220420") + pointer_seed)
            pointer_key.chmod(0o600)
            pre_pointer = catalog.sign("pre", pre, None, catalog.now + 120, pointer_key)
            store.put(CHANNELS, SOURCE["encode"](dict(stable=None, latest=None, pre=pre_pointer)))
            with self.assertRaisesRegex(ValueError, "must sort above selected prerelease"):
                catalog.publish(stale, key, lifetime=60, retention=120)
            self.assertEqual({path: store.get(path) for path in pointers}, before)

    def test_signed_tag_attachment_preserves_the_original_record_and_hosts(self):
        fixtures = HERE.parents[1] / "crates/hirsel-distribution/src/statements/fixtures/corpus.json"
        corpus = json.loads(fixtures.read_bytes())
        tool = Path(os.environ["HIRSEL_RELEASE_TOOL"]).resolve()
        store = Store({SOURCE["KEYS"]: corpus["inputs"]["keys1"].encode()})
        with TemporaryDirectory() as temporary:
            catalog = Catalog(store, tool, Path(temporary), now=300)
            catalog.root = catalog.file("root.pub", base64.b64decode(corpus["root"]))
            catalog.load_keys()
            original = corpus["expected_record"]
            tag = original["tag"]
            seed = hashlib.sha256(b"Hirsel v2 public fixture record").digest()
            signer = catalog.file("fixture.der", bytes.fromhex("302e020100300506032b657004220420") + seed)
            signer.chmod(0o600)

            def signed(payload):
                wire = catalog.run("sign-record", catalog.root, catalog.keys, signer, tag,
                                   catalog.file("revision.json", SOURCE["encode"](dict(payload, schema=3))))
                return catalog.record(tag, wire)

            baseline = signed(original)
            catalog.write_record(baseline)
            archived, alias = baseline.paths()
            macos = "aarch64-apple-darwin"
            mac = {"host": macos, "name": f"hirsel-{tag}-{macos}.tar.gz", "size": 10,
                   "sha256": "1" * 64, "targets": [macos], "assets": []}
            replaced = dict(original, hosts=[dict(original["hosts"][0], size=123), mac])
            with self.assertRaisesRegex(ValueError, "refusing to replace"):
                catalog.write_record(signed(replaced))
            self.assertEqual(store.get(alias).body, baseline.body)
            with self.assertRaisesRegex(ValueError, "refusing to replace"):
                catalog.write_record(signed(dict(original, sums_sha256="3" * 64)))

            revised = signed(dict(original, sums_sha256="2" * 64, hosts=[*original["hosts"], mac]))
            with self.assertRaisesRegex(ValueError, "changed the Linux checksum inventory"):
                catalog.write_record(revised, linux_sums="3" * 64)
            self.assertEqual(store.get(alias).body, baseline.body)
            catalog.write_record(revised, linux_sums=original["sums_sha256"])
            self.assertEqual(store.get(archived).body, baseline.body)
            self.assertEqual(catalog.tag_record(tag).fields["hosts"], [*original["hosts"], mac])
            self.assertTrue(catalog.newer(revised, baseline))
            with self.assertRaisesRegex(ValueError, "refusing to replace"):
                catalog.write_record(baseline)
            self.assertEqual(store.get(alias).body, revised.body)

    def test_artifact_only_macos_run_binds_attestation_to_the_exact_workflow_ref(self):
        source = runpy.run_path(str(HERE / "sign-release"))
        tag, commit = "v1.2.3-pre", "a" * 40
        run = dict(path=source["MAC_WORKFLOW"], head_sha=commit, head_branch="ci/exact-mac",
                   event="workflow_dispatch", conclusion="success")
        macos_run_ref = source["macos_run_ref"]
        self.assertEqual(macos_run_ref(run, tag, commit), "refs/heads/ci/exact-mac")
        self.assertEqual(macos_run_ref(dict(run, head_branch=tag), tag, commit), f"refs/tags/{tag}")
        with self.assertRaisesRegex(ValueError, "workflow and commit"):
            macos_run_ref(dict(run, head_sha="b" * 40), tag, commit)
        with self.assertRaisesRegex(ValueError, "exact CI ref"):
            macos_run_ref(dict(run, head_branch="other"), tag, commit)


if __name__ == "__main__":
    unittest.main()
