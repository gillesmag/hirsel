#!/usr/bin/env python3
"""Native C11 header, discriminant and refusing-allocator (M3) laws."""
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]

EXPECTED_EXPORTS_V2 = [
    "hirsel_embed_v2_start",
    "hirsel_embed_v2_stop",
    "hirsel_embed_v2_dial",
    "hirsel_embed_v2_hangup",
    "hirsel_embed_v2_send",
    "hirsel_embed_v2_recv",
    "hirsel_embed_v2_wait",
    "hirsel_embed_v2_manifest",
]


def extract_header_v2() -> str:
    src = (ROOT / "crates/hirsel-core-ids/src/embed.rs").read_text()
    m = re.search(r'pub const HEADER_V2: &str = r#"([\s\S]*?)"#;', src)
    if not m:
        raise AssertionError("HEADER_V2 not found in crates/hirsel-core-ids/src/embed.rs")
    return m.group(1)


def c_discriminant_names(header: str) -> list[str]:
    header = re.sub(r"/\*.*?\*/|//[^\n]*", "", header, flags=re.S)
    enums = {
        name: body
        for body, name in re.findall(r"typedef\s+enum\s*\{([^}]*)\}\s*(\w+)\s*;", header)
    }
    names = []
    for enum in ("hirsel_status", "hirsel_end_code"):
        names.extend(re.findall(r"(?:^|,)\s*([A-Za-z_]\w*)\s*(?==|,|$)", enums[enum]))
    macros = re.findall(r"^\s*#\s*define[ \t]+(HIRSEL_\w+)", header, flags=re.M)
    names.extend(name for name in macros if name not in {"HIRSEL_EMBED_ABI", "HIRSEL_EMBED_H"})
    return names


class EmbedAbiLaws(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.archive = Path(os.environ["HIRSEL_EMBED_ABI_FIXTURE"]).resolve()
        cls.cc = Path(os.environ["LLVM_SYS_231_PREFIX"]) / "bin/clang"
        cls.scratch = tempfile.TemporaryDirectory(prefix="hirsel-embed-abi-laws-")
        cls.dir = Path(cls.scratch.name)
        cls.header_path = cls.dir / "hirsel_embed.h"
        cls.header_path.write_text(extract_header_v2())

    @classmethod
    def tearDownClass(cls):
        cls.scratch.cleanup()

    def _link_flags(self):
        return ["-lgcc_s", "-lpthread", "-ldl", "-lm", "-lrt", "-lutil"]

    def _compile_strict_c11(self, source: Path) -> Path:
        binary = source.with_suffix("")
        subprocess.run(
            [
                str(self.cc),
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-pedantic",
                f"-I{self.dir}",
                str(source),
                str(self.archive),
                *self._link_flags(),
                "-o",
                str(binary),
            ],
            check=True,
        )
        return binary

    def test_status_and_end_discriminants_match_compiled_rust(self):
        self.maxDiff = None
        c_names = c_discriminant_names(self.header_path.read_text())
        self.assertEqual(len(c_names), len(set(c_names)), "duplicate C code names")
        # Check declarations independently of the compiled fixture's list.
        abi_rs = (ROOT / "crates/hirsel-core-rt/src/embed/abi.rs").read_text()
        rust_names = re.findall(r"^\s*pub\s+const\s+(HIRSEL_\w+)\s*:", abi_rs, flags=re.M)

        probe = self.dir / "discriminants.c"
        print_c_codes = "".join(
            f'    printf("C {name} %" PRId64 "\\n", (int64_t){name});\n' for name in c_names
        )
        probe.write_text(
            '#include "hirsel_embed.h"\n'
            '#include <inttypes.h>\n'
            '#include <stdio.h>\n'
            'extern void embed_abi_fixture_discriminants(void (*visit)(hirsel_bytes, int64_t));\n'
            'static void print_rust_code(hirsel_bytes name, int64_t value) {\n'
            '    printf("Rust %.*s %" PRId64 "\\n", (int)name.len, (const char *)name.ptr, value);\n'
            '}\n'
            'int main(void) {\n'
            + print_c_codes
            + '    embed_abi_fixture_discriminants(print_rust_code);\n'
            '    return ferror(stdout) != 0;\n'
            '}\n'
        )
        binary = self._compile_strict_c11(probe)
        output = subprocess.check_output([str(binary)], text=True)
        rows = {"C": [], "Rust": []}
        for line in output.splitlines():
            side, name, value = line.split()
            rows[side].append((name, int(value)))
        self.assertCountEqual([name for name, _ in rows["Rust"]], rust_names, "Rust fixture inventory")
        self.assertCountEqual(c_names, rust_names, "C and Rust code inventories")
        self.assertDictEqual(dict(rows["C"]), dict(rows["Rust"]), "C and Rust discriminants")

    def test_header_v2_strict_c11_and_exact_eight_exports(self):
        header_text = self.header_path.read_text()
        found = re.findall(r"\b(hirsel_embed_v2_[a-z_]+)\s*\(", header_text)
        self.assertEqual(found, EXPECTED_EXPORTS_V2)

        # Strict C11 compile check exercising every struct and all eight symbols.
        check_c = self.dir / "strict_c11.c"
        check_c.write_text(
            '#include "hirsel_embed.h"\n'
            "#include <stdio.h>\n"
            "extern hirsel_bytes embed_abi_fixture_header(void);\n"
            "int main(void) {\n"
            "  volatile uint32_t v = HIRSEL_EMBED_ABI;\n"
            "  (void)v;\n"
            "  (void)&hirsel_embed_v2_start;\n"
            "  (void)&hirsel_embed_v2_stop;\n"
            "  (void)&hirsel_embed_v2_dial;\n"
            "  (void)&hirsel_embed_v2_hangup;\n"
            "  (void)&hirsel_embed_v2_send;\n"
            "  (void)&hirsel_embed_v2_recv;\n"
            "  (void)&hirsel_embed_v2_wait;\n"
            "  (void)&hirsel_embed_v2_manifest;\n"
            "  hirsel_bytes header = embed_abi_fixture_header();\n"
            "  return fwrite(header.ptr, 1, header.len, stdout) != header.len;\n"
            "}\n"
        )
        binary = self._compile_strict_c11(check_c)
        self.assertEqual(subprocess.check_output([str(binary)], text=True), header_text)

    def test_pipe_races_and_copy_lifetime(self):
        source = self.dir / "pipe_races.c"
        shutil.copyfile(ROOT / "crates/hirsel-core-rt/testdata/embed_abi_asan.c", source)
        store = self.dir / "race-store"
        store.mkdir()
        subprocess.run([self._compile_strict_c11(source), store], check=True)

    def test_refusing_allocator_m3_host_memory(self):
        source = ROOT / "crates/hirsel-core-rt/testdata/embed_abi_oom.c"
        binary = self.dir / "embed_abi_oom"
        store_dir = self.dir / "store_oom"
        store_dir.mkdir(exist_ok=True)
        subprocess.run(
            [
                str(self.cc),
                "-O2",
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                f"-I{self.dir}",
                str(source),
                str(self.archive),
                "-Wl,--wrap=malloc,--wrap=exit,--wrap=_exit",
                *self._link_flags(),
                "-o",
                str(binary),
            ],
            check=True,
        )
        run = subprocess.run([str(binary), str(store_dir)], capture_output=True, text=True)
        self.assertEqual(
            run.returncode,
            0,
            f"embed_abi_oom exited {run.returncode}\nstdout:\n{run.stdout}\nstderr:\n{run.stderr}",
        )
        self.assertEqual(run.stderr, "")
        self.assertEqual(run.stdout, "EMBED_ABI_OOM_OK\n")


if __name__ == "__main__":
    unittest.main()
