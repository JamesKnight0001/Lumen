# Lumen on Linux

This archive provides the Lumen interpreter, VM, and LLVM native compiler for x86-64 GNU/Linux. It is built on Ubuntu 22.04, so the supported glibc baseline is 2.35. The Linux archive contains the compiler only; a Linux language server and graphical installer are not currently published.

## Install the release archive

Download the lumen-<version>-linux-x86_64-gnu.tar.gz asset from a Lumen release, extract it, and run the user-local installer:

    tar -xzf lumen-<version>-linux-x86_64-gnu.tar.gz
    cd lumen-<version>-linux-x86_64-gnu
    sh ./install-linux.sh

The installer copies lumen to ~/.local/bin. Add that directory to PATH if the installer reports it is missing. To uninstall, run sh ./uninstall-linux.sh from the extracted archive. Set LUMEN_INSTALL_DIR to use another directory.

## Run and compile a program

    lumen run examples/01_hello.lm
    lumen doctor
    lumen build examples/01_hello.lm -o hello
    ./hello

Linux hosted builds use Clang and LLD and target x86_64-unknown-linux-gnu by default. The Windows x64 assembly backend and hosted shared-library/object outputs remain Windows-only. The existing freestanding target options are separate from hosted Linux compilation.

On an x86-64 GNU/Linux build host, `lumen build app.lm --target x86_64-pc-windows-gnu` can cross-link a Windows GNU executable when a MinGW-w64 sysroot is installed. Install the MinGW-w64 CRT, headers, and winpthreads packages alongside Clang and LLD. Other cross-target directions are not supported.

## Build Lumen from source

Install Rust and Cargo, Clang 15 or newer, LLD, libffi development headers, and curl. Clang 15 or newer is required because hosted LLVM output uses opaque pointers. For Debian or Ubuntu 22.04:

    sudo apt-get install clang-15 lld-15 libffi-dev libc6-dev curl
    cargo build --release --manifest-path compiler/Cargo.toml
    ./compiler/target/release/lumen run examples/01_hello.lm

For Fedora:

    sudo dnf install clang lld libffi-devel glibc-devel curl
    cargo build --release --manifest-path compiler/Cargo.toml

The prebuilt compiler requires glibc and libffi.so.8. Curl is used for package downloads and HTTP requests in both the interpreter and native runtime. Clang and LLD are required when building hosted Linux executables; GCC is optional.

## Linux platform support

The interpreter and VM run core language programs. Linux hosted native executables are emitted with LLVM and the System V AMD64 ABI. The runtime supports POSIX TCP/UDP sockets, file-backed memory mappings, dynamic library loading, and scalar/pointer C calls. Typed interpreter FFI uses libffi. Aggregate-by-value C calls, interpreter callbacks, COM, Windows DLL APIs, Windows assembly output, and hosted Linux library/object outputs are not supported. The lumen update command reports that Linux self-update is unavailable; install a newer release archive instead.

The experimental native desktop API and notes sample are in [examples/desktop](examples/desktop/), with build steps, feature limits, and event semantics in the [native desktop UI guide](docs/lumen/desktop-ui.md). Linux apps require GTK4 runtime libraries and a graphical session. The packaging directory contains a desktop-entry/tarball template; installable package formats remain outside the first milestone.

See the running programs guide, toolchain requirements, FFI guide, and execution limits in docs/lumen/.
