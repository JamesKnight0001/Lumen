# Lumen desktop examples

These examples exercise the experimental native desktop API through Lumen's
compiled C FFI.

## Shared notes app

The portable application logic is in shared/notes_app.lm. Build the Linux
entrypoint with GTK4:

```sh
lumen build examples/desktop/main_linux.lm -o lumen-notes
./lumen-notes
```

Build the Windows entrypoint with the Windows toolchain, or cross-build it from
Linux with MinGW-w64:

```sh
lumen build examples/desktop/main_windows.lm --target x86_64-pc-windows-gnu --windows-gui -o lumen-notes.exe
```

The matching backend functions are in linux/ui.lm and windows/ui.lm. They
cover windows, vertical layout, labels, buttons, text fields, checkboxes,
single-selection lists, text access, text-change callbacks, menus, text
clipboard access, cancellable close requests, resize notifications, repeating
UI-thread timers with cancellation, a Control-S save shortcut, and native
open/save dialogs. Dialog callbacks report completed, cancelled, or failed
status. Native handles stay inside the backend modules. Win32 APIs convert
between Lumen UTF-8 strings and the Windows UTF-16 interface, rejecting invalid
text. Per-monitor DPI geometry requires Windows 10 version 1703 or later; runtime
behavior and font scaling remain unverified.

## FFI probes and packaging

gtk4_spike.lm, gtk4_controls_spike.lm, gtk4_clipboard_spike.lm,
text_change_spike.lm, win32_controls_spike.lm, timer_spike.lm,
windows_timer_spike.lm, windows_file_dialog_spike.lm, and
windows_menu_clipboard_spike.lm isolate
the toolkit ABI, common controls, text event, callback error boundary, and
timer dispatch. packaging/ contains a
Linux desktop-entry/tarball template and a portable Windows ZIP template. See
the manual smoke checklist in SMOKE_TEST.md
and the desktop API guide in ../../docs/lumen/desktop-ui.md.
