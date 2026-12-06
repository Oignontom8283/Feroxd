# Building Feroxd

Feroxd is written in Rust. Its HTTPS and the fingerprints of the file transfers use OpenSSL, in one of two ways:

| Build | OpenSSL | Where the program runs |
|---|---|---|
| With the system's (the default) | The one of the machine, which gets its security fixes with the updates of the system | The same Linux release as it was built for, or newer, with `libssl3` |
| With OpenSSL built in | Inside the program, which is static | Any Linux of the same processor. A fix of OpenSSL means building Feroxd again |

## For the machine you are on

On Debian or Ubuntu, with [Rust](https://rustup.rs) installed:

```sh
sudo apt install clang libssl-dev pkg-config
cargo build --release
```

GCC does as well as clang.

## For another processor, or with OpenSSL built in

`tools/build.sh` uses LLVM and downloads the libraries it needs from Debian into `target/sysroot/`, without
administrator rights (apt checks them against the keys of Debian, from the `debian-archive-keyring` package).

```sh
sudo apt install clang lld llvm
tools/build.sh armel                  # ARMv5 (old NAS), with the OpenSSL of Debian 12
tools/build.sh arm64 --suite trixie   # 64-bit ARM, with the OpenSSL of Debian 13
tools/build.sh armel --vendored       # ARMv5, static, OpenSSL built in
```

The processors are `armel`, `arm64` and `amd64`; `--suite` is `bookworm` (the default) or `trixie`. Building with
`--vendored` also needs `make` and `perl`. The script ends with the path of the program.
