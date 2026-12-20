#!/usr/bin/env python3
"""Static contract check for the UMDF 2 package skeleton.

This cannot build or install the driver on a host without the WDK and a test
VM, so it verifies the parts that are checkable here and reports the exact
blocker instead of pretending the package passed acceptance.
"""
from __future__ import annotations

import os
import shutil
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
DRIVER = HERE / "driver.c"
INF = HERE / "driver.inf"
KITS = Path("C:/Program Files (x86)/Windows Kits/10")


def require(ok: bool, message: str) -> None:
    if not ok:
        print(f"FAIL: {message}", file=sys.stderr)
        raise SystemExit(1)


def wdk_headers() -> list[Path]:
    roots = []
    env = os.environ.get("WDKContentRoot")
    if env:
        roots.append(Path(env))
    roots.append(KITS)
    found = []
    for root in roots:
        if not root.exists():
            continue
        found.extend(root.glob("Include/*/km/wdf.h"))
        found.extend(root.glob("Include/*/um/wdf.h"))
    return found


def main() -> int:
    src = DRIVER.read_text(encoding="utf-8")
    inf = INF.read_text(encoding="utf-8")

    require("WdfDriverCreate" in src, "driver.c does not create a WDF driver")
    require("WdfDeviceCreate" in src, "driver.c does not create a WDF device")
    require("DriverEntry" in src, "driver.c has no DriverEntry")
    lowered = src.lower()
    for forbidden in (
        "wdfinterruptcreate",
        "wdfioqueuecreate",
        "wdfmemorycreate",
        "mmmapiospace",
        "read_register",
        "write_register",
        "wdfrequest",
    ):
        require(forbidden not in lowered, f"driver.c unexpectedly touches hardware/I/O: {forbidden}")

    for key in (
        "UmdfService=",
        "UmdfServiceOrder=",
        "UmdfLibraryVersion=",
        "ServiceBinary=",
        "RejectDirectHardwareAccess",
        "Include=WUDFRD.inf",
        "Needs=WUDFRD.NT",
    ):
        require(key in inf, f"driver.inf is missing {key}")

    headers = wdk_headers()
    msbuild = shutil.which("msbuild") or shutil.which("MSBuild.exe")
    print("PASS: UMDF 2 skeleton source/INF contract")
    if not headers:
        print(
            "SKIP: WDK not installed; no wdf.h under %WDKContentRoot% or "
            f"{KITS}. Build, catalog, test-sign, install, load, unload, and IOCTL "
            "tests were NOT executed."
        )
        return 0
    if not msbuild:
        print("SKIP: WDK headers found but MSBuild is not on PATH; package not built.")
        return 0
    print(
        "BLOCKED: WDK headers and MSBuild are present, but no driver project has "
        "been generated and no disposable test VM is configured. See README.md; "
        "the package was NOT built or installed."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
