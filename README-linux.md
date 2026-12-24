# Lumen on Linux

Lumen supports **x86-64 GNU/Linux** (`x86_64-unknown-linux-gnu`) and **AArch64 GNU/Linux** (`aarch64-unknown-linux-gnu`) across the interpreter, `--vm` bytecode VM, hosted LLVM native backend (`--backend llvm`), shared libraries (`--kind cdylib` -> `.so`), static archives (`--kind staticlib` -> `.a`), and freestanding targets.

## Prerequisites

Install Clang (no `libffi-dev`, `libssl-dev`, or `libsqlite3-dev` headers required to compile Lumen itself):

```sh
# Debian / Ubuntu
sudo apt update && sudo apt install -y clang lld

# Fedora / RHEL
sudo dnf install -y clang lld

# Arch Linux
sudo pacman -S clang lld
```

Runtime optional shared libraries (loaded dynamically at runtime via `dlopen`):
- HTTPS / TLS (`http.*`, `net.tls_*`, `ws.connect` with `wss://`): `libssl.so.3` / `libssl.so.1.1` (`libssl3` / `openssl`)
- SQLite (`sqlite.*`): `libsqlite3.so.0` (`libsqlite3-0` / `sqlite`)
- CUDA GPU PTX (`gpu.*` runtime): `libcuda.so.1`

## Installation

### Quick install script (x86_64 & aarch64)

```sh
sh ./install-linux.sh
```

Or install from a local workspace build:

```sh
cargo build --release --manifest-path compiler/Cargo.toml
sh ./install-linux.sh --local
```

### Standard directory layout

- Binaries: `${XDG_DATA_HOME:-~/.local/share}/lumen/bin/{lumen,lumenlance}`
- Symlinks on `PATH`: `~/.local/bin/{lumen,lumenlance}`
- Optional bundled LLVM: `${XDG_DATA_HOME:-~/.local/share}/lumen/llvm/bin`
- Compiled runtime cache: `${XDG_CACHE_HOME:-~/.cache}/lumen/cache/rt`

To uninstall:

```sh
sh ./uninstall-linux.sh
```

## Building & running

```sh
lumen doctor
lumen run examples/01_hello.lm
lumen run --vm examples/01_hello.lm
lumen build examples/17_ffi_linux.lm -o /tmp/ffi_linux
/tmp/ffi_linux
```

Build a Linux shared library (`.so`):

```sh
lumen build mylib.lm --kind cdylib -o libmylib.so
```

## Backend notes

- **Default native backend on Linux:** `--backend llvm` (requires only `clang`; `lld` is optional).
- **`--backend asm`:** Windows x86-64 PE/COFF only; use `--backend llvm` on Linux.
- **FFI ABI:** Follows System V AMD64 (`x86_64`) and AAPCS64 (`aarch64`) C ABIs (`LP64`: `c_long` is 8 bytes, `<= 16`-byte structs in registers, `> 16`-byte structs via `byval`/`sret`).

The experimental native desktop API and notes sample are in [examples/desktop](examples/desktop/), with build steps, feature limits, and event semantics in the [native desktop UI guide](docs/lumen/desktop-ui.md). Linux apps require GTK4 runtime libraries and a graphical session. The packaging directory contains a desktop-entry/tarball template; installable package formats remain outside the first milestone. A mismatched native FFI signature can crash the process; disconnect callbacks before freeing them.

For a runnable interpreter-to-C shared-library fixture, see [examples/ffi](examples/ffi/README.md).
