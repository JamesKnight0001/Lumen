# {{name}}

An experimental starter project with one Lumen entrypoint for GTK4/Linux and Win32/Windows. The target-aware `import ui` selects the native backend while the shared notes logic stays in `src/shared/notes_app.lm`.

This template reflects the current experimental desktop API. Its Linux and Windows backends include native windows, common controls, keyboard shortcuts, menus, text clipboard access, cancellable close requests, resize notifications, UI-thread timers, and open/save dialogs. A dialog handler receives `(status, path, error)`. GTK uses asynchronous callbacks; Win32 dialogs and clipboard reads call the handler before returning. The Win32 backend converts between Lumen UTF-8 and Windows UTF-16, rejecting invalid text. It handles per-monitor DPI geometry on Windows 10 version 1703 and later, but font scaling remains unverified. Worker dispatch and raw keyboard, text/IME, and pointer events are not implemented. Platform event and control code remains in the backend modules. The project includes the current audit, design notes, and packaging templates in `docs/` and `packaging/`.

## Linux

Install GTK4 development files (`libgtk-4-dev` on Debian/Ubuntu, or `gtk4-devel` on Fedora), then build and run from a graphical session:

```sh
lumen build src/main.lm -o {{name}}
./{{name}}
```

The Linux app uses GTK's application loop and native button, checkbox, list, and text controls. For a headless callback and common-controls smoke check, build `examples/desktop/gtk4_controls_spike.lm` from the repository or run the generated app under Xvfb.

## Windows

Build the Win32 controls entrypoint with the Windows-target toolchain:

```powershell
lumen build src/main.lm --windows-gui -o {{name}}.exe
.\{{name}}.exe
```

The Windows app uses a native top-level window, menu, button, checkbox, list, static label, and edit control. It requires Windows 10 version 1703 or later for per-monitor DPI handling. See the compiler's platform guide for Windows build prerequisites.

## Packaging

The `packaging/` directory contains a Linux desktop-entry/tarball script and a portable Windows ZIP script. These are distribution templates; they do not create an MSI or MSIX installer.

## References

- [Desktop API design and feature status](docs/desktop-ui.md)
- [FFI and callback audit](docs/desktop-ui-audit.md)
- [Manual desktop smoke checklist](docs/smoke-test.md)
