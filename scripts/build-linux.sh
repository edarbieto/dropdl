#!/bin/sh
# Builds the Linux release: dist/dropdl-linux-<arch>, a single ELF binary.
#
# Usage: scripts/build-linux.sh
# The binary needs the glibc of the machine it was built on, or newer:
# release builds run on the oldest supported Ubuntu runner (docs/platforms.md).
set -eu
cd "$(dirname "$0")/.."

cargo build --release
exe=target/release/dropdl

# Fail on libraries beyond glibc's: GL, X11 and Wayland are loaded at runtime
# (dlopen), so they never show up here.
extra=$(readelf -d "$exe" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' \
    | grep -vE '^(libc|libm|libgcc_s|libdl|libpthread|librt|ld-linux-[a-z0-9-]+)\.so' || true)
if [ -n "$extra" ]; then
    echo "non-system libraries:" >&2
    echo "$extra" >&2
    exit 1
fi
echo "glibc needed: $(objdump -T "$exe" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -n 1)"

arch=$(uname -m)
case "$arch" in
    x86_64) arch=x64 ;;
    aarch64) arch=arm64 ;;
esac
mkdir -p dist
cp "$exe" "dist/dropdl-linux-$arch"
ls -l "dist/dropdl-linux-$arch"
