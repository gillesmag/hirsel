"""Materialize the pinned external library revisions of the in-tree cohorts.

Each cohort (COHORTS, by name) is a core/programs member whose dependencies are exact Git
bindings (scoped package, major, content root, URL, full commit, member dir). A candidate
compiler must build those revisions (split study, tracking policy 2), so the law board
fetches every cohort with `hirsel fetch --locked`, which refuses a root that the commit's
member does not pack to, then checks out each pinned commit once for the test sources the
package format omits. Git verifies that the checkout is that commit's tree."""

from dataclasses import dataclass
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
try:
    from tools.lib import hcfg
except ModuleNotFoundError:
    sys.path.insert(0, str(ROOT))
    from tools.lib import hcfg

sys.path.insert(0, str(ROOT / "core/tools"))
from pinned_workspace import REALTIME, checkout_revision, fetch_workspace  # noqa: E402

COHORTS = {"realtime": REALTIME}


class PinError(Exception):
    pass


@dataclass(frozen=True)
class Member:
    pinset: str
    alias: str
    package: str
    root: str
    url: str
    rev: str
    dir: str

    @property
    def label(self):
        return f"{self.pinset}/{self.alias}"


def pinned_members(compiler, cohorts=COHORTS):
    """Every exact Git binding of every cohort, in manifest order."""
    found = []
    for pinset, directory in sorted(cohorts.items()):
        package = hcfg.read(directory / "hirsel.hcfg", "pkg_v1.Package", compiler)
        for alias, binding in package["dependencies"]:
            if binding["case"] == "Toolchain":
                continue
            fields = binding["fields"]
            locator = fields["locator"]
            if binding["case"] != "Published" or locator["case"] != "Git":
                raise PinError(f"{pinset}: {alias} is not an exact Git binding")
            git = locator["fields"]
            directory = hcfg.option(git["dir"]) or "."
            if hcfg.option(git["reference"]) is not None:
                raise PinError(f"{pinset}: {alias} needs a commit without a reference")
            found.append(Member(pinset, alias, fields["package"], fields["root"],
                                git["url"], git["rev"], directory))
    return found


def run(command, **options):
    result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            text=True, errors="replace", **options)
    if result.returncode:
        shown = " ".join(str(part) for part in command)
        raise PinError(f"{shown} exited {result.returncode}:\n{result.stdout.strip()}")
    return result.stdout


def materialize(compiler, members, scratch, package_store, env, cohorts=COHORTS):
    """Verify each cohort's roots and check out each pinned commit once.

    Returns each member with its directory in the checkout."""
    for pinset in sorted({member.pinset for member in members}):
        run([compiler, "fetch", cohorts[pinset], "--locked", "--libraries", ROOT / "core",
             "--package-store", package_store], env=env)
    checkouts = {}
    for url, rev in sorted({(member.url, member.rev) for member in members}):
        checkout = scratch / rev
        checkout_revision(checkout, url, rev, env=env)
        fetch_workspace(compiler, checkout, "--package-store", package_store, env=env)
        checkouts[url, rev] = checkout
    return [(member, checkouts[member.url, member.rev] / member.dir) for member in members]
