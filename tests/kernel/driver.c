/* Minimal kernel-image skeleton -- link-contract proof only.
 *
 * There are deliberately no WDK headers here: this host has no WDK, so the
 * skeleton defines only the entry signature and returns success. It performs no
 * hardware access, registers no callbacks, and has no DriverUnload routine.
 *
 * A real driver must be built against the matching WDK, use the actual
 * DRIVER_OBJECT layout, install a DriverUnload handler, and be test-signed.
 * See README.md for the blocked VM load/unload test.
 */
typedef long NTSTATUS;
#define STATUS_SUCCESS ((NTSTATUS)0)

NTSTATUS DriverEntry(void *driver_object, void *registry_path) {
    (void)driver_object;
    (void)registry_path;
    return STATUS_SUCCESS;
}
