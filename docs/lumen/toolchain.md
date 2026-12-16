# Native toolchains and reproducible builds

## Linux x86-64 GNU/Linux

The hosted Linux target is x86_64-unknown-linux-gnu. Install Clang 15 or newer, LLD, libffi development headers, C runtime development files, and curl. Clang 15 or newer is required because hosted LLVM output uses opaque pointers. On Ubuntu 22.04, install `clang-15`, `lld-15`, `libffi-dev`, `libc6-dev`, and `curl`; on newer Debian or Ubuntu releases, install `clang`, `lld`, `libffi-dev`, `libc6-dev`, and `curl`. Fedora packages are `clang`, `lld`, `libffi-devel`, `glibc-devel`, and `curl`. Rust and Cargo are required to build the compiler from source. GCC is optional.

Clang and LLD build Linux hosted executables. The compiler binary links to libffi.so.8 for interpreter FFI; curl provides HTTPS package downloads and HTTP requests. The published archive is built on Ubuntu 22.04 and targets glibc 2.35 or newer. Use lumen doctor to inspect the tools found on the current machine.

## Inspect the host

```powershell
lumen doctor
lumen doctor --json
```

The JSON report includes the compiler version, host target, selected backend, and entries for GCC, `windres`, Clang, LLD and curl. A found tool has `path`, `version` and `source` fields; a missing tool is `null`. On Linux, `ready` requires the x86-64 GNU/Linux target plus Clang and LLD for LLVM builds. On Windows, it reflects GCC discovery for the default assembly backend. Check Clang and LLD when forcing LLVM. Curl is needed for HTTP requests and package downloads. For freestanding work, check QEMU or the Windows driver linker separately.

## Select a toolchain

| Job | Tools | Primary overrides |
|---|---|---|
| Hosted Linux executable | Clang and ELF-capable LLD | `LUMEN_CLANG`, `LUMEN_LLD` |
| Hosted Windows LLVM executable or DLL | Windows GNU-target Clang, LLD, Windows headers and MinGW import libraries | `LUMEN_CLANG`, `LUMEN_LLD` |
| Hosted assembly executable or DLL | MinGW-w64 GCC and its assembler and linker | `LUMEN_CC` |
| Hosted static archive | One hosted compiler and GNU `ar` or `llvm-ar` | `LUMEN_AR` |
| Windows icon on an assembly executable | `windres` | `LUMEN_WINDRES` |
| Freestanding i686 ELF | Clang and an ELF-capable LLD | `LUMEN_CLANG` |
| Freestanding Windows driver image | Clang and a COFF linker such as `lld-link` | `LUMEN_CLANG`, `LUMEN_LLD_LINK` |

The CLI checks explicit tool paths, `PATH` and known Windows install locations, including MSYS2 and the installer’s LLVM directory. On Linux, hosted builds use LLVM and `--backend asm` is unavailable. On Windows, select a hosted backend for one build with `--backend llvm` or `--backend asm`; for the assembly path the compiler prepends the selected GCC directory to the child process’s `PATH`. [Running and building](running.md)

On a machine with an MSYS2 MinGW64 installation, the following PowerShell session chooses a specific compiler. Substitute the installed path as needed.

```powershell
$env:LUMEN_CLANG = 'C:\msys64\mingw64\bin\clang.exe'
lumen build examples/01_hello.lm --backend llvm -o hello.exe
```

## Record a build

From the repository root on Windows, build an example and examine its report.

```powershell
lumen build examples/01_hello.lm -o hello.exe --repro
Get-Content .\hello.exe.build.json
Get-FileHash .\hello.exe -Algorithm SHA256
```

`<output>.build.json` records the compiler version, target, backend, command-line flags after the source filename (except `--repro`), SHA-256 of the **entry source** and hashes of the listed artifacts. The toolchain section records the Clang version and path and the GCC version when available. Imported source files, optimizer environment variables and the embedded runtime have no separate hashes in this report.

On Linux, use the same `--repro` option with an output name without `.exe`, for example `lumen build examples/01_hello.lm -o hello --repro`. Linux runtime artifacts are cached under `$XDG_CACHE_HOME/lumen/rt`, or `$HOME/.cache/lumen/rt` when XDG_CACHE_HOME is unset. Linux hosts can select the Windows GNU target with `--target x86_64-pc-windows-gnu` when Clang, LLD, and a MinGW-w64 sysroot are installed. Other cross-target directions are not supported.

The repository’s release lock records specific tool versions. It is a reference for comparing environments. To investigate different output hashes, compare source revisions, all imports, flags, environment settings and tool binaries alongside the reports. DLL builds request reproducible PE metadata, and i686 builds give the generated IR and startup assembly stable source names. [Release toolchain lock](../../toolchain.lock)

## Package and compiler downloads

Package manifests accept `sha256=<hex>` pins. A compiler self-update validates the downloaded executable image and checks `LUMEN_UPDATE_SHA256` when supplied. To test the staged binary’s version before replacement, set `LUMEN_UPDATE_SMOKE=1`. [Package integrity and imports](../syntax/imports.md)
