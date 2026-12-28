#!/bin/sh
# Installs what `cargo xtask check` needs on Debian or Ubuntu. Safe to run again.
set -eu
as_root=
[ "$(id -u)" -eq 0 ] || as_root=sudo
$as_root apt-get update -qq
$as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    qemu-system-x86 ovmf mtools dosfstools gdisk
# The exact Rust version comes from rust-toolchain.toml.
cd "$(dirname "$0")/.."
rustup toolchain install
