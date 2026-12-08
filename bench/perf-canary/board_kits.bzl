"""Pinned peer builds and kits for the scheduled performance board."""

load("//tools/buck2:exec_sizes.bzl", "SPECIAL_REQUESTS")
load("//tools/buck2:platforms.bzl", "special_budget")

# Peer builds run two jobs. A kit with a measured request (action-sizes.json
# `board_<kit>`) asks for it. The others fall back to `board_peer_build`.
_BUILD = special_budget("board_peer_build")
_GOOSE = "d5ae5bbda990923fa4129f969c7f853c20d4d1e6"
_RESID = "0ab89f373829776d3ea285bfb25f3f1505d7be35"

def _kit_budget(name):
    key = "board_" + name.replace("-", "_")
    return special_budget(key) if key in SPECIAL_REQUESTS else _BUILD

def _archive(name, url, sha256, prefix = None, type = None):
    native.http_archive(name = name, urls = [url], sha256 = sha256, strip_prefix = prefix, type = type)

def _python_archive(name, url, sha256, size_bytes, suffix, prefix):
    native.http_file(
        name = name + "-download",
        urls = [url],
        sha256 = sha256,
        size_bytes = size_bytes,
        out = "download." + suffix,
    )
    native.genrule(
        name = name,
        srcs = {"driver.py": "board_kits.py", "download." + suffix: ":" + name + "-download"},
        cmd = 'python3 "$SRCDIR/driver.py" unpack "$SRCDIR/download.' + suffix + '" "$OUT" ' + prefix,
        out = name,
        remote = True,
    )

# C and C++ peers use the same Ubuntu 24.04 sysroot on every executor.
_SYSROOT = {
    "libc": ("https://archive.ubuntu.com/ubuntu/pool/main/g/glibc/libc6_2.39-0ubuntu8_amd64.deb",
             "af36c7ac770770fe3d3c10e85d6bc538e76e57570ba7db7d397fb9f654783ef3", 3264806),
    "libc-dev": ("https://archive.ubuntu.com/ubuntu/pool/main/g/glibc/libc6-dev_2.39-0ubuntu8_amd64.deb",
                 "1f03b79223d9cf1a6ed3a648f6942619dcb97b2884dba8fd12e262b6771e247a", 2123840),
    "libgcc": ("https://archive.ubuntu.com/ubuntu/pool/main/g/gcc-14/libgcc-s1_14-20240412-0ubuntu1_amd64.deb",
               "a39efdcaa2245f026dc3254ce14fcff255fc430a17064632b6ba7c5da974a912", 78484),
    "libgcc-dev": ("https://archive.ubuntu.com/ubuntu/pool/main/g/gcc-13/libgcc-13-dev_13.3.0-6ubuntu2~24.04.1_amd64.deb",
                   "cd689db2691edaa10f37329307292796bb599e722e0505c79e14caaa1fe9a93a", 2680642),
    "libstdcxx": ("https://archive.ubuntu.com/ubuntu/pool/main/g/gcc-13/libstdc++-13-dev_13.3.0-6ubuntu2~24.04.1_amd64.deb",
                  "ee5633e863e19c3381ed97842ce35ed32ede96a3d1ae4e94c051d3036fe21347", 2419834),
    "linux-headers": ("https://archive.debian.org/debian/pool/main/l/linux/linux-libc-dev_4.19.249-2_amd64.deb",
                      "c512f30f5abe413464b79ed23b54958df8cc104446c3ae93d83d28e23728a571", 1530340),
    "make": ("https://archive.ubuntu.com/ubuntu/pool/main/m/make-dfsg/make_4.3-4.1build2_amd64.deb",
             "1fe6a815b56c7b6e9ce4086a363f09444bbd0a0d30e230c453d0b78e44b57a99", 179752),
}


def _peer_tools():
    for name, (url, sha256, size) in _SYSROOT.items():
        native.http_file(name = "board-deb-" + name, urls = [url], sha256 = sha256,
                         size_bytes = size, out = name + ".deb")
    native.genrule(
        name = "board-peer-tools",
        srcs = {
            "prepare.py": "board_kits.py",
            "deb_unpack.py": "//tools/buck2/native-toolchain:deb_unpack.py",
            "llvm": "toolchains//:clang",
        } | {name + ".deb": ":board-deb-" + name for name in _SYSROOT},
        cmd = 'python3 "$SRCDIR/prepare.py" peer-tools "$SRCDIR" "$OUT"',
        out = "peer-tools",
        remote = True,
    )


def perf_board_kits():
    _peer_tools()
    _archive("board-goose-source", "https://codeload.github.com/aardappel/goose/tar.gz/" + _GOOSE,
             "ac140922dc75b1a2f450f7f4dcebd2f3547db9a9cc9769004beaf81d2f50468e", "goose-" + _GOOSE, "tar.gz")
    _archive("board-resid", "https://codeload.github.com/larrydewey/Resid/tar.gz/" + _RESID,
             "504a2bae49d7d7429dea8300519011e8ad7bc6b0b8e5121e0bc9a903133cd392", "Resid-" + _RESID, "tar.gz")
    _archive("board-cmake", "https://github.com/Kitware/CMake/releases/download/v3.31.8/cmake-3.31.8-linux-x86_64.tar.gz",
             "630615d8e98ac33eba7fbe472626dff5c899c85af3c024585ae109166a6909d0", "cmake-3.31.8-linux-x86_64")
    _python_archive("board-ninja", "https://github.com/ninja-build/ninja/releases/download/v1.13.2/ninja-linux.zip",
                    "5749cbc4e668273514150a80e387a957f933c6ed3f5f11e03fb30955e2bbead6", 134040, "zip", "ninja")
    _python_archive("board-binutils", "https://sourceware.org/pub/binutils/releases/binutils-2.46.0.tar.xz",
                    "d75a94f4d73e7a4086f7513e67e439e8fcdcbb726ffe63f4661744e6256b2cf2", 28548776,
                    "tar.xz", "binutils-2.46.0")
    _python_archive("board-cargo", "https://static.rust-lang.org/dist/cargo-1.99.0-x86_64-unknown-linux-gnu.tar.xz",
                    "d7674918d28093097614cd9728b6ca60db9ea3038f640f0bd1e9a4188c7568ce", 10954432,
                    "tar.xz", "cargo-1.99.0-x86_64-unknown-linux-gnu/cargo")
    _archive("board-tokio", "https://codeload.github.com/tokio-rs/tokio/tar.gz/f3e855fa55d6c1cc3e7a28e115a421b8ee5860bd",
             "89ba92d2272ec989875f0b4a4a130db40fadce7afa067698b41e181f46d53f37",
             "tokio-f3e855fa55d6c1cc3e7a28e115a421b8ee5860bd", "tar.gz")
    _archive("board-tokio-tungstenite",
             "https://codeload.github.com/snapview/tokio-tungstenite/tar.gz/76e10f08c488eb0032f136c7c56a437cd30164c2",
             "d2be80df8a16f0d59c95fc7b76b07f53d703b4499224f79d9587bda679e3168e",
             "tokio-tungstenite-76e10f08c488eb0032f136c7c56a437cd30164c2", "tar.gz")
    _archive("board-tungstenite",
             "https://codeload.github.com/snapview/tungstenite-rs/tar.gz/89576c6fcf7ac71332a26257ad71eb90e06e2516",
             "deb1ecc2c58385812081cb2c5d8ce0cb33ae5717cf0fc4a7109574bce5646361",
             "tungstenite-rs-89576c6fcf7ac71332a26257ad71eb90e06e2516", "tar.gz")
    native.genrule(
        name = "board-goose",
        out = "goose",
        cmd = """
            set -eu
            out="$PWD/$OUT"
            work="$PWD/.perf-peer-build"
            mkdir "$work"
            trap 'rm -rf "$work"' EXIT
            source="$PWD/$(location :board-goose-source)"
            cmake="$PWD/$(location :board-cmake)/bin/cmake"
            ninja="$PWD/$(location :board-ninja)/ninja"
            tools="$PWD/$(location :board-peer-tools)"
            llvm="$tools/llvm/bin"
            "$cmake" -G Ninja -S "$source" -B "$work" -DCMAKE_MAKE_PROGRAM="$ninja" \
                -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_COMPILER="$tools/bin/cc" \
                -DCMAKE_CXX_COMPILER="$tools/bin/c++" -DCMAKE_AR="$llvm/llvm-ar" \
                -DCMAKE_RANLIB="$llvm/llvm-ranlib" \
                -DGOOSE_VERSION={goose} -DGOOSE_TCC_LIB_PATH= -DGOOSE_STDLIB_PATH=
            "$cmake" --build "$work" --parallel 2 --target goose
            mkdir "$out"
            cp "$work/goose" "$out"
            cp -RL "$work/tcclib" "$source/stdlib" "$out"
        """.format(goose = _GOOSE),
        exec_compatible_with = [_BUILD],
        remote = True,
    )
    native.genrule(
        name = "board-strip",
        out = "strip",
        cmd = """
            set -eu
            out="$PWD/$OUT"
            work="$PWD/.perf-peer-build"
            mkdir "$work"
            trap 'rm -rf "$work"' EXIT
            source="$work/src"
            cp -a --reflink=auto "$PWD/$(location :board-binutils)" "$source"
            # GNU Binutils 2.46.0 ships development=true in bfd/development.sh,
            # which appends its release date (.20260210) to strip --version.
            chmod u+w "$source/bfd" "$source/bfd/development.sh"
            sed 's/^development=true$/development=false/' "$source/bfd/development.sh" > "$source/bfd/development.sh.new"
            mv "$source/bfd/development.sh.new" "$source/bfd/development.sh"
            grep -qx 'development=false' "$source/bfd/development.sh"
            tools="$PWD/$(location :board-peer-tools)"
            llvm="$tools/llvm/bin"
            export PATH="$tools/sysroot/usr/bin:$PATH"
            mkdir "$work/build"
            cd "$work/build"
            CC="$tools/bin/cc" CXX="$tools/bin/c++" AR="$llvm/llvm-ar" LD="$llvm/ld.lld" \
                NM="$llvm/llvm-nm" RANLIB="$llvm/llvm-ranlib" LDFLAGS="-static" \
                "$source/configure" --disable-nls --disable-werror --disable-gdb --disable-sim \
                --disable-gprof --disable-gprofng --disable-gas --disable-ld --disable-gold \
                --disable-shared --without-zstd --without-system-zlib --enable-deterministic-archives
            make -j2 all-libiberty all-bfd configure-binutils MAKEINFO=true
            make -j2 -C binutils strip-new MAKEINFO=true
            cp binutils/strip-new "$out"
            "$out" --version | sed -n '1p' | grep -Fx "GNU strip (GNU Binutils) 2.46.0"
        """,
        exec_compatible_with = [_BUILD],
        remote = True,
    )
    common = {
        "source": "//:perf-board-kit-sources",
        "native-tools": ":native-tools",
        "runtime": "//:hirsel-core-rt-archives",
        "prepare.py": "board_kits.py",
    }
    rustc = {"rustc": "toolchains//:perf-rustc", "peer-tools": ":board-peer-tools"}
    rust = rustc | {"cargo": ":board-cargo", "crates": "//:perf-board-crates"}
    kits = {
        "awfy": rustc | {"goose": ":board-goose", "awfy": ":awfy-peer", "resid": ":board-resid", "strip": ":board-strip", "cmake": ":board-cmake"},
        "langarena": rust | {"goose": ":board-goose", "goose-source": ":board-goose-source", "langarena": ":arena-peer", "cmake": ":board-cmake"},
        "structures": rustc,
        "frames": rustc,
        "compile-main": rust | {
            "langarena": ":arena-peer",
            "probe-bundle": ":inputs-dev",
            "node": "//tools/buck2:sdk-node",
            "typescript": "//tools/buck2:sdk-typescript",
            "node-types": "//tools/buck2:sdk-node-types",
            "undici-types": "//tools/buck2:sdk-undici-types",
        },
        "checkbox": rust | {
            "node": "//tools/buck2:sdk-node",
            "git-f3e855fa55d6c1cc3e7a28e115a421b8ee5860bd": ":board-tokio",
            "git-76e10f08c488eb0032f136c7c56a437cd30164c2": ":board-tokio-tungstenite",
            "git-89576c6fcf7ac71332a26257ad71eb90e06e2516": ":board-tungstenite",
        },
        "store-memory": {},
        "store-journal": {},
    }
    for name, inputs in kits.items():
        native.genrule(
            name = "board-" + name,
            srcs = common | inputs,
            cmd = 'python3 "$SRCDIR/prepare.py" {} "$SRCDIR" "$OUT"'.format(name),
            out = "kit",
            exec_compatible_with = [_kit_budget(name)],
            visibility = ["//:"],
            remote = True,
        )
    native.genrule(
        name = "board-cross-place",
        srcs = {
            "source": "//:perf-board-kit-sources",
            "toolchain": "//:hirsel-toolchain",
        },
        cmd = 'python3 "$SRCDIR/source/bench/cross-place/cross_place_bench.py" prepare "$SRCDIR/toolchain" "$OUT"',
        out = "kit",
        exec_compatible_with = [_kit_budget("cross-place")],
        visibility = ["//:"],
        remote = True,
    )
