"""Stage declared codec workspace members for conformance tests."""
import json
import shutil
import subprocess


def package(compiler, manifest):
    projection = json.loads(subprocess.check_output([compiler, "config", "export", manifest, "--json"]))
    if projection["version"] != 1 or projection["root"] != "pkg_v1.Package":
        raise ValueError(f"{manifest}: expected a version 1 package")
    return projection["value"]


def option(field):
    return field["fields"][0] if field["case"] == "Some" else None


def stage(compiler, vectors, work):
    codec = vectors.parent
    programs = codec.parent
    members = {}
    inherited = {
        "media_bits": 'Toolchain(package: "media_bits", major: 1, authority: [])',
        "media_container": 'Toolchain(package: "media_container", major: 1, authority: [])',
    }
    used = set()

    def collect(directory):
        member = directory.relative_to(programs).as_posix()
        if member in members:
            return
        manifest = package(compiler, directory / "hirsel.hcfg")
        members[member] = manifest
        for alias, binding in manifest["dependencies"]:
            if binding["case"] == "Path":
                collect((directory / binding["fields"]["path"]).resolve())
            elif binding["case"] == "Inherit":
                used.add(alias)

    collect(codec)
    for member, manifest in members.items():
        source = programs / member
        target = work / member
        target.mkdir(parents=True, exist_ok=True)
        files = {"hirsel.hcfg", *dict(manifest["sources"])}
        if tests := option(manifest["tests"]):
            files.update(dict(tests["sources"]))
        for _, foreign in option(manifest["foreign"]) or []:
            fields = foreign["fields"]
            if foreign["case"] == "Native":
                files.update(archive["file"] for archive in fields["archives"])
            else:
                files.add(fields["file"])
        for filename in sorted(files):
            destination = target / filename
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source / filename, destination)

    dependencies = ", ".join(f"({json.dumps(alias)}, {inherited[alias]})" for alias in sorted(used))
    (work / "hirsel.hcfg").write_text(
        f"pkg_v1.Workspace(members: {json.dumps(sorted(members))}, dependencies: Some([{dependencies}]))\n"
    )
    fixtures = work / "fixtures"
    fixtures.mkdir(exist_ok=True)
    target = work / codec.name
    for source in vectors.glob("*.hirsel"):
        shutil.copyfile(source, target / source.name)
    composed = subprocess.check_output([
        compiler, "config", "vector-package", codec / "hirsel.hcfg", vectors / "test.hcfg", fixtures.resolve()
    ])
    (target / "hirsel.hcfg").write_bytes(composed)
    return fixtures
