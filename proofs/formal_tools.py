"""Pinned external tools for the Store and Fleet model runners.

The tools live outside the repository, under FORMAL_TOOLS (default
~/.local/opt/fleet-formal) and VEIL_DIR (default /tmp/ref-veil). A runner
refuses a tool whose bytes or revision differ from its pin here.
"""

import functools
import hashlib
import json
import os
from pathlib import Path
import subprocess

TOOLS = Path(os.environ.get("FORMAL_TOOLS", Path.home() / ".local" / "opt" / "fleet-formal"))
VEIL_DIR = Path(os.environ.get("VEIL_DIR", "/tmp/ref-veil"))

# tlaplus/tlaplus master 1138302995a41cc5649c0321992e4146d8ff06e2, the nightly build of 2026-11-26.
TLC = ("tla2tools-nightly.jar", "67f9575c3b9ef7a0787b1bded34812862ffe79d711298e5a75b1a77720b19928")
COMMUNITY = ("CommunityModules-deps.jar", "5ca48222f7d137accbbae1e632ccfee14d786a2ad16ee31fe27fc540ee2dd8ba")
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
