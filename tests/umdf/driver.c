/* Minimal UMDF 2 driver skeleton -- no hardware access.
 *
 * This is deliberately C, not Lumen: UMDF 2 requires a WDF driver object and
 * framework callbacks (`DriverEntry`/`EvtDeviceAdd`) whose lifetimes and calling
 * conventions are not part of Lumen's C ABI yet. The file pins down the package
 * contract that a future Lumen backend must satisfy; it is not evidence that
 * Lumen can build a UMDF driver.
 *
 * Build (requires the WDK, matching Windows SDK, and MSBuild):
 *   msbuild driver.vcxproj /p:Configuration=Debug /p:Platform=x64
 *
 * There is intentionally no queue, IOCTL, or device-interface code here.
 */
#include <wdf.h>

DRIVER_INITIALIZE DriverEntry;
EVT_WDF_DRIVER_DEVICE_ADD LumenEvtDeviceAdd;

NTSTATUS LumenEvtDeviceAdd(_In_ WDFDRIVER Driver, _Inout_ PWDFDEVICE_INIT DeviceInit) {
    UNREFERENCED_PARAMETER(Driver);

    WDFDEVICE device;
    /* Creating the device is the minimum EvtDeviceAdd contract. No hardware
     * resources are claimed and no I/O queue is exposed. */
    return WdfDeviceCreate(&DeviceInit, WDF_NO_OBJECT_ATTRIBUTES, &device);
}

NTSTATUS DriverEntry(_In_ PDRIVER_OBJECT DriverObject,
                     _In_ PUNICODE_STRING RegistryPath) {
    WDF_DRIVER_CONFIG config;
    WDF_DRIVER_CONFIG_INIT(&config, LumenEvtDeviceAdd);
    return WdfDriverCreate(DriverObject, RegistryPath, WDF_NO_OBJECT_ATTRIBUTES,
                           &config, WDF_NO_HANDLE);
}
