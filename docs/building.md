# Building Feroxd

Feroxd is written in Rust. Its HTTPS uses [ring](https://github.com/briansmith/ring), which holds a little C and
assembly: building needs [Rust](https://rustup.rs) and clang, nothing else.

## For the machine you are on

```sh
sudo apt install clang llvm
cargo build --release
```

The program is `target/release/feroxd`.

## For another processor

One command per processor, from any machine. The program is static: it runs on any Linux of that processor.

```sh
rustup target add armv5te-unknown-linux-musleabi
cargo build --release --target armv5te-unknown-linux-musleabi
```

The program is `target/<target>/release/feroxd`. Some targets:

| Processor | Target |
|---|---|
| ARMv5 (old NAS, QNAP TS-x19, Kirkwood) | `armv5te-unknown-linux-musleabi` |
| ARMv7 (Raspberry Pi 2, many NAS) | `armv7-unknown-linux-musleabihf` |
| 64-bit ARM (Raspberry Pi 3 and later) | `aarch64-unknown-linux-musl` |
| x86-64 | `x86_64-unknown-linux-musl` |
| RISC-V 64-bit | `riscv64gc-unknown-linux-musl` |
