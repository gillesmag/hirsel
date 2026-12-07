"""Build a release record payload from a sealed asset directory.

The candidate that CI qualifies and the record the signing host signs both
come from this producer, so the two differ only in `published_at`. A rolling
candidate already carries the instant its tag binds, so it equals the record.
"""
from datetime import datetime, timezone
import hashlib
import json
import re
import tarfile
from product import (DOCS_MAX_ENTRY_BYTES, DOCS_PREFIX, HOST_INVENTORY, host_inventory, load,
                     verify_docs_sidecar)

HEX = r"[0-9a-f]{64}"
TAG = r"v[0-9]+\.[0-9]+\.[0-9]+(?:-[A-Za-z0-9.-]+)?(?:\+[A-Za-z0-9.-]+)?"
# Every host binds both helpers. The bootstrap installs the launcher.
ROLES = (("worker", "hirsel-install"), ("launcher", "hirsel-launcher"))
# A tagged candidate has no publication time. Signing replaces this value.
CANDIDATE_PUBLISHED_AT = 1
# The builder fixes a rolling tag, and with it the record's publication instant, before building.
ROLLING = r"v[0-9]+\.[0-9]+\.[0-9]+-(canary|nightly)\.([0-9]{14})\.g([0-9a-f]{7})"


def check(ok, message):
    if not ok:
        raise ValueError(message)


def unique(fields):
    result = {}
    for key, value in fields:
        check(key not in result, f"duplicate field {key}")
        result[key] = value
    return result


def decode(data):
    return json.loads(data, object_pairs_hook=unique)


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def checksums(body):
    """Parse a sealed SHA256SUMS inventory into {name: digest}."""
    check(len(body) <= 1 << 20 and body.endswith(b"\n"), "invalid checksum inventory")
    sums = {}
    for line in body.decode("ascii").splitlines():
        match = re.fullmatch(rf"({HEX}) [ *]([A-Za-z0-9.+_-]+)", line)
        check(match and match[2] not in sums, "invalid checksum row")
        sums[match[2]] = match[1]
    return sums


def targets(archive, tag, commit, host):
    files = {}
    docs = {}
    docs_sidecar = {}
    link = f"link/{host}.json"
    product = load()
    pack, = product["host_payload"]["serving-pack"]
    identities = {}
    with tarfile.open(archive, "r|gz") as bundle:
        for entry in bundle:
            name = entry.name.removeprefix("./")
            in_docs = name == DOCS_PREFIX or name.startswith(DOCS_PREFIX + "/")
            if entry.isfile():
                check(name not in files, f"duplicate archive member {name}")
                files[name] = entry.mode
                if in_docs:
                    check(entry.size <= DOCS_MAX_ENTRY_BYTES, f"oversized {name}")
                    docs_sidecar[name] = bundle.extractfile(entry).read()
                elif name in ("hirsel-core-toolchain.json", "hirsel-build.json", HOST_INVENTORY, link):
                    check(entry.size <= 4 << 20, f"oversized {name}")
                    body = bundle.extractfile(entry).read()
                    docs[name] = decode(body)
                    if entry.mode & 0o100:
                        identities[name] = hashlib.sha256(body).digest()
                elif entry.mode & 0o100:
                    with bundle.extractfile(entry) as stream:
                        identities[name] = hashlib.file_digest(stream, "sha256").digest()
            elif in_docs and not entry.isdir():
                raise ValueError(f"{name}: docs sidecar member must be a regular file or directory")
    build = docs["hirsel-build.json"]
    check(build["commit"] == commit and build["patch_sha256"] == hashlib.sha256(b"").hexdigest(),
          "archive was built from a different source")
    check(build.get("version") == tag.removeprefix("v"), "archive stamps a different version")
    runtimes = docs["hirsel-core-toolchain.json"]["runtimes"]
    check(all(row["path"] in files for row in runtimes), "registered runtime absent from archive")
    check(docs["hirsel-core-toolchain.json"]["links"][host] == link, "invalid registered link path")
    check(docs[HOST_INVENTORY] == host_inventory(product, host, files, docs["hirsel-core-toolchain.json"], docs[link]),
          "archive differs from its declared host inventory")
    assembly = docs[HOST_INVENTORY]["roles"]["assembly"]
    check(identities["hirsel"] != identities["bin/ld.lld"]
          and all(identities[pack] != identities[path] for path in assembly if path in identities),
          "invalid or overlapping host assembly payload")
    verify_docs_sidecar(docs_sidecar, build, tag, identities["hirsel"].hex())
    return sorted({row["target"] for row in runtimes})


def hosts(tag, commit, directory, sums, qualified):
    """Host entries for `qualified` ({host: archive digest}) and the asset names they use."""
    entries = []
    used = set()
    for host, digest in qualified.items():
        name = f"hirsel-{tag}-{host}.tar.gz"
        check(sums[name] == digest, f"{host} qualification digest differs from archive")
        archive = directory / name
        assets = []
        used.update([name, f"hirsel-fixtures-{tag}-{host}.tar.gz"])
        for role, prefix in ROLES:
            helper = f"{prefix}-{host}"
            check(helper in sums, f"missing qualified {role} {helper}")
            assets.append(dict(role=role, host=host, name=helper, sha256=sums[helper]))
            used.add(helper)
        entries.append(dict(host=host, name=name, size=archive.stat().st_size, sha256=digest,
                            targets=targets(archive, tag, commit, host), assets=assets))
    return sorted(entries, key=lambda h: h["host"]), used


def prerelease(tag):
    return "-" in tag.split("+")[0]


def tag_class(tag):
    first = tag.split("+")[0].partition("-")[2].split(".")[0]
    if first in ("canary", "nightly"):
        check(re.fullmatch(ROLLING, tag), f"malformed rolling tag {tag}")
        return first
    return "pre" if prerelease(tag) else "stable"


def rolling_instant(tag):
    """The publication instant a rolling tag binds, as seconds since the epoch."""
    match = re.fullmatch(ROLLING, tag)
    check(match, f"{tag} is not a rolling tag")
    return int(datetime.strptime(match[2], "%Y%m%d%H%M%S").replace(tzinfo=timezone.utc).timestamp())


def candidate_published_at(tag):
    return rolling_instant(tag) if tag_class(tag) in ("canary", "nightly") else CANDIDATE_PUBLISHED_AT


def payload(tag, commit, published_at, sums_sha256, host_entries):
    kind = tag_class(tag)
    return dict(schema=3, tag=tag, commit=commit, published_at=published_at, sums_sha256=sums_sha256,
                hosts=host_entries, **{"class": kind})


def encode(record):
    return json.dumps(record, sort_keys=True, separators=(",", ":")).encode()
