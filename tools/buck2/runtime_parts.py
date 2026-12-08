#!/usr/bin/env python3
"""Derive a self-contained, debug-stripped runtime archive and its compiler builtins.

Core runtime links always read the stripped archive. The builtins archive holds the archive's
`compiler_builtins` members in archive order: the integer and float helpers a
program library (which links no runtime) needs, the same implementations the
runtime archive gives an executable. Both are deterministic.
"""
import argparse
from pathlib import Path
import re
import struct
import subprocess
import tempfile


def quote_mri(path):
    path = str(path)
    if any(c in path for c in '\n\r"'):
        raise ValueError("archive artifact path cannot be represented in MRI")
    return '"' + path + '"'


def bundle(ar, output, archives, objects, environment):
    # ADDLIB expands thin archives without losing identical member names.
    script = ["CREATE " + quote_mri(output)]
    script.extend("ADDLIB " + quote_mri(path) for path in archives)
    script.extend("ADDMOD " + quote_mri(path) for path in objects)
    script.extend(["SAVE", "END", ""])
    subprocess.run([ar, "-M"], input="\n".join(script), text=True, check=True, env=environment)


def associate_elf_section(path, name, section_type, size, owner_suffixes):
    """Tie an init or fini array to the section that needs it."""
    data = bytearray(path.read_bytes())
    header = struct.Struct("<16sHHIQQQIHHHHHH")
    identity, kind, _, _, _, _, offset, _, _, _, _, stride, count, strings = header.unpack_from(data)
    section = struct.Struct("<IIQQQQIIQQ")
    if identity[:6] != b"\x7fELF\x02\x01" or kind != 1 or stride != section.size:
        raise ValueError(f"{path.name}: expected a little-endian ELF64 object")
    string_start = section.unpack_from(data, offset + strings * stride)[4]
    names = {}
    owners = []
    for index in range(count):
        fields = section.unpack_from(data, offset + index * stride)
        start = string_start + fields[0]
        candidate = bytes(data[start:data.index(0, start)])
        names[candidate] = index
        if fields[2] & 2 and candidate.endswith(owner_suffixes):  # SHF_ALLOC
            owners.append(index)
    if len(owners) != 1:
        raise ValueError(f"{path.name}: expected one section ending in {owner_suffixes}")
    entry = offset + names[name] * stride
    fields = list(section.unpack_from(data, entry))
    if fields[1] != section_type or fields[5] != size or fields[6] != 0:
        raise ValueError(f"{path.name}: unexpected lifecycle section {name!r}")
    fields[2] |= 0x80  # SHF_LINK_ORDER
    fields[6] = owners[0]  # sh_link
    section.pack_into(data, entry, *fields)
    path.write_bytes(data)


# S_MOD_INIT_FUNC_POINTERS, S_MOD_TERM_FUNC_POINTERS,
# S_THREAD_LOCAL_INIT_FUNCTION_POINTERS and S_INIT_FUNC_OFFSETS.
MACHO_INITIALIZERS = {0x09, 0x0a, 0x15, 0x16}


def archive_members(data):
    """Yield (name, bytes) for each member of a GNU or BSD archive."""
    if data[:8] != b"!<arch>\n":
        raise ValueError("not an archive")
    at = 8
    while at < len(data):
        name = data[at:at + 16].rstrip(b" ").decode()
        size = int(data[at + 48:at + 58])
        body = data[at + 60:at + 60 + size]
        if name.startswith("#1/"):
            length = int(name[3:])
            name, body = body[:length].rstrip(b"\0").decode(), body[length:]
        yield name, body
        at += 60 + size + size % 2


def macho_initializers(data):
    """The initializer sections of a 64-bit Mach-O object, as SEGMENT,SECTION."""
    if data[:4] != b"\xcf\xfa\xed\xfe":
        return []
    count, = struct.unpack_from("<I", data, 16)
    found = []
    at = 32
    for _ in range(count):
        command, size = struct.unpack_from("<II", data, at)
        if command == 0x19:  # LC_SEGMENT_64
            sections, = struct.unpack_from("<I", data, at + 64)
            for index in range(sections):
                section = at + 72 + 80 * index
                length, = struct.unpack_from("<Q", data, section + 40)
                flags, = struct.unpack_from("<I", data, section + 64)
                if length and flags & 0xff in MACHO_INITIALIZERS:
                    names = data[section:section + 32]
                    found.append(names[16:].rstrip(b"\0").decode() + "," + names[:16].rstrip(b"\0").decode())
        at += size
    return found


# An archive's role, declared by the Buck rule that builds it. A program
# archive is linked into Hirsel images by the program link kit. A host archive
# is the main of a standalone host tool (the Store retain helper): an ordinary
# executable whose initializers its host linker and loader run, such as
# mimalloc's `override` constructor under hirsel_guard.
ROLES = ("program", "host")


def refuse_macho_initializers(archive):
    # A Hirsel Mach-O image carries no initializers (docs/spec/foreign.md);
    # a program member that brings one fails every Darwin link that keeps it.
    found = [f"{name}: {section}"
             for name, body in archive_members(Path(archive).read_bytes())
             for section in macho_initializers(body)]
    if found:
        raise SystemExit(f"{archive}: Mach-O initializers in program runtime members: {found}")


def gate_aws_lc_lifecycle(tool, archive, environment, scratch):
    # The fat-LTO Rust object refers to AWS-LC even when none of those calls
    # survive GC. LLD follows SHF_LINK_ORDER from live state to its init and
    # fini arrays, so extracting the native members no longer roots them.
    ar = tool("llvm-ar")
    archive = Path(archive).resolve()
    listing = subprocess.check_output([ar, "t", archive], text=True, env=environment)
    members = re.findall(r"^([a-f0-9]{16}-(?:bcm|crypto|cpucap)\.o)$", listing, re.MULTILINE)
    if not any(member.endswith("-bcm.o") for member in members):
        return
    by_name = {member.split("-", 1)[1]: member for member in members}
    if len(members) != 3 or set(by_name) != {"bcm.o", "crypto.o", "cpucap.o"}:
        raise ValueError(f"{archive}: ambiguous AWS-LC lifecycle members")
    bcm, crypto, cpucap = (by_name[name] for name in ("bcm.o", "crypto.o", "cpucap.o"))
    subprocess.run([ar, "x", archive, bcm, crypto, cpucap], check=True, env=environment, cwd=scratch)
    if (scratch / bcm).read_bytes()[:4] != b"\x7fELF":
        return

    # crypto.c initializes the architecture's capability word in cpucap.c.
    # An ELF link-order association stays within one object.
    cpu = "aws-lc-cpu.o"
    subprocess.run([tool("ld.lld"), "-r", "-o", cpu, crypto, cpucap],
                   check=True, env=environment, cwd=scratch)
    associate_elf_section(scratch / cpu, b".init_array", 14, 8,
                          (b"_OPENSSL_ia32cap_P", b"_OPENSSL_armcap_P"))
    # Every public or private RNG request enters rand_bytes_impl before it
    # can establish the thread or global jitter state cleaned up at exit.
    associate_elf_section(scratch / bcm, b".fini_array", 15, 16, (b".text.rand_bytes_impl",))
    subprocess.run([ar, "d", archive, crypto, cpucap], check=True, env=environment)
    subprocess.run([ar, "rcsD", archive, bcm, cpu], check=True, env=environment, cwd=scratch)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--llvm", required=True, help="the pinned LLVM tree")
    parser.add_argument("--archive", required=True)
    parser.add_argument("--stripped", required=True)
    parser.add_argument("--role", required=True, choices=ROLES)
    parser.add_argument("--builtins")
    parser.add_argument("--native-archive", action="append", default=[])
    parser.add_argument("--native-object", action="append", default=[])
    args = parser.parse_args()
    tree = Path(args.llvm).resolve()
    environment = {"LD_LIBRARY_PATH": str(tree / "lib"), "PATH": "/usr/bin:/bin"}
    tool = lambda name: str(tree / "bin" / name)
    for output in filter(None, [args.stripped, args.builtins]):
        Path(output).parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="hirsel-runtime-bundle-") as scratch:
        source = args.archive
        if args.native_archive or args.native_object:
            source = Path(scratch) / "runtime.a"
            bundle(tool("llvm-ar"), source, [args.archive, *args.native_archive],
                   args.native_object, environment)
        # Wasmtime's raw libcalls use #[used] to survive Rust LTO. Once Rust has
        # emitted native objects, the VM's builtin table supplies their live
        # relocations. Remove the ELF retention markers so that programs with
        # no contained modules can discard the VM at the final link.
        subprocess.run([tool("llvm-objcopy"), "--strip-debug", "--wildcard",
                        "--remove-section=.data.rel.ro.*8wasmtime7runtime2vm8libcalls3raw*9I_AM_USED",
                        source, args.stripped],
                       check=True, env=environment)
        if args.role == "program":
            refuse_macho_initializers(args.stripped)
        gate_aws_lc_lifecycle(tool, args.stripped, environment, Path(scratch))
    if args.builtins:
        members = subprocess.check_output([tool("llvm-ar"), "t", args.stripped], text=True, env=environment).split()
        chosen = [m for m in members if m.startswith("compiler_builtins-")]
        if not chosen or len(set(chosen)) != len(chosen):
            raise SystemExit(f"{args.stripped}: {len(chosen)} compiler_builtins members, or duplicate names")
        with tempfile.TemporaryDirectory(prefix="hirsel-runtime-parts-") as scratch:
            subprocess.run([tool("llvm-ar"), "x", f"--output={scratch}", str(Path(args.stripped).resolve()), *chosen], check=True, env=environment)
            subprocess.run([tool("llvm-ar"), "rcsD", str(Path(args.builtins).resolve()), *chosen], check=True, cwd=scratch, env=environment)


if __name__ == "__main__":
    main()
