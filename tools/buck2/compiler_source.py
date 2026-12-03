"""Workspace inputs for compiler identity and bundled sources.

crates/hirsel-build-inputs/src/compiler_source.rs names the compiler's source:
its PINS, its EXTRA directories and its crate closure (path dependencies,
normal and build), each without its SKIPPED directories. The build script
hashes them, so Buck must lay out exactly those files.
"""

from __future__ import annotations

import pathlib
import re
import sys

try:
    from tools.lib import hcfg
except ModuleNotFoundError:
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2]))
    from tools.lib import hcfg

SOURCE = "crates/hirsel-build-inputs/src/compiler_source.rs"
OPERATOR = "core/programs/platform/operator.hirsel"
ARCHIVE_BINDING = "core/programs/store/archive-binding.hirsel"
EDGE_POLICY = "core/programs/runner/edge-policy-schema.hirsel"
PRODUCT = "tools/toolchain-dist/product.hcfg"
TOOLCHAIN_MANIFEST = "core/programs/toolchain-packages.hcfg"


def toolchain_packages(reads, root: pathlib.Path) -> list[str]:
    path = root / TOOLCHAIN_MANIFEST
    reads.bytes(path)
    return hcfg.read(path, "toolchain_v1.Packages")["packages"]


def lists(reads, root: pathlib.Path) -> tuple[list[str], list[str], list[str]]:
    """compiler_source.rs's PINS, EXTRA and SKIPPED string arrays."""
    text = reads.text(root / SOURCE)

    def strings(name: str) -> list[str]:
        body = re.search(rf"const {name}: \[&str; \d+\] = \[(.*?)\];", text, re.S)
        assert body, f"{SOURCE} has no {name}"
        return re.findall(r'"([^"\\\n]+)"', body.group(1))
    return strings("PINS"), strings("EXTRA"), strings("SKIPPED")


def closure(root: pathlib.Path, start: str, nodes: dict, packages: dict, members) -> list[str]:
    """The workspace crates `start` compiles from, as compiler_source::closure
    finds them, as repository paths."""
    seen, pending = set(), [start]
    while pending:
        member = pending.pop()
        if member in seen:
            continue
        seen.add(member)
        pending.extend(dep["pkg"] for dep in nodes[member]["deps"]
                       if dep["pkg"] in members and any(k["kind"] in (None, "build") for k in dep["dep_kinds"]))
    return sorted(str(pathlib.Path(packages[m]["manifest_path"]).parent.relative_to(root)) for m in seen)


def bundle_inputs(reads, root: pathlib.Path):
    """The source inventories the bundled crate reads."""
    reads.bytes(root / PRODUCT)
    directories = set(toolchain_packages(reads, root))
    helpers = hcfg.product(root / PRODUCT)["helpers"]
    directories.update(helper["package"] for helper in helpers.values() if "package" in helper)
    paths = [
        "core/core/**/*.hirsel",
        "core/std/hirsel.hcfg",
        TOOLCHAIN_MANIFEST,
        "core/programs/runner/frame-schema.bin",
        "core/vendor/**",
    ]
    paths.extend(f"core/programs/{name}/hirsel.hcfg" for name in sorted(directories))
    for directory in ("core/std", "core/programs/store", "core/programs/runner"):
        manifest = f"{directory}/hirsel.hcfg"
        reads.bytes(root / manifest)
        sources = hcfg.read(root / manifest, "pkg_v1.Package")["sources"]
        paths.extend(f"{directory}/{file}" for file, _ in sources)
    return paths, ["core/core/tests/**", "core/std/tests/**"], {PRODUCT: "//tools/toolchain-dist:product.hcfg"}


def identity_inputs(reads, root: pathlib.Path, start: str, nodes: dict, packages: dict, members):
    """The source closure, with explicit filegroups at nested Buck boundaries."""
    pins, extra, skipped = lists(reads, root)
    roots = closure(root, start, nodes, packages, members) + extra
    globs = [OPERATOR, EDGE_POLICY, ARCHIVE_BINDING] + [path for path in pins if path != PRODUCT] + [f"{r}/**" for r in roots]
    exclude = [f"{r}/{skip}/**" for r in roots for skip in skipped]
    paths = {
        PRODUCT: "//tools/toolchain-dist:product.hcfg",
    }
    for r in roots:
        for package in reads.glob(root / r, "**/BUCK"):
            directory = str(package.parent.relative_to(root))
            paths[directory] = f"//{directory}:compiler-source"
    return globs, exclude, paths
