# Kernel-image skeleton -- status and blocked acceptance

`driver.c` is a **link-contract proof**, not a supported kernel runtime.

## What is verified

```sh
python tests/kernel/run_kernel_test.py
```

The script compiles a freestanding `DriverEntry` with clang's MSVC target and
links it with `lld-link`:

```
/SUBSYSTEM:NATIVE /ENTRY:DriverEntry /NODEFAULTLIB /MACHINE:X64 /Brepro
```

It then requires a PE32+ image with the NT native subsystem, a non-zero entry
point, no import table, no export table, and byte-identical rebuilds.

## Kernel profile (the contract a Lumen backend would have to meet)

| Item | Required |
|---|---|
| Image | PE32+, `IMAGE_SUBSYSTEM_NATIVE`, `DriverEntry` as the entry point |
| Imports | None at load; any `ntoskrnl.exe` imports must be explicit and audited |
| CRT | None (`/NODEFAULTLIB`, no `main`, no `atexit`, no `setjmp`) |
| Runtime | No tracing GC, no conservative stack scan, no hidden allocation |
| Memory | Explicit allocator (pool/arena) supplied by the driver; bounded, IRQL-aware |
| Stack | Bounded; no unbounded recursion; no large stack temporaries |
| Synchronization | No atomics until an IRQL and roots model exists |
| Errors | No exceptions unwind across the kernel boundary; status returns only |
| Packaging | WDK build, INF/catalog, test signing, Driver Verifier, disposable VM |

The current freestanding Lumen subset (Phase 3) is i686 ELF with no runtime, but
it is not a PE image and has no kernel memory model. It is a prerequisite, not a
kernel backend.

## Blocker on this host

- No WDK headers/libraries (`wdf.h`, `ntddk.h`, `WdfDriverStubUm.lib`).
- No test-signing certificate or disposable VM.
- No reviewed `DriverUnload` path (the skeleton intentionally has none, because
  setting `DriverObject->DriverUnload` requires the real WDK layout).
- No IRQL/synchronization design for a Lumen runtime.

Therefore the image has **not** been loaded, has **not** been unloaded, and has
**not** run under Driver Verifier. Phase 5 acceptance is not claimed.

Do not install this image on the host or disable driver signature enforcement.
