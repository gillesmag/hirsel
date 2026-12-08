"""Keep AWS-LC 0.47.0 within the Hirsel runtime's load and exit rules.

A Hirsel Mach-O image carries no `__mod_init_func` or `__init_offsets` entries
(docs/spec/foreign.md, the object-feature row). AWS-LC brings two:

- crypto.c's `do_library_init` constructor fills the arm64 capability word.
  Every Apple arm64 CPU has NEON, AES, PMULL, SHA-1 and SHA-256, which
  `cpu_aarch64_apple.c` sets unconditionally; a static capability word (as
  AWS-LC already uses for 32-bit Apple ARM) sets the same bits from the
  compiler's `__ARM_FEATURE_*` macros and needs no constructor.
- rand.c's and tree_drbg_jitter_entropy.c's destructors, which clang lowers on
  Darwin to a constructor that registers them with `__cxa_atexit`. On Apple
  they are registered the same way when the state they clean is first created
  instead, so they still run at exit and the image imports nothing new (the
  link kit's libSystem exports `__cxa_atexit`, not `atexit`).

On Linux, retain the constructor and destructors, but detect CPU capabilities
without the OPENSSL_ia32cap/OPENSSL_armcap environment overrides. An embed
runtime must not read the host's environment (EMB-3).
"""

import hashlib
from pathlib import Path
import sys

PINNED = {
    "aws-lc/crypto/fipsmodule/cpucap/cpu_intel.c":
        "c48e87873debc9c15e159e4af280dcb5785942edf0bd1a8e39006799072e3ee3",
    "aws-lc/crypto/fipsmodule/cpucap/cpu_aarch64_linux.c":
        "2943796cf7dba39f43841674e43dc1af7efa30157081e6494d9daef269d17716",
    "aws-lc/crypto/fipsmodule/cpucap/cpucap.c":
        "302ca6040731b8510c7688bdbb0c95a89a7f32d73d31622f4487f687b7519192",
    "aws-lc/crypto/fipsmodule/cpucap/internal.h":
        "59811beb4505503b2de6e72506c3542f28c72016f72f45dbed9a543165eae066",
    "aws-lc/crypto/fipsmodule/rand/rand.c":
        "252351e5bf9e9f93aaf7e0d0ddf4a6a6393aa6429ea3591abf9bf408af843f6b",
    "aws-lc/crypto/fipsmodule/rand/entropy/tree_drbg_jitter_entropy.c":
        "d570423831ee75597b5325befb6f7c6df5fc2ad93ae6017addd4719733c307eb",
}


def replace_once(text: str, old: str, new: str, path: str) -> str:
    if text.count(old) != 1:
        raise SystemExit(f"{path}: expected one {old!r}. Recheck runtime lifecycle fixups.")
    return text.replace(old, new)


def apple_destructor(text: str, path: str, name: str) -> str:
    return replace_once(
        text,
        f"#else\nstatic void {name}(void) __attribute__ ((destructor));\n#endif\n",
        f"#elif defined(__APPLE__)\n"
        f"// Hirsel: no Mach-O initializer; registered when its state is created.\n"
        f"static void {name}(void);\n"
        f"static void {name}_at_exit(void *unused) {{ {name}(); }}\n"
        f"#else\nstatic void {name}(void) __attribute__ ((destructor));\n#endif\n",
        path,
    )


# What clang's lowering of a destructor calls on Darwin.
AT_EXIT = (
    "#if defined(__APPLE__) && !defined(_MSC_VER)\n"
    "extern void *__dso_handle __attribute__((visibility(\"hidden\")));\n"
    "int __cxa_atexit(void (*)(void *), void *, void *);\n"
    "#endif\n"
)


def at_exit(name: str) -> str:
    return (f"  if (__cxa_atexit({name}_at_exit, NULL, &__dso_handle) != 0) {{\n"
            "    abort();\n"
            "  }\n")


def remove_linux_cpu_overrides(texts: dict[str, str]) -> None:
    intel = "aws-lc/crypto/fipsmodule/cpucap/cpu_intel.c"
    helper = "// handle_cpu_env applies the value"
    declaration = "extern uint8_t OPENSSL_cpucap_initialized;"
    override = "  const char *env1, *env2;"
    end = "\n}\n\n#endif  // !OPENSSL_NO_ASM"
    for old, new in (
        (helper, "#if !defined(OPENSSL_LINUX)\n" + helper),
        (declaration, "#endif\n\n" + declaration),
        (override, "#if !defined(OPENSSL_LINUX)\n" + override),
        (end, "\n#endif" + end),
    ):
        texts[intel] = replace_once(texts[intel], old, new, intel)

    arm = "aws-lc/crypto/fipsmodule/cpucap/cpu_aarch64_linux.c"
    before, override = texts[arm].split("  // OPENSSL_armcap is a 32-bit")
    initialized = "  OPENSSL_cpucap_initialized = 1;"
    _, after = override.split(initialized)
    texts[arm] = before + initialized + after


def main(crate: Path) -> None:
    texts = {}
    for path, digest in PINNED.items():
        original = (crate / path).read_bytes()
        if hashlib.sha256(original).hexdigest() != digest:
            raise SystemExit(f"AWS-LC {path} changed. Recheck runtime lifecycle fixups.")
        texts[path] = original.decode("utf-8")
    remove_linux_cpu_overrides(texts)

    cpucap = "aws-lc/crypto/fipsmodule/cpucap/internal.h"
    texts[cpucap] = replace_once(
        texts[cpucap],
        "#if defined(OPENSSL_APPLE) && defined(OPENSSL_ARM)\n"
        "// We do not detect any features at runtime for Apple's 32-bit ARM platforms. On\n"
        "// 64-bit ARM, we detect some post-ARMv8.0 features.\n",
        "#if defined(OPENSSL_APPLE) && (defined(OPENSSL_ARM) || defined(OPENSSL_AARCH64))\n"
        "// Hirsel: no features are detected at runtime on Apple ARM, so crypto.c\n"
        "// needs no static initializer.\n",
        cpucap,
    )

    # cpucap.c defines the word without including cpucap/internal.h.
    word = "aws-lc/crypto/fipsmodule/cpucap/cpucap.c"
    texts[word] = replace_once(
        texts[word],
        "#if defined(OPENSSL_STATIC_ARMCAP)\n",
        "#if defined(OPENSSL_STATIC_ARMCAP) || defined(OPENSSL_APPLE)\n",
        word,
    )

    rand = "aws-lc/crypto/fipsmodule/rand/rand.c"
    texts[rand] = apple_destructor(texts[rand], rand, "rand_thread_local_state_clear_all")
    texts[rand] = replace_once(
        texts[rand],
        "    rand_state_initialize(state);\n    thread_local_list_add_node(state);\n",
        "    rand_state_initialize(state);\n    thread_local_list_add_node(state);\n"
        "#if defined(__APPLE__) && !defined(_MSC_VER)\n"
        "    CRYPTO_once(rand_clear_all_once_bss_get(), rand_register_clear_all);\n"
        "#endif\n",
        rand,
    )
    texts[rand] = replace_once(
        texts[rand],
        "static void rand_bytes_impl(thread_local_data_t tls_key, uint8_t *out,\n",
        AT_EXIT +
        "#if defined(__APPLE__) && !defined(_MSC_VER)\n"
        "DEFINE_STATIC_ONCE(rand_clear_all_once)\n"
        "static void rand_register_clear_all(void) {\n"
        + at_exit("rand_thread_local_state_clear_all") +
        "}\n"
        "#endif\n\n"
        "static void rand_bytes_impl(thread_local_data_t tls_key, uint8_t *out,\n",
        rand,
    )

    jitter = "aws-lc/crypto/fipsmodule/rand/entropy/tree_drbg_jitter_entropy.c"
    texts[jitter] = apple_destructor(texts[jitter], jitter, "tree_jitter_free_global_drbg")
    texts[jitter] = replace_once(
        texts[jitter],
        "static void tree_jitter_initialize_once(void) {\n",
        AT_EXIT +
        "#if defined(__APPLE__) && !defined(_MSC_VER)\n"
        "static void tree_jitter_free_global_drbg_at_exit(void *unused);\n"
        "#endif\n"
        "static void tree_jitter_initialize_once(void) {\n",
        jitter,
    )
    texts[jitter] = replace_once(
        texts[jitter],
        "  *global_seed_drbg_bss_get() = tree_jitter_drbg_global;\n}\n",
        "  *global_seed_drbg_bss_get() = tree_jitter_drbg_global;\n"
        "#if defined(__APPLE__) && !defined(_MSC_VER)\n"
        + at_exit("tree_jitter_free_global_drbg") +
        "#endif\n}\n",
        jitter,
    )

    for path, text in texts.items():
        (crate / path).unlink()
        (crate / path).write_text(text, encoding="utf-8")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
