# UMDF 2 skeleton -- status and blocker

This directory contains the minimum user-mode driver package shape:

- `driver.c` -- `DriverEntry` + `EvtDeviceAdd`, using UMDF 2's C model
  (`WdfDriverCreate`, `WdfDeviceCreate`). It claims no hardware resources and
  exposes no I/O queue or IOCTL.
- `driver.inf` -- root-enumerated UMDF 2 package, `WUDFRD.inf` dependency,
  `UmdfService`/`UmdfServiceOrder`, and `RejectDirectHardwareAccess`.
- `run_umdf_test.py` -- checks the skeleton's static contract and reports the
  WDK/toolchain blocker.

## Why it is C, not Lumen

A UMDF 2 driver is a DLL loaded into `Wudfhost.exe`. It needs WDF framework
objects and callbacks with framework-defined calling conventions and lifetimes.
Lumen's exported C surface currently supports scalars, strings, `repr(C)`
pointers, handles, and status codes, but **not function-pointer callbacks or a
COM/WDF lifetime model**. Exporting a `DriverEntry` wrapper without those rules
would be a file-extension trick. The first possible Lumen increment is a
`--kind staticlib` linked into this C package, not a Lumen-only driver.

## Blocker on this host

The Windows SDK is installed, but the WDK/UMDF content is not:

- no `wdf.h`, `WdfDriver.h`, or `WdfLdr.h` under the Windows Kits root;
- no `WdfDriverStubUm.lib` / `WdfLdr.lib`;
- no MSBuild WDK platform integration;
- no test-signing certificate, disposable test VM, or debugger setup.

Therefore the package has **not** been compiled by the WDK, has **no** catalog,
has **not** been installed, and has **not** passed a load/unload or IOCTL test.
Phase 4 acceptance is not claimed.

## Running the checks

```sh
python tests/umdf/run_umdf_test.py
```

The script validates the source/INF contract, then prints `SKIP` with the
missing WDK paths. Once the WDK is installed, the intended build/test sequence
is:

1. Create a UMDF 2 driver project in Visual Studio (matching SDK/WDK versions),
   add `driver.c`, and set the INF to `driver.inf`.
2. Build `x64`/`Debug`; confirm the DLL imports `WdfDriverStubUm`/`WdfLdr` and
   exports `DriverEntry`.
3. Generate a catalog with `Inf2Cat` and test-sign it.
4. In a disposable VM with test signing enabled, install with `devcon`/`pnputil`
   and verify load/unload in Device Manager and the WDF verifier.
5. Add one IOCTL queue and a user-mode client only after the empty package
   loads and unloads cleanly.

Never install an experimental driver on the host or disable security
protections to make it load.
