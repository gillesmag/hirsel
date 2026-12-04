"""Private signing-host storage and Git selection for exact release candidates."""
from contextlib import contextmanager
from datetime import datetime, timezone
import fcntl
import json
import os
from pathlib import Path
import re
import subprocess
from tempfile import NamedTemporaryFile
import time

from release_record import check, rolling_instant, tag_class
from release_version import RELEASE_TAG, MINIMUM_FILE

MAIN = "refs/hirsel-release/main"
COMMIT = re.compile(r"[0-9a-f]{40}")
DAY = 86400
RETENTION = 14 * DAY
CANARY_EVIDENCE = "tools/toolchain-dist/release_record.py"
QUALIFICATION = "0d076981b81692bda6480cac1a8e2d2635899b6b"


def sync_directory(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def sync_files(directory):
    for path in directory.iterdir():
        if path.is_dir():
            sync_files(path)
        else:
            with path.open("rb") as stream:
                os.fsync(stream.fileno())
    sync_directory(directory)


def write_bytes(path, body):
    with NamedTemporaryFile(dir=path.parent, delete=False) as temporary:
        temp = Path(temporary.name)
        try:
            temporary.write(body)
            temporary.flush()
            os.fsync(temporary.fileno())
            temp.replace(path)
            sync_directory(path.parent)
        finally:
            temp.unlink(missing_ok=True)


def write_json(path, value):
    write_bytes(path, (json.dumps(value, sort_keys=True) + "\n").encode())


def read_json(path):
    try:
        return json.loads(path.read_bytes())
    except FileNotFoundError:
        return None


def version_core(tag):
    match = RELEASE_TAG.fullmatch(tag)
    check(match is not None, f"invalid release version {tag}")
    parts = (match[2] or "").split(".")
    check(not any(p.isdigit() and len(p) > 1 and p[0] == "0" for p in parts), f"invalid release version {tag}")
    return tuple(map(int, match[1].split(".")))


def precedence(tag):
    match = RELEASE_TAG.fullmatch(tag)
    core = version_core(tag)
    if not match[2]:
        return core, (1,)
    parts = tuple((0, int(p), "") if p.isdigit() else (1, 0, p) for p in match[2].split("."))
    return core, (0, parts)


class Queue:
    def __init__(self, directory, repository):
        self.directory = directory
        self.repository = repository
        self.candidates = directory / "candidates"
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        check(directory.stat().st_uid == os.getuid() and directory.stat().st_mode & 0o022 == 0,
              "candidate state must be owned by this user and protected from other writers")
        self.candidates.mkdir(mode=0o700, exist_ok=True)
        sync_directory(directory)
        sync_directory(directory.parent)

    @contextmanager
    def lock(self, name):
        with (self.directory / (name + ".lock")).open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            yield lock.fileno()

    def git(self, *args):
        return subprocess.check_output(["git", "-C", self.repository, *args], text=True).strip()

    def fetch(self, kind, tag=None):
        refs = [f"+refs/heads/main:{MAIN}"]
        heads = [MAIN]
        if kind == "pre":
            series = ".".join(map(str, version_core(tag)))
            branch = f"refs/heads/release/{series}"
            if self.git("ls-remote", "--heads", "origin", branch):
                ref = f"refs/hirsel-release/release/{series}"
                refs.append(f"+{branch}:{ref}")
                heads.append(ref)
        self.git("fetch", "--quiet", "--tags", "origin", *refs)
        return tuple(self.git("rev-parse", ref) for ref in heads)

    def ancestor(self, older, newer):
        return subprocess.run(["git", "-C", self.repository, "merge-base", "--is-ancestor", older, newer],
                              stderr=subprocess.DEVNULL).returncode == 0

    def minimum(self, commit):
        return version_core("v" + self.git("show", f"{commit}:{MINIMUM_FILE}"))

    def rolling_tag(self, commit, now):
        check(COMMIT.fullmatch(commit), "expected a full source commit")
        tags = []
        for row in self.git("ls-remote", "--tags", "--refs", "origin", "refs/tags/v*").splitlines():
            tag = row.split("\t", 1)[1].removeprefix("refs/tags/")
            try:
                if tag_class(tag) in ("stable", "pre"):
                    tags.append(precedence(tag))
            except ValueError:
                continue
        check(tags, "no stable or prerelease version found on origin")
        newest, _ = max(tags)
        major, minor, patch = max((newest[0], newest[1], newest[2] + 1), self.minimum(commit))
        stamp = datetime.fromtimestamp(now, timezone.utc).strftime("%Y%m%d%H%M%S")
        return f"v{major}.{minor}.{patch}-canary.{stamp}.g{commit[:7]}"

    def validate(self, kind, commit, tag, heads):
        check(COMMIT.fullmatch(commit), "expected a full source commit")
        check(self.git("cat-file", "-t", commit) == "commit" and any(self.ancestor(commit, head) for head in heads),
              f"{commit} is outside the release's origin ancestry")
        check(version_core(tag) >= self.minimum(commit) and tag_class(tag) == kind,
              f"{tag} does not match the candidate's class and package minimum")
        if kind == "canary":
            check(tag.endswith(".g" + commit[:7]) and rolling_instant(tag) <= int(time.time()),
                  "rolling version must bind this commit and a current or earlier instant")
        else:
            check(self.ancestor(QUALIFICATION, commit), "prerelease source predates revision-bound qualification")
        check(self.git("ls-tree", commit, "--", CANARY_EVIDENCE), "commit predates schema 3 evidence")
        check(not self.git("ls-tree", commit, "--", "crates/hirsel-distribution/src/statements/evidence.rs"),
              "candidate source still embeds qualification claims in signed release records")
        check(self.git("ls-tree", commit, "--", "tools/toolchain-dist/archive_members.py"),
              "commit predates the ready-candidate packager")

    def get(self, tag):
        version_core(tag)
        directory = self.candidates / tag
        request = read_json(directory / "request.json")
        check(request is not None and request["tag"] == tag, f"no exact request for {tag}")
        return directory, request

    def request(self, kind, commit, tag, heads):
        self.validate(kind, commit, tag, heads)
        directory = self.candidates / tag
        directory.mkdir(mode=0o700, exist_ok=True)
        sync_directory(self.candidates)
        identity = dict(kind=kind, commit=commit, tag=tag, commit_at=int(self.git("show", "-s", "--format=%ct", commit)))
        old = read_json(directory / "request.json")
        if old is not None:
            check(all(old[key] == value for key, value in identity.items()), f"{tag} is bound to another candidate")
            return directory, old
        entry = dict(identity, requested_at=time.time())
        write_json(directory / "request.json", entry)
        return directory, entry

    def ready_canary(self, main, now, commit=None):
        by_commit = {}
        for directory in self.candidates.iterdir():
            request = read_json(directory / "request.json")
            if not request or request["kind"] != "canary" or (commit and request["commit"] != commit):
                continue
            if not (directory / "ready.json").is_file() or now >= rolling_instant(request["tag"]) + RETENTION:
                continue
            prior = by_commit.get(request["commit"])
            if prior is None or rolling_instant(request["tag"]) > rolling_instant(prior[1]["tag"]):
                by_commit[request["commit"]] = directory, request
        if by_commit:
            for ancestor in self.git("rev-list", "--topo-order", main).splitlines():
                if ancestor in by_commit:
                    return by_commit[ancestor]
        return None

    def pending_canary(self, commit, now):
        requests = []
        for directory in self.candidates.iterdir():
            request = read_json(directory / "request.json")
            if (request and request["kind"] == "canary" and request["commit"] == commit
                    and now < rolling_instant(request["tag"]) + RETENTION):
                requests.append((directory, request))
        return max(requests, key=lambda match: match[1]["requested_at"], default=None)
