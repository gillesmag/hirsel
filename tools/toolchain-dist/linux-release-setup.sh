#!/bin/bash
# Sourced by the Linux release and reproducibility builds inside manylinux.
dnf -y install bubblewrap dpkg zstd
git config --global --add safe.directory /src
export CARGO_HOME="${CARGO_HOME:-/root/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-/root/.rustup}"
rust_version=$(python3 -c 'import tomllib; print(tomllib.load(open("rust-toolchain.toml", "rb"))["toolchain"]["channel"])')
host_arch=$(uname -m)
toolchain_bin="$RUSTUP_HOME/toolchains/${rust_version}-${host_arch}-unknown-linux-gnu/bin"
export PATH="$toolchain_bin:$CARGO_HOME/bin:$PATH"
if [[ ! -x "$toolchain_bin/rustc" || ! -x "$toolchain_bin/cargo" ]]; then
  rustup_init_version="1.29.3"
  case "$host_arch" in
    x86_64)  rustup_init_sha256="b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55" ;;
    aarch64) rustup_init_sha256="9f608c142e0e38a78957d0661ba1dfaf0b6fb37184cfaa4b9a0aa57af6184282" ;;
    *) echo "unsupported Linux architecture for rustup-init: $host_arch" >&2; return 1 ;;
  esac
  # rustup-init picks its mode from argv[0], so the file must keep that name.
  rustup_init_dir=$(mktemp -d)
  rustup_init="$rustup_init_dir/rustup-init"
  curl --proto "=https" --tlsv1.2 -fsSL -o "$rustup_init" \
    "https://static.rust-lang.org/rustup/archive/${rustup_init_version}/${host_arch}-unknown-linux-gnu/rustup-init"
  echo "${rustup_init_sha256}  ${rustup_init}" | sha256sum --check
  chmod +x "$rustup_init"
  "$rustup_init" -y --no-modify-path --profile minimal --default-toolchain "$rust_version"
  rm -rf "$rustup_init_dir"
fi
cargo fetch --locked
HIRSEL_CONFIG_EXPORTER=$(python3 tools/buck2/bootstrap_config_exporter.py)
export HIRSEL_CONFIG_EXPORTER
bolt_tools_dir="${HIRSEL_BOLT_TOOLS_DIR:-/tmp/hirsel-bolt-tools}"
bolt_tools_sha="$(tools/native-toolchain/install --bolt-tools-sha)"
if [[ ! -x "$bolt_tools_dir/bin/llvm-bolt" || ! -f "$bolt_tools_dir/.sha256" || "$(cat "$bolt_tools_dir/.sha256")" != "$bolt_tools_sha" ]]; then
  rm -rf "$bolt_tools_dir"
  tools/native-toolchain/install --bolt-tools "$bolt_tools_dir"
  printf '%s\n' "$bolt_tools_sha" > "$bolt_tools_dir/.sha256"
fi
export PATH="$bolt_tools_dir/bin:$PATH"
