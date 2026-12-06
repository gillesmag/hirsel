"""Build the freestanding compute runtime and its pinned LLVM support."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import importlib.util
import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
UNITS = ("float", "sha", "crc", "xxh3", "argon2", "verify", "packet")
BUILTINS = ("multi3", "ashlti3", "lshrti3")
# The runtime's own members. Their non-hidden symbols are the surface; the packet
# member is linked only by a module that names a packet entry.
RUNTIME = ("runtime", "packet_rt")
RUNTIME_SOURCE = HERE / "rt"
SURFACE = RUNTIME_SOURCE / "compute-rt.json"
ABORT_SOURCE = HERE.parents[2] / "crates/hirsel-core-layout/src/show"

RUNTIME_SOURCE_PREFIXES = ("libc/", "compiler-rt/lib/builtins/")
RUNTIME_SOURCE_FILES = frozenset({
    "llvm/LICENSE.TXT",
    "lld/LICENSE.TXT",
    "libc/LICENSE.TXT",
    "compiler-rt/LICENSE.TXT",
})

def fetch(path, url, checksum):
    if not path.exists():
        with tempfile.TemporaryDirectory(dir=path.parent) as staging:
            candidate = Path(staging) / path.name
            with urllib.request.urlopen(url, timeout=120) as response, candidate.open("wb") as output:
                shutil.copyfileobj(response, output)
            verify(candidate, checksum)
            candidate.replace(path)
    else:
        verify(path, checksum)


def verify(path, checksum, size=None):
    if size is not None and path.stat().st_size != size:
        raise SystemExit(f"{path}: byte size differs from the pinned build input")
    with path.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != checksum:
            raise SystemExit(f"{path}: SHA-256 differs from the pinned build input")


def extract_source(archive, extracted):
    """Extract the guest-runtime headers, builtins and licenses."""
    with tarfile.open(archive) as tar:
        for member in tar:
            parts = member.name.split("/", 1)
            relative = parts[1] if len(parts) > 1 else ""
            if relative in RUNTIME_SOURCE_FILES or relative.startswith(RUNTIME_SOURCE_PREFIXES):
                tar.extract(member, extracted, filter="tar")


def build(tree, tools, kit, jobs=1):
    """Write the kit's runtime: `compute-rt.a`, its surface `compute-rt.json`, and
    `compute-c-rt.a`, the C path's archive until that path is deleted (V2 L5)."""
    kit = kit.resolve()
    shutil.copyfile(SURFACE, kit / SURFACE.name)
    build_legacy(tree, tools, kit / "compute-c-rt.a", jobs)
    build_runtime(tree, tools, kit / "compute-rt.a", jobs)


def toolchain_env(tools, output):
    env = {"TMPDIR": str(output.parent)}
    if sys.platform == "linux":
        env["LD_LIBRARY_PATH"] = str(tools.parent / "lib")
    return env


def run_all(commands, env, jobs):
    def run(command):
        args, cwd = command
        subprocess.run(args, check=True, env=env, cwd=cwd)

    with ThreadPoolExecutor(jobs) as pool:
        list(pool.map(run, commands))


def layout_header(surface):
    lines = ["// Generated from compute-rt.json by runtime_archive.py.", "#pragma once"]
    for name, value in surface["layout"].items():
        lines.append(f"#define HIRSEL_{name} {value}ull")
    return "\n".join(lines) + "\n"


def build_runtime(tree, tools, output, jobs=1):
    """V2 R2: each member is bitcode with the W12 features, optimised and lowered
    by `ld.lld -r --lto-O2` into a relocatable object."""
    tools, tree, output = tools.resolve(), tree.resolve(), output.resolve()
    surface = json.loads(SURFACE.read_text())
    features = [f"-m{feature[1:]}" for feature in surface["features"].split(",")]
    flags = [
        "--no-default-config", "--target=wasm32-unknown-unknown", f"-mcpu={surface['cpu']}", *features,
        "-ffreestanding", "-ffp-contract=off", "-O2", "-flto=full", "-c",
    ]
    env = toolchain_env(tools, output)
    with tempfile.TemporaryDirectory(dir=output.parent) as scratch:
        work = Path(scratch)
        include = work / "include"
        include.mkdir()
        (include / "layout.h").write_text(layout_header(surface))
        prefix = [f"-ffile-prefix-map={work}=build", f"-ffile-prefix-map={tree}=llvm"]
        commands, members = [], []
        # The wasm32 target hides every symbol by default; the runtime members
        # show theirs, so the hidden ones are exactly runtime.o's services.
        for name in RUNTIME:
            commands.append(([
                tools / "clang", *flags, *prefix, "-std=c11", "-fvisibility=default", "-Wno-unused-function",
                "-I", include,
                "-I", ".", "-I", ABORT_SOURCE.relative_to(RUNTIME_SOURCE, walk_up=True),
                name + ".c", "-o", work / (name + ".bc"),
            ], RUNTIME_SOURCE))
            members.append(name)
        for name in UNITS:
            commands.append(([
                tools / "clang", "--driver-mode=g++", *flags, *prefix, "-std=c++17", "-fno-exceptions",
                "-fno-rtti", "-I", ".", "-I", tree / "libc", name + ".cpp", "-o", work / (name + ".bc"),
            ], HERE))
            members.append(name)
        for name in BUILTINS:
            commands.append(([
                tools / "clang", *flags, *prefix, name + ".c", "-o", work / (name + ".bc"),
            ], tree / "compiler-rt/lib/builtins"))
            members.append(name)
        run_all(commands, env, jobs)
        run_all([([
            tools / "ld.lld", "-flavor", "wasm", "-r", "--lto-O2", name + ".bc", "-o", name + ".o",
        ], work) for name in members], env, jobs)
        archive = work / output.name
        subprocess.run([tools / "llvm-ar", "rcsD", archive, *(name + ".o" for name in members)],
                       check=True, env=env, cwd=work)
        archive.replace(output)


def build_legacy(tree, tools, output, jobs=1):
    tools, tree, output = tools.resolve(), tree.resolve(), output.resolve()
    flags = [
        "--no-default-config", "--target=wasm32-unknown-unknown", "-mcpu=mvp", "-mbulk-memory",
        "-msign-ext", "-mnontrapping-fptoint", "-ffreestanding", "-ffp-contract=off",
        "-Oz", "-flto=full", "-c",
    ]
    # Clang records the source argument in LTO bitcode. Compile from each
    # source directory so checkout and extraction paths never enter a member.
    env = toolchain_env(tools, output)
    with tempfile.TemporaryDirectory(dir=output.parent) as scratch:
        work = Path(scratch)
        commands = []
        members = []
        for name in UNITS:
            member = work / (name + ".bc")
            commands.append(([
                tools / "clang", "--driver-mode=g++", *flags, "-std=c++17", "-fno-exceptions", "-fno-rtti",
                "-I", ".", "-I", tree / "libc", f"-ffile-prefix-map={tree}=llvm", name + ".cpp", "-o", member,
            ], HERE))
            members.append(member)
        for name in BUILTINS:
            member = work / (name + ".bc")
            commands.append(([
                tools / "clang", *flags, name + ".c",
                "-o", member,
            ], tree / "compiler-rt/lib/builtins"))
            members.append(member)
        run_all(commands, env, jobs)
        archive = work / output.name
        subprocess.run([tools / "llvm-ar", "rcsD", archive, *members], check=True, env=env)
        archive.replace(output)


def archive_members(path):
    """(name, bytes) of each object in an `llvm-ar rcsD` archive."""
    data = path.read_bytes()
    if data[:8] != b"!<arch>\n":
        raise SystemExit(f"{path}: not an archive")
    at, names = 8, b""
    while at < len(data):
        header = data[at:at + 60]
        name, size = header[:16].decode().rstrip(), int(header[48:58])
        body = data[at + 60:at + 60 + size]
        at += 60 + size + (size & 1)
        if name == "/":
            continue
        if name == "//":
            names = body
            continue
        if name.startswith("/"):
            offset = int(name[1:])
            name = names[offset:names.index(b"/\n", offset)].decode()
        yield name.rstrip("/"), body


# Symbols wasm-ld defines for every module.
LINKER_SYMBOLS = frozenset({"__stack_pointer", "__indirect_function_table", "__heap_base"})
# The step account: an entry whose code reaches one of these is not neutral (W8.4).
STEP_ACCOUNT = frozenset({"hirsel_steps_now", "root_steps", "current_steps", "next_account"})


def load_reader():
    spec = importlib.util.spec_from_file_location("wasm_object", HERE / "wasm_object.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def audit(kit):
    """Refuse a runtime archive that differs from its surface (V2 R3, R4)."""
    wasm_object = load_reader()
    surface = json.loads((kit / SURFACE.name).read_text())
    objects = {name: wasm_object.parse(body) for name, body in archive_members(kit / "compute-rt.a")}
    problems = []
    features = {"+" + name for name in surface["features"].replace("+", "").split(",")}
    defined, undefined = {}, set()
    for name, obj in objects.items():
        # LLVM implies bulk-memory-opt from bulk-memory.
        if obj.features - {"+bulk-memory-opt"} != features:
            problems.append(f"{name}: features {sorted(obj.features)}")
        for opcode, signature in obj.indirect_calls():
            problems.append(f"{name}: indirect call (opcode {opcode:#x}) of type {signature}")
        for kind, offset, _ in obj.code_relocations:
            if kind in wasm_object.FUNCTION_INDEX and obj.code[offset - 1] == wasm_object.RETURN_CALL:
                problems.append(f"{name}: tail call at {offset}")
        for symbol in obj.symbols:
            if symbol.local or not symbol.name:
                continue
            if symbol.defined:
                if symbol.name in defined:
                    problems.append(f"{name}: {symbol.name} is also defined in {defined[symbol.name][0]}")
                defined[symbol.name] = (name, symbol)
            else:
                undefined.add(symbol.name)
    functions = {f["name"]: f for f in surface["entries"] + surface["exports"]}
    surface_names = set(functions) | set(surface["data"])
    public = {s.name for member in RUNTIME for s in objects[member + ".o"].symbols
              if s.defined and not s.local and not s.hidden and s.name}
    if public != surface_names:
        problems.append(f"runtime members: symbols outside the surface {sorted(public - surface_names)}, "
                        f"missing {sorted(surface_names - public)}")
    for name, function in functions.items():
        member, symbol = defined.get(name, (None, None))
        if symbol is None or symbol.kind != wasm_object.FUNCTION:
            continue
        signature = (tuple(function["params"]), tuple(function["results"]))
        found = objects[member].signature(symbol.index)
        if found != signature:
            problems.append(f"{name}: signature {found} in {member}, surface {signature}")
    imports = {f["name"] for f in surface["imports"]} | set(surface["imported_data"])
    outside = undefined - set(defined) - LINKER_SYMBOLS
    if outside != imports:
        problems.append(f"undefined symbols {sorted(outside)}, surface imports {sorted(imports)}")
    for entry in surface["entries"]:
        neutral = not reaches_step_account(wasm_object, objects, defined, entry["name"])
        if neutral != entry["neutral"]:
            problems.append(f"{entry['name']}: neutral is {neutral}, surface says {entry['neutral']}")
    if problems:
        raise SystemExit("compute-rt.a:\n  " + "\n  ".join(problems))


def reaches_step_account(wasm_object, objects, defined, entry):
    """Whether code reachable from `entry` names the step account or an import,
    which runs guest code."""
    references = {name: obj.references() for name, obj in objects.items()}
    seen, work = set(), [defined[entry]]
    while work:
        member, symbol = work.pop()
        if (member, symbol.index) in seen:
            continue
        seen.add((member, symbol.index))
        obj = objects[member]
        for index in references[member].get(symbol.index, ()):
            named = obj.symbols[index]
            if named.name.split(".")[0] in STEP_ACCOUNT:
                return True
            if named.kind != wasm_object.FUNCTION:
                continue
            if named.defined:
                work.append((member, named))
            elif named.name in defined:
                work.append(defined[named.name])
            elif named.name not in LINKER_SYMBOLS:
                return True
    return False
