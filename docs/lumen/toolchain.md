# Native toolchains and reproducible builds

## Inspect the host

```powershell
lumen doctor
lumen doctor --json
```

The JSON report includes the compiler version, hosted target (`x86_64-pc-windows-gnu`), selected backend, and entries for GCC, `windres`, Clang and LLD. A found tool has `path`, `version` and `source` fields. A missing tool is `null`. The `ready` flag and process exit code reflect **GCC discovery**. Check the actual Clang and LLD entries to determine whether a forced LLVM build has its tools. For freestanding work, check QEMU or the Windows driver linker separately.

## Select a toolchain

| Job | Tools | Primary overrides |
|---|---|---|
| Hosted LLVM executable or DLL | Windows GNU-target Clang, LLD, Windows headers and MinGW import libraries | `LUMEN_CLANG`, `LUMEN_LLD` |
| Hosted assembly executable or DLL | MinGW-w64 GCC and its assembler and linker | `LUMEN_CC` |
| Hosted static archive | One hosted compiler and GNU `ar` or `llvm-ar` | `LUMEN_AR` |
| Windows icon on an assembly executable | `windres` | `LUMEN_WINDRES` |
| Freestanding i686 ELF | Clang and an ELF-capable LLD | `LUMEN_CLANG` |
| Freestanding Windows driver image | Clang and a COFF linker such as `lld-link` | `LUMEN_CLANG`, `LUMEN_LLD_LINK` |

The CLI checks explicit tool paths, `PATH` and known Windows install locations, including MSYS2 and the installer’s LLVM directory. For the assembly path it prepends the selected GCC directory to the child process’s `PATH` so the driver can find its companion tools. Select the hosted backend for a single build with `--backend llvm` or `--backend asm`. [Running and building](running.md)

On a machine with an MSYS2 MinGW64 installation, the following PowerShell session chooses a specific compiler. Substitute the installed path as needed.

```powershell
$env:LUMEN_CLANG = 'C:\msys64\mingw64\bin\clang.exe'
lumen build examples/01_hello.lm --backend llvm -o hello.exe
```

## Record a build

From the repository root, build an example and examine its report.

```powershell
lumen build examples/01_hello.lm -o hello.exe --repro
Get-Content .\hello.exe.build.json
Get-FileHash .\hello.exe -Algorithm SHA256
```

`<output>.build.json` records the compiler version, target, backend, command-line flags after the source filename (except `--repro`), SHA-256 of the **entry source** and hashes of the listed artifacts. The toolchain section records the Clang version and path and the GCC version when available. Imported source files, files packed with `fs.embed_text` or `fs.embed_bytes`, optimizer environment variables and the embedded runtime have no separate hashes in this report.

The repository’s release lock records specific tool versions. It is a reference for comparing environments. To investigate different output hashes, compare source revisions, all imports, flags, environment settings and tool binaries alongside the reports. DLL builds request reproducible PE metadata, and i686 builds give the generated IR and startup assembly stable source names. [Release toolchain lock](../../toolchain.lock)

## Package and compiler downloads

Package manifests accept `sha256=<hex>` pins. A compiler self-update validates the downloaded executable image and checks `LUMEN_UPDATE_SHA256` when supplied. To test the staged binary’s version before replacement, set `LUMEN_UPDATE_SMOKE=1`. [Package integrity and imports](../syntax/imports.md)
