"""Pinned external tools for the Store, Runner and Fleet model runners.

The tools live outside the repository, under FORMAL_TOOLS (default
~/.local/opt/fleet-formal) and VEIL_DIR (default /tmp/ref-veil). A runner
refuses a tool whose bytes or revision differ from its pin here.

    python3 proofs/formal_tools.py --fetch   download the pinned TLC jars into FORMAL_TOOLS
"""

import functools
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import urllib.request

TOOLS = Path(os.environ.get("FORMAL_TOOLS", Path.home() / ".local" / "opt" / "fleet-formal"))
VEIL_DIR = Path(os.environ.get("VEIL_DIR", "/tmp/ref-veil"))

# tlaplus/tlaplus release v1.8.0 (5073dc59fc5b1e90558b178f034f910a0d1aab2d), its tla2tools.jar asset.
TLC = ("tla2tools-1.8.0.jar", "05d7411488abe0abaa2a9f6c8cbb2a1cfa5003e25775b3b8e4c80999bb32f63e")
# tlaplus/CommunityModules release 202611191749, its CommunityModules-deps.jar asset.
COMMUNITY = ("CommunityModules-deps.jar", "5ca48222f7d137accbbae1e632ccfee14d786a2ad16ee31fe27fc540ee2dd8ba")
SOURCES = {
    TLC: "https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar",
    COMMUNITY: "https://github.com/tlaplus/CommunityModules/releases/download/202611191749/CommunityModules-deps.jar",
}
QUINT = ("0.34.0", "sha512-+lErYsupIixqctj52iu1ddw+0zQ5P9JUff66XjgNvxCVGht+SXT9OFuHVRbW5Wv25jYSe/A+w/lEar+Tu3SJbg==")
VEIL = "b1128cc5e0df337443b268e3c78dd2aaabf2706e"


def pinned_file(name, sha256):
    path = TOOLS / name
    if not path.is_file():
        raise SystemExit(f"Missing {path}; install the pinned {name} (sha256 {sha256})")
    actual = hashlib.sha256(path.read_bytes()).hexdigest()
    if actual != sha256:
        raise SystemExit(f"{path} has sha256 {actual}; the pin is {sha256}")
    return path


def fetch():
    """Download each pinned jar FORMAL_TOOLS lacks from its release and check its bytes."""
    TOOLS.mkdir(parents=True, exist_ok=True)
    for (name, sha256), url in SOURCES.items():
        path = TOOLS / name
        if not path.is_file():
            with urllib.request.urlopen(url, timeout=120) as response:
                data = response.read()
            actual = hashlib.sha256(data).hexdigest()
            if actual != sha256:
                raise SystemExit(f"{url} has sha256 {actual}; the pin is {sha256}")
            partial = path.with_name(name + ".partial")
            partial.write_bytes(data)
            partial.rename(path)
        print(pinned_file(name, sha256))


@functools.cache
def tlc_classpath():
    return f"{pinned_file(*TLC)}:{pinned_file(*COMMUNITY)}"


def quint():
    version, integrity = QUINT
    binary = TOOLS / "node_modules" / ".bin" / "quint"
    lock = TOOLS / "node_modules" / ".package-lock.json"
    if not binary.is_file() or not lock.is_file():
        raise SystemExit(f"Missing quint under {TOOLS}; npm install --prefix {TOOLS} "
                         f"@informalsystems/quint@{version}")
    package = json.loads(lock.read_text())["packages"].get("node_modules/@informalsystems/quint", {})
    if (package.get("version"), package.get("integrity")) != QUINT:
        raise SystemExit(f"quint under {TOOLS} is {package.get('version')} "
                         f"({package.get('integrity')}); the pin is {version} ({integrity})")
    return binary


def veil():
    if not VEIL_DIR.is_dir():
        raise SystemExit(f"Missing Veil checkout at {VEIL_DIR}; clone verse-lab/veil at {VEIL} there or set VEIL_DIR")
    head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=VEIL_DIR, capture_output=True,
                          text=True).stdout.strip()
    if head != VEIL:
        raise SystemExit(f"Veil at {VEIL_DIR} is {head or 'not a git checkout'}; the pin is {VEIL}")
    return VEIL_DIR


if __name__ == "__main__":
    if sys.argv[1:] != ["--fetch"]:
        raise SystemExit("usage: formal_tools.py --fetch")
    fetch()
