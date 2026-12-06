#!/bin/sh
# Builds Feroxd for another processor, or with OpenSSL built in, using LLVM (clang, lld) and the libraries of Debian,
# downloaded under target/sysroot/ without administrator rights. For the machine you are on, with its own OpenSSL,
# `cargo build --release` is enough.
#
#   tools/build.sh armel|arm64|amd64 [--vendored] [--suite bookworm|trixie]
#
# Without --vendored the program uses the OpenSSL of the machine it runs on (same Debian release as --suite, or newer).
# With it, the program is static and holds its own OpenSSL.
set -eu

usage() { echo "usage: $0 armel|arm64|amd64 [--vendored] [--suite bookworm|trixie]" >&2; exit 2; }

[ $# -ge 1 ] || usage
arch=$1; shift
vendored=
suite=bookworm
while [ $# -gt 0 ]; do
  case $1 in
    --vendored) vendored=1 ;;
    --suite) [ $# -ge 2 ] || usage; suite=$2; shift ;;
    *) usage ;;
  esac
  shift
done

case $arch in
  armel) cpu=armv5te; abi=eabi; multi=arm-linux; clang_target=armv5te-linux ;;
  arm64) cpu=aarch64; abi=; multi=aarch64-linux; clang_target=aarch64-linux ;;
  amd64) cpu=x86_64; abi=; multi=x86_64-linux; clang_target=x86_64-linux ;;
  *) usage ;;
esac
case $suite in
  bookworm) gcc=12; ssl="libssl3" ;;
  trixie) gcc=14; ssl="libssl3t64" ;;
  *) usage ;;
esac

for tool in clang ld.lld llvm-ar llvm-ranlib apt-get dpkg-deb cargo; do
  command -v "$tool" >/dev/null || { echo "$0: $tool is missing (apt install clang lld llvm)" >&2; exit 1; }
done
[ -z "$vendored" ] || for tool in make perl; do
  command -v "$tool" >/dev/null || { echo "$0: $tool is missing (apt install $tool)" >&2; exit 1; }
done

cd "$(dirname "$0")/.."
if [ -n "$vendored" ]; then
  libc=musl
  packages="musl-dev linux-libc-dev"
else
  libc=gnu
  packages="libc6 libc6-dev linux-libc-dev libgcc-s1 libgcc-$gcc-dev $ssl libssl-dev"
fi
target=$cpu-unknown-linux-$libc$abi
triple=$multi-$libc$abi
base=$PWD/target/sysroot/$suite-$arch
root=$base/$libc

# the packages of Debian, checked by apt against the keys of the archive
if [ ! -e "$root/.complete" ]; then
  apt=$base/apt
  mkdir -p "$apt/state/lists/partial" "$apt/cache/archives/partial" "$apt/$libc" "$root"
  : > "$apt/state/status"
  echo "deb [signed-by=/usr/share/keyrings/debian-archive-keyring.gpg] http://deb.debian.org/debian $suite main" > "$apt/sources.list"
  run_apt() {
    apt-get -o APT::Architecture="$arch" -o APT::Architectures="$arch" -o Dir::State="$apt/state" \
      -o Dir::State::status="$apt/state/status" -o Dir::Cache="$apt/cache" \
      -o Dir::Etc::sourcelist="$apt/sources.list" -o Dir::Etc::sourceparts=- "$@"
  }
  run_apt update
  # shellcheck disable=SC2086
  (cd "$apt/$libc" && run_apt download $packages)
  for deb in "$apt/$libc"/*.deb; do dpkg-deb -x "$deb" "$root"; done
  : > "$root/.complete"
fi

rustup target list --installed | grep -qx "$target" || rustup target add "$target"

under=$(echo "$target" | tr - _)
upper=$(echo "$under" | tr '[:lower:]' '[:upper:]')
if [ -n "$vendored" ]; then
  # OpenSSL is compiled here; the program itself is linked static with what Rust brings (.cargo/config.toml)
  cflags="--target=$clang_target-$libc$abi -nostdlibinc -isystem $root/usr/include/$triple"
  cflags="$cflags -idirafter $root/usr/include -idirafter $root/usr/include/$multi-gnu$abi"
  features="--features vendored-openssl"
  if [ "$arch" = armel ]; then
    # ARMv5 has no atomic instructions: OpenSSL takes its locks instead, and the libatomic that its build still asks
    # for (musl has none) is empty
    cflags="$cflags -DBROKEN_CLANG_ATOMICS -DUSE_ATOMIC_FALLBACKS -D__STDC_NO_ATOMICS__"
    llvm-ar rcs "$base/libatomic.a"
    export "CARGO_TARGET_ARMV5TE_UNKNOWN_LINUX_MUSLEABI_RUSTFLAGS=-C target-feature=+crt-static -C link-self-contained=yes -C link-arg=-L$base"
  fi
else
  cflags="--target=$clang_target-$libc$abi --sysroot=$root"
  features=
  export "CARGO_TARGET_${upper}_LINKER=clang"
  export "CARGO_TARGET_${upper}_RUSTFLAGS=-C link-arg=--target=$clang_target-$libc$abi -C link-arg=--sysroot=$root -C link-arg=-fuse-ld=lld"
  export "${upper}_OPENSSL_LIB_DIR=$root/usr/lib/$triple"
  export "${upper}_OPENSSL_INCLUDE_DIR=$root/usr/include"
fi
export "CC_$under=clang"
export "CFLAGS_$under=$cflags"
export "AR_$under=llvm-ar"
export "RANLIB_$under=llvm-ranlib"

# shellcheck disable=SC2086
cargo build --release -p feroxd --target "$target" $features
echo "built: target/$target/release/feroxd"
