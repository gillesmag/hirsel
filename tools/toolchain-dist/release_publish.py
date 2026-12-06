"""Publish a prepared exact inventory and time public installer verification."""
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
from tempfile import TemporaryDirectory
import time
from urllib.request import Request, urlopen

import linux_cut
from pre_evidence import release_notes
from release_queue import read_json, sync_directory, sync_files, version_core, write_bytes
from release_record import check, checksums, encode, sha

TOOLS = Path(__file__).resolve().parent
TRUST = TOOLS / "release-trust"
REPOSITORY = "hirsel-lang/hirsel"


def invoke(*args, **kwargs):
    return subprocess.run(args, cwd=TOOLS.parents[1], check=True, **kwargs)


def output(*args):
    return invoke(*args, stdout=subprocess.PIPE, text=True).stdout.strip()


def origin_tag(queue, tag):
    """The commit origin's annotated tag peels to, or None when origin has no such tag."""
    ref = f"refs/tags/{tag}^{{}}"
    rows = queue.git("ls-remote", "--tags", "origin", ref).splitlines()
    if not rows:
        return None
    check(len(rows) == 1 and rows[0].endswith("\t" + ref), f"origin lists tag {tag} ambiguously")
    return rows[0].split("\t", 1)[0]


def tag_on_origin(queue, tag):
    check((commit := origin_tag(queue, tag)) is not None, f"origin lacks annotated tag {tag}")
    return commit


def catalog_env():
    if "AWS_ACCESS_KEY_ID" in os.environ:
        return os.environ.copy()
    path = Path.home() / ".config/hirsel/cloudflare.env"
    values = {}
    for line in path.read_text().splitlines():
        name, sep, value = line.partition("=")
        if sep and not name.startswith("#"):
            values[name.strip().removeprefix("export ")] = value.strip().strip("'\"")
    token = values["CLOUDFLARE_API_TOKEN"]
    account = values["CLOUDFLARE_ACCOUNT_ID"]
    request = Request(f"https://api.cloudflare.com/client/v4/accounts/{account}/tokens/verify",
                      headers={"Authorization": f"Bearer {token}", "User-Agent": "Hirsel-Release/1"})
    with urlopen(request, timeout=60) as response:
        access = json.load(response)["result"]["id"]
    return dict(os.environ, CLOUDFLARE_ACCOUNT_ID=account, AWS_ACCESS_KEY_ID=access,
                AWS_SECRET_ACCESS_KEY=hashlib.sha256(token.encode()).hexdigest())


def rolling_channels(queue, verifier):
    if verifier is None:
        tools = [signer(directory) for directory in queue.candidates.iterdir()]
        verifier = max((path for path in tools if path.is_file()),
                       key=lambda path: path.stat().st_mtime, default=None)
    check(verifier is not None, "pass --verifier or HIRSEL_RELEASE_TOOL to verify the signed rolling version floor")
    return json.loads(output(TOOLS / "catalog", "--tool", verifier.resolve(strict=True), "rolling-channels"))


def github_metadata(tag):
    endpoint = f"repos/{REPOSITORY}/releases"
    pages = json.loads(output("gh", "api", "--paginate", "--slurp", endpoint))
    matches = [row for page in pages for row in page if row["tag_name"] == tag]
    check(len(matches) <= 1, f"multiple GitHub releases for {tag}")
    return next(iter(matches), None)


def github_inventory(metadata, expected):
    check(metadata["prerelease"], "GitHub release is not a prerelease")
    uploaded = set()
    for asset in metadata["assets"]:
        name = asset["name"]
        check(name in expected and name not in uploaded, f"unexpected GitHub release asset {name}")
        check(asset["state"] == "uploaded" and asset["size"] == expected[name][0]
              and asset["digest"] == "sha256:" + expected[name][1],
              f"GitHub asset {name} differs from the sealed candidate")
        uploaded.add(name)
    return uploaded


def prepare_darwin(directory, request, run):
    target = directory / "darwin"
    if receipt := read_json(target / "receipt.json"):
        check(receipt["run"] == run, "Darwin assets are already bound to another workflow run")
        return receipt
    check(not (directory / "github-notes.md").exists(), "stage Darwin before creating the GitHub draft")
    with TemporaryDirectory(prefix="darwin-", dir=directory) as work:
        staging = Path(work) / "darwin"
        staging.mkdir()
        receipt = output(TOOLS / "sign-release", "prepare-macos", "--tag", request["tag"],
                         "--commit", request["commit"], "--run", str(run), "--assets", staging / "assets")
        write_bytes(staging / "receipt.json", receipt.encode())
        sync_files(staging)
        staging.replace(target)
        sync_directory(directory)
    return read_json(target / "receipt.json")


def darwin_inventory(directory, record):
    tree = directory / "darwin"
    if not (proof := read_json(tree / "receipt.json")):
        return None, {}
    check(proof["tag"] == record["tag"] and proof["commit"] == record["commit"],
          "Darwin receipt names another candidate")
    check([host["host"] for host in proof["hosts"]] == ["aarch64-apple-darwin"],
          "Darwin receipt must bind exactly the Apple Silicon host")
    assets = tree / "assets"
    sums = assets / "SHA256SUMS-macos"
    body = sums.read_bytes()
    check(hashlib.sha256(body).hexdigest() == proof["sums_sha256"], "Darwin checksum inventory changed")
    expected = checksums(body) | {sums.name: proof["sums_sha256"]}
    check({path.name for path in assets.iterdir()} == expected.keys(), "Darwin assets differ from their inventory")
    for host in proof["hosts"]:
        for asset in (host, *host["assets"]):
            check(expected[asset["name"]] == asset["sha256"], "Darwin receipt differs from the archive or worker")
    return proof, {name: (assets / name, digest) for name, digest in expected.items()}


def prerelease_payload(directory, ready):
    record = ready["candidate"]
    proof, assets = darwin_inventory(directory, record)
    if proof is None:
        return record
    archive = directory / "release/SHA256SUMS"
    sums = archive.read_bytes() + assets["SHA256SUMS-macos"][0].read_bytes()
    return dict(record, sums_sha256=hashlib.sha256(sums).hexdigest(),
                hosts=sorted([*record["hosts"], *proof["hosts"]], key=lambda row: row["host"]))


def github_stage(queue, directory, request, ready):
    tag, commit = request["tag"], request["commit"]
    check(tag_on_origin(queue, tag) == commit, f"origin tag {tag} points to a different commit")
    release = directory / "release"
    sums_path = release / "SHA256SUMS"
    sums = checksums(sums_path.read_bytes()) | {"SHA256SUMS": ready["candidate"]["sums_sha256"]}
    check({path.name for path in release.iterdir()} == sums.keys(), "release differs from its sealed inventory")
    _, darwin = darwin_inventory(directory, ready["candidate"])
    check(sums.keys().isdisjoint(darwin), "Darwin assets would replace a Linux asset")
    sources = {name: (release / name, digest) for name, digest in sums.items()} | darwin
    expected = {}
    for name, (path, digest) in sources.items():
        check(not path.is_symlink() and path.is_file() and sha(path) == digest, f"changed release asset {name}")
        expected[name] = path.stat().st_size, digest
    marker = f"<!-- hirsel-candidate-sha256 {prerelease_payload(directory, ready)['sums_sha256']} -->"
    metadata = github_metadata(tag)
    if metadata is None:
        notes = queue.git("show", f"{commit}:docs/releases/{tag}.md")
        check(notes.strip(), f"missing release notes for {tag}")
        notes_path = directory / "github-notes.md"
        body = release_notes(notes, ready["gates"]["known_reds"])
        write_bytes(notes_path, (body + "\n\n" + marker + "\n").encode())
        invoke("gh", "release", "create", tag, "--repo", REPOSITORY, "--verify-tag", "--target", commit,
               "--draft", "--prerelease", "--latest=false", "--notes-file", notes_path)
        metadata = github_metadata(tag)
        check(metadata is not None, f"GitHub draft for {tag} is missing")
    if metadata["draft"]:
        check(marker in (metadata["body"] or "").splitlines(), "GitHub draft belongs to another candidate")
        # GitHub can leave a zero-byte starter row after an interrupted transfer.
        for asset in metadata["assets"]:
            if (asset["name"] in expected and asset["state"] == "starter" and asset["size"] == 0
                    and asset["digest"] is None):
                invoke("gh", "api", "--method", "DELETE", f"repos/{REPOSITORY}/releases/assets/{asset['id']}")
        metadata = github_metadata(tag)
        missing = expected.keys() - github_inventory(metadata, expected)
        if missing:
            with ThreadPoolExecutor(max_workers=2) as pool:
                transfers = [pool.submit(invoke, "gh", "release", "upload", tag, "--repo", REPOSITORY,
                                         "--", sources[name][0]) for name in sorted(missing)]
                for transfer in transfers:
                    transfer.result()
        metadata = github_metadata(tag)
    check(github_inventory(metadata, expected) == expected.keys(),
          "GitHub prerelease lacks the exact qualified inventory")
    return metadata, expected


def github_publish(queue, directory, request, ready):
    tag, commit = request["tag"], request["commit"]
    metadata, expected = github_stage(queue, directory, request, ready)
    if metadata["draft"]:
        check(tag_on_origin(queue, tag) == commit, f"origin tag {tag} changed before publication")
        invoke("gh", "release", "edit", tag, "--repo", REPOSITORY, "--draft=false", "--latest=false")
        metadata = github_metadata(tag)
    check(not metadata["draft"] and github_inventory(metadata, expected) == expected.keys(),
          "published GitHub prerelease differs from its qualified inventory")
    check(tag_on_origin(queue, tag) == commit, f"origin tag {tag} changed during publication")
    return int(datetime.fromisoformat(metadata["published_at"]).timestamp())


def signer(directory):
    return directory / linux_cut.TARGETS[0] / "build/hirsel-release"


def catalog(directory, *args):
    invoke(TOOLS / "catalog", "--tool", signer(directory), *args, env=catalog_env())


def stranger_gate(directory, record):
    if version_core(record["tag"]) < (0, 4, 5):
        return
    receipt = directory / "stranger-staged.json"
    target = f"{platform.machine()}-unknown-linux-gnu"
    archive = next((entry for entry in record["hosts"] if entry["host"] == target), None)
    check(archive is not None, f"stranger walkthrough has no staged archive for {target}")
    required = dict(result="pass", mode="staged", tag=record["tag"], commit=record["commit"],
                    sums_sha256=record["sums_sha256"], target=target, archive_sha256=archive["sha256"],
                    registry="https://pkg.hirsel.ai")

    def qualified():
        proof = read_json(receipt)
        return proof and all(proof.get(field) == value for field, value in required.items())

    if not qualified():
        invoke(TOOLS / "stranger-cold-start", record["tag"], "--candidate", directory / "candidate",
               "--release", directory / "release", "--qualifier",
               directory / target / "build/fault-worker", "--receipt", receipt)
        check(qualified(), f"stranger walkthrough did not qualify the sealed inventory: {receipt}")


def stage_assets(queue, directory, request, ready):
    if request["kind"] == "pre":
        stranger_gate(directory, ready["candidate"])
        github_stage(queue, directory, request, ready)
    else:
        catalog(directory, "upload", request["tag"], directory / "release")


def publish(queue, directory, request, ready, key):
    tag = request["tag"]
    if request["kind"] == "pre":
        stranger_gate(directory, ready["candidate"])
    envelope = directory / "record.json"
    expected = ready["candidate"] if request["kind"] == "canary" else prerelease_payload(directory, ready)
    if not envelope.is_file():
        with TemporaryDirectory(prefix="record-", dir=directory) as raw:
            pending = Path(raw) / "record.json"
            if request["kind"] == "canary":
                invoke(TOOLS / "sign-release", "canary", "--evidence", directory, "--tool", signer(directory),
                       "--key", key, "--output", pending)
            else:
                published = github_publish(queue, directory, request, ready)
                fields = dict(expected, published_at=published)
                payload = Path(raw) / "payload.json"
                payload.write_bytes(encode(fields))
                with pending.open("wb") as stream:
                    invoke(signer(directory), "sign-record", TRUST / "root.pub", TRUST / "keys.json",
                           key, tag, payload, stdout=stream)
            write_bytes(envelope, pending.read_bytes())
    # Retry uses the exact verified envelope. Catalog CAS preserves a newer selection.
    verified = json.loads(output(signer(directory), "inspect-record", TRUST / "root.pub", TRUST / "keys.json",
                                 tag, envelope))
    check(dict(verified["record"], published_at=expected["published_at"]) == expected,
          "signed envelope differs from the prepared candidate")
    if request["kind"] == "canary":
        check(verified["record"] == expected, "rolling envelope changed the frozen instant")
        catalog(directory, "publish", tag, envelope, "--upload-from", directory / "release", "--key", key,
                "--source-repo", queue.repository)
    else:
        catalog(directory, "stage", tag, envelope)
        catalog(directory, "promote", tag, "--key", key, "--verify-served-bytes")


def measure_hosts(directory, request, ready, *, public):
    """Run both target installers and return their actual completion times."""
    def install(entry):
        start = time.monotonic()
        target, digest = entry["host"], entry["sha256"]
        if public:
            worker = next(asset for asset in entry["assets"] if asset["role"] == "worker")
            asset = directory / "release" / worker["name"]
            check(sha(asset) == worker["sha256"], f"{target} bootstrap worker differs from the record")
            linux_cut.public_smoke(TOOLS.parents[1], target, request["tag"], digest, asset,
                                   rolling=request["kind"] == "canary")
        else:
            with TemporaryDirectory(prefix="probe-", dir=directory) as raw:
                path = Path(raw)
                (path / target).mkdir()
                (path / target / "fault-worker").hardlink_to(directory / target / "build/fault-worker")
                checkout = TOOLS.parents[1]
                linux_cut.qualify_host(checkout, target, request["tag"], path, directory / "release",
                                       directory / "candidate", digest, invoke)
        return target, dict(finished_at=time.time(), seconds=round(time.monotonic() - start, 3))

    with ThreadPoolExecutor(max_workers=2) as pool:
        return dict(pool.map(install, ready["candidate"]["hosts"]))


def result(request, received_at, hosts):
    finished = max(host["finished_at"] for host in hosts.values())
    return dict(received_at=received_at, installed_at=finished, hosts=hosts,
                request_to_install_seconds=round(finished - received_at, 3),
                commit_to_install_seconds=round(finished - request["commit_at"], 3))
