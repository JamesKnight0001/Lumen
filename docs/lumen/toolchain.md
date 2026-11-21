# Toolchains, pins, and reproducible outputs

Lumen's native artifacts depend on an external C/LLVM toolchain. Two different
toolchains can both build correct programs but produce different bytes, so a
reproducibility claim is only meaningful with the exact toolchain recorded.

## Inspect the host

```sh
lumen doctor
lumen doctor --json
```

The text form is for humans; `--json` reports the compiler version, target,
selected backend, readiness, and the path/version/source of `gcc`, `windres`,
`clang`, and `lld`. It exits non-zero only when the required `gcc` is missing.

## Pin a release toolchain

`toolchain.lock` in the repository root records the versions used for the
release artifacts:

```json
{
  "schema": 1,
  "release": "0.79.0",
  "target": "x86_64-pc-windows-gnu",
  "tools": {
    "gcc": "16.1.0",
    "clang": "22.1.7",
    "lld": "22.1.7",
    "qemu": "11.0.1"
  }
}
```

`tests/toolchain/run_toolchain_test.py` parses `doctor --json` and reports drift.
Pass `--strict` in a release job to fail on any version mismatch:

```sh
python tests/toolchain/run_toolchain_test.py --strict
```

The lock is intentionally not a runtime requirement: a different toolchain may
still build Lumen, it just is not covered by the release reproducibility claim.

## Reproducible artifacts

```sh
lumen build lib.lm --kind cdylib -o lib.dll --repro
lumen build kernel.lm --kind freestanding -o kernel.elf --repro
```

`--repro` writes `<artifact>.build.json` with:

- compiler version, target, and backend;
- the full flag list (minus `--repro`);
- source SHA-256;
- artifact SHA-256 values;
- toolchain versions and paths.

DLL links use content-derived PE metadata (`/Brepro` for lld,
`--no-insert-timestamp` for GNU ld). The ABI test rebuilds the same DLL and
requires byte-identical output; the freestanding test does the same for the ELF
image, with stable `STT_FILE` symbols (`source_filename` and `.file`) so the
output name cannot leak into the image.

The compiled runtime itself is not pinned by hash in the build report yet. To
compare two machines, use the same `toolchain.lock` versions and compare the
report's artifact hashes.

## Package integrity

Package dependencies support `sha256=<hex>` pins in `lumen.pkg` and `#!dep`
lines, and the self-update path verifies `LUMEN_UPDATE_SHA256` before executing a
staged compiler. See [imports](../syntax/imports.md#integrity-pins) and
[running](running.md).
