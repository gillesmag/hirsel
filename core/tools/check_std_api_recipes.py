#!/usr/bin/env python3
"""Compile std API recipes as external consumers.

The Markdown recipes are examples for application code, not declarations inside std.
This harness therefore places every usage fence in a small consumer package that depends
on std and checks it with --source-std. Declaration fences are not consumer code.
"""

import argparse
import pathlib
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
API = ROOT / "core" / "std" / "api"


def fences(path):
    lines = path.read_text().splitlines()
    found = []
    inside = False
    start = 0
    body = []
    for number, line in enumerate(lines, 1):
        if line.startswith("```"):
            if not inside and line.strip() == "```hirsel":
                inside = True
                start = number + 1
                body = []
            elif inside and line.strip() == "```":
                found.append((start, "\n".join(body)))
                inside = False
            elif inside:
                body.append(line)
        elif inside:
            body.append(line)
    return found


def first_token(source):
    for line in source.splitlines():
        stripped = line.strip()
        if stripped and not stripped.startswith("//"):
            return stripped.split(None, 1)[0]
    return ""


def recipes():
    result = []
    for path in sorted(API.rglob("*.md")):
        recipe_index = 0
        for line, source in fences(path):
            token = first_token(source)
            if token.startswith("pub") or not token:
                continue
            key = f"{path.relative_to(API)}:{recipe_index}"
            result.append((key, line, source))
            recipe_index += 1
    return result


FRAGMENTS = {
    "config.md:0": (
        "fn start(address: String, port: u16, timeout: u64) {}\n"
        "fn report(message: String) {}\n"
        "fn recipe(e: Env, a: Args) {\n",
        "\n}\n",
    ),
    "dir.md:0": (
        "fn visit(e: std.dir.Entry) {}\n"
        "fn report(problem: std.dir.WalkError) {}\n"
        "fn recipe(d: Dir) waits {\n",
        "\n}\n",
    ),
    "file.md:0": (
        "fn recipe(d: Dir, payload: Bytes) -> Result[(), std.file.ReplaceError] waits {\n",
        "\nOk(())\n}\n",
    ),
    "http_client.md:0": (
        "fn recipe(n: Net, c: Clock, tasks: Tasks, token: Secret) -> Result[(), std.http_client.FetchError] waits {\n",
        "\nOk(())\n}\n",
    ),
    "trace.md:0": (
        "fn recipe(c: Clock, err: Stderr, level: telemetry.Level, scope: telemetry.Scope, n: i64) -> Result[(), core.WriteError] waits {\n",
        "\nOk(())\n}\n",
    ),
}


def config_main_body(source):
    opening = source.index("{")
    closing = source.rfind("}")
    return source[opening + 1:closing]


def consumer_module(key, source):
    if key in FRAGMENTS:
        prefix, suffix = FRAGMENTS[key]
        return prefix + source + suffix
    if key == "config.md:1" and source.lstrip().startswith("fn main("):
        # The documented application supplies `run`; the empty stderr write gives this
        # consumer wrapper the waits effect that the documented entry honestly declares.
        return (
            "fn run(port: u16, verbose: bool, tags: List[String], level: telemetry.Level, inputs: List[String]) -> Result[(), String] { Ok(()) }\n"
            "fn recipe(e: Env, a: Args, err: Stderr) -> Result[(), String] waits {\n"
            "    let _ = stderr.write(err, \"\")\n"
            + config_main_body(source)
            + "\n}\n"
        )
    token = first_token(source)
    if token in {"type", "fn", "@test"} or token.startswith("type"):
        return source + "\n"
    raise ValueError(f"std API recipe {key} has no consumer context")


def module_name(index):
    return f"recipe_{index}"


def write_consumer(work, found):
    package = work / "consumer"
    package.mkdir()
    entries = ['("main.hirsel", "main")']
    (package / "main.hirsel").write_text("pub fn main() -> Result[(), u8] { Ok(()) }\n")
    for index, (key, _line, source) in enumerate(found):
        name = module_name(index)
        filename = name + ".hirsel"
        try:
            text = consumer_module(key, source)
        except ValueError as error:
            raise ValueError(f"{error} (fence line {_line})") from None
        (package / filename).write_text(text)
        entries.append(f'("{filename}", "{name}")')
    manifest = ('pkg_v1.Package(name: "local/std_api_recipes", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, '
                'dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))], '
                f'sources: [{", ".join(entries)}])\n')
    (package / "hirsel.hcfg").write_text(manifest)
    return package


def run(command, cwd):
    return subprocess.run(command, cwd=cwd, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)


def compile_recipes(compiler, work, found):
    package = write_consumer(work, found)
    checked = run(
        [compiler, "check", str(package), "--libraries", str(ROOT / "core"), "--source-std"],
        cwd=work,
    )
    if checked.returncode:
        output = checked.stdout + checked.stderr
        raise ValueError("std API consumer recipes do not check:\n" + output.strip())


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", required=True)
    args = parser.parse_args()
    try:
        found = recipes()
        if len(found) < 9:
            raise ValueError(f"expected at least 9 std API usage recipes, found {len(found)}")
        with tempfile.TemporaryDirectory(prefix="hirsel-std_api_recipes-") as temporary:
            work = pathlib.Path(temporary)
            compile_recipes(args.compiler, work, found)
    except (OSError, ValueError) as error:
        sys.stderr.write(str(error) + "\n")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
