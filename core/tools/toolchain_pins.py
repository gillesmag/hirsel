"""Refresh core/vendor from in-tree package pins."""

import argparse
import hashlib
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
try:
    from tools.lib import hcfg
except ModuleNotFoundError:
    sys.path.insert(0, str(ROOT))
    from tools.lib import hcfg

PROGRAMS = ROOT / "core/programs"
VENDOR = ROOT / "core/vendor"
DOC_CANARY = ROOT / "bench/perf-canary/doc"
PINNED_FIXTURES = [ROOT / "crates/hirsel-cli-package/src/registry_publish/laws/verify/hirsel.hcfg"]


class PinError(Exception):
    pass


def run(command, **options):
    result = subprocess.run([str(part) for part in command], stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True, errors="replace", **options)
    if result.returncode:
        raise PinError(f"{' '.join(str(part) for part in command)} exited "
                       f"{result.returncode}:\n{result.stdout.strip()}")
    return result.stdout


def toolchain_manifests(compiler, helpers):
    members = hcfg.read(PROGRAMS / "hirsel.hcfg", "pkg_v1.Workspace", compiler)["members"]
    inventory = hcfg.read(PROGRAMS / "toolchain-packages.hcfg", "toolchain_v1.Packages",
                          compiler)["packages"]
    names = set(members) | set(inventory) | {helper["package"] for helper in helpers.values()
                                             if "package" in helper}
    return [PROGRAMS / name / "hirsel.hcfg" for name in sorted(names)]


def pins(compiler, manifests):
    found = {}
    manifests = [*manifests, DOC_CANARY / "hirsel.hcfg", *PINNED_FIXTURES]
    packages = [(manifest, hcfg.read(manifest, "pkg_v1.Package", compiler)) for manifest in manifests]
    for manifest, package in packages:
        for alias, binding in package["dependencies"]:
            if binding["case"] != "Published":
                continue
            fields = binding["fields"]
            key = (fields["package"], fields["major"])
            known = found.setdefault(key, (fields["root"], manifest))
            if known[0] != fields["root"]:
                raise PinError(f"{manifest}: {alias} pins {fields['root']}, but {known[1]} pins "
                               f"{known[0]} for {key[0]}@{key[1]}; pin one root")
    return {key: root for key, (root, _) in found.items()}


def cohort(directory, pinned):
    directory.mkdir()
    (directory / "pins.hirsel").write_text("// The toolchain's pins: hirsel.hcfg holds them.\n")
    bindings = "".join(
        f'        ("pin{index}", Published(package: "{package}", major: {major}, '
        f'root: "{root}", locator: Store, authority: [])),\n'
        for index, ((package, major), root) in enumerate(sorted(pinned.items())))
    (directory / "hirsel.hcfg").write_text(
        'pkg_v1.Package(\n    name: "local/toolchain_pins",\n    version: "1.0.0",\n'
        '    min_hirsel: "0.6.0",\n'
        '    charge: ChargeV1,\n    sources: [("pins.hirsel", "pins")],\n'
        f"    dependencies: [\n{bindings}    ],\n)\n")


def records(compiler, workspace, staged):
    lock = workspace / "hirsel.lock"
    if not lock.is_file():
        return
    for _, row in hcfg.read(lock, "pkg_v1.Lock", compiler)["packages"]:
        kind = row["kind"]
        if kind["case"] != "Published" or kind["fields"]["source"]["case"] != "Git":
            continue
        git = kind["fields"]["source"]["fields"]
        directory = hcfg.option(git["dir"])
        spelling = f"git:{git['url']}#{git['rev']}" + (f"/{directory}" if directory else "")
        record = staged / "git" / hashlib.sha256(spelling.encode()).hexdigest()
        record.parent.mkdir(exist_ok=True)
        record.write_bytes(bytes.fromhex(kind["fields"]["root"].removeprefix("sha256:")))


def entries(store):
    return {path.relative_to(store).as_posix(): path.read_bytes()
            for path in sorted(store.glob("*/*"))} if store.is_dir() else {}


def drift(written, held):
    fresh, kept = entries(written), entries(held)
    return ([f"holds {name}, which no in-tree pin reaches" for name in sorted(kept.keys() - fresh.keys())]
            + [f"lacks {name}" for name in sorted(fresh.keys() - kept.keys())]
            + [f"holds other content as {name}" for name in sorted(fresh.keys() & kept.keys())
               if fresh[name] != kept[name]])


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--package-store", type=Path)
    parser.add_argument("--check", action="store_true",
                        help="write nothing; fail naming each entry core/vendor would change")
    parser.add_argument("--add", nargs=argparse.REMAINDER, metavar="PACKAGE SOURCE")
    arguments = parser.parse_args(argv)
    if arguments.check and arguments.add:
        raise PinError("--check writes nothing, so it takes no --add")
    compiler = arguments.compiler.resolve()
    with tempfile.TemporaryDirectory(prefix="toolchain-pins-") as scratch:
        scratch = Path(scratch)
        cache = (arguments.package_store or scratch / "cache").resolve()
        store = ["--package-store", cache]
        if arguments.add:
            package, *source = arguments.add
            if not source:
                raise PinError("--add needs PACKAGE and the SOURCE hirsel add binds")
            alone = scratch / "package"
            shutil.copytree(PROGRAMS / package, alone)
            run([compiler, "add", *source, *store], cwd=alone)
            shutil.copyfile(alone / "hirsel.hcfg", PROGRAMS / package / "hirsel.hcfg")
            run([compiler, "lock", PROGRAMS / package, "--libraries", ROOT / "core", *store])
        helpers = hcfg.product(ROOT / "tools/toolchain-dist/product.hcfg", compiler)["helpers"]
        standalone = sorted({PROGRAMS.parent / helper["source_package"] for helper in helpers.values()
                             if "source_package" in helper})
        manifests = toolchain_manifests(compiler, helpers)
        manifests.extend(directory / "hirsel.hcfg" for directory in standalone)
        pinned = pins(compiler, manifests)
        if not pinned and not arguments.check:
            shutil.rmtree(VENDOR, ignore_errors=True)
            return
        workspaces = [(workspace, ["--libraries", ROOT / "core"]) for workspace in (PROGRAMS, DOC_CANARY)]
        workspaces.extend((directory, []) for directory in standalone)
        if not arguments.check:
            for workspace, libraries in workspaces:
                run([compiler, "fetch", workspace, "--locked", *libraries, *store])
        staged = scratch / "vendor" if arguments.check else VENDOR.with_name("vendor.new")
        shutil.rmtree(staged, ignore_errors=True)
        staged.mkdir()
        if pinned:
            work = scratch / "cohort"
            cohort(work, pinned)
            run([compiler, "lock", ".", *store], cwd=work)
            run([compiler, "vendor", ".", "--output", "store", *store], cwd=work)
            for shard in (work / "store").iterdir():
                if len(shard.name) == 2 and shard.is_dir():
                    shutil.copytree(shard, staged / shard.name)
            for workspace, _ in workspaces:
                records(compiler, workspace, staged)
        if arguments.check:
            changes = drift(staged, VENDOR)
            if changes:
                raise PinError("core/vendor is not the store the in-tree pins vendor; run "
                               "core/tools/toolchain_pins.py HIRSEL:\n  " + "\n  ".join(changes))
            return
        shutil.rmtree(VENDOR, ignore_errors=True)
        staged.rename(VENDOR)
    for key, root in sorted(pinned.items()):
        print(f"pinned {key[0]}@{key[1]} {root}")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except PinError as error:
        sys.exit(f"toolchain_pins: {error}")
