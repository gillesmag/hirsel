"""Catalog publication regression, run with HIRSEL_RELEASE_TOOL set to hirsel-release."""
import base64
import hashlib
import json
import os
from pathlib import Path
import runpy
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

    def put(self, key, body, *, previous=None, cache=None):
        current = self.get(key)
        if previous != (current.etag if current else None):
            raise ValueError("concurrent write")
        self.objects[key] = self.object(body)


class CatalogTest(unittest.TestCase):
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

    def test_canary_signer_and_catalog_bind_the_two_smoked_archives(self):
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
                           sums_sha256=sha(sums), hosts=hosts, evidence=dict(notices="passed",
                           aarch64_install_run=hosts[0]["sha256"], x86_64_install_run=hosts[1]["sha256"]))
            receipt["class"] = "canary"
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
            with patch.dict(sign.__globals__, TRUST=work):
                stale = dict(receipt, evidence=dict(receipt["evidence"], aarch64_install_run=hosts[1]["sha256"]))
                catalog.file("qualified.json", SOURCE["encode"](stale))
                with self.assertRaisesRegex(ValueError, "differs from the qualified candidate"):
                    sign(args)
                self.assertFalse(out.exists())
                catalog.file("qualified.json", SOURCE["encode"](receipt))
                sign(args)
            self.assertEqual(catalog.record(tag, out.read_bytes()).fields, receipt)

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
                                   catalog.file("revision.json", SOURCE["encode"](payload)))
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


if __name__ == "__main__":
    unittest.main()
