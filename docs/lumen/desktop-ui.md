# Native desktop applications

Status: the initial desktop milestone is implemented as an experimental supported path. The shared `ui` entrypoint, GTK4 and Win32 backends, native controls, callback lifetime rules, packaging templates, and feature matrix are available. The API remains experimental while Windows runtime and assistive-technology coverage are completed.

## Spike results

The Linux examples link GTK4 through Lumen's scalar and pointer C FFI, create a GtkApplication window with standard GTK controls, connect activate/click/toggle/selection signals, and run GTK's application loop. They were built and run under Xvfb with GTK 4.24.2. Timers synthesize button activation, checkbox toggling, and list selection to verify callback dispatch; this does not test physical mouse or keyboard input. GTK4 development headers are not needed to compile these Lumen sources because they declare the small C ABI surface directly; the target system needs GTK4 runtime libraries and a desktop session.

The Windows example cross-compiles to a PE32+ x86-64 executable. It registers a Win32 window procedure and creates native button, static-text, and edit controls. The existing Direct2D demo also cross-compiles. Runtime interaction still needs a Windows desktop smoke test.

The desktop starter and platform backends currently target native executables, so build them with lumen build. The interpreter and VM callback bridge is experimental: the Linux fixture passes, but its Windows runtime gate remains pending. It has no UI-thread dispatcher or worker-thread handoff contract. A callback signature mismatch can crash the process. Disconnect each native signal handler or destroy its owner before cffi.callback_free. Interpreted release is non-blocking and tracks in-flight calls internally; the compiled runtime retains its separate callback-pool contract.

## Callback contract

In native builds, cffi.callback(fn) uses the runtime's legacy integer register-word pool. A typed signature validates the declared words but does not create a prototype-specific native thunk. Use only callbacks whose C ABI matches that word-level contract, or add a C wrapper with that exact prototype. cffi.callback_f64(fn) uses a separate thunk with up to eight double arguments and a double return; the C caller must use that floating-point ABI family. In the interpreter and VM, cffi.callback(fn[, signature]) supports up to eight integer, boolean, or pointer arguments in any mix and an integer, boolean, pointer, or void result; floating-point signatures are rejected. Each arity and return class has a 64-registration process-lifetime limit because retired thunk addresses cannot safely be reassigned. Interpreted callbacks run in separate execution state that shares the program's globals and captured closure environment, and only on the registering thread. Neither API dispatches a worker-thread call onto the UI thread. Register UI callbacks from the platform UI thread.

Disconnect native signal handlers or destroy their owning widget/window before calling cffi.callback_free. Interpreted callback release is non-blocking: an in-flight call finishes with its rooted callable, later stale calls return zero, and an interpreted thunk address is never assigned to another callback. The compiled runtime retains its existing callback pool behavior, so keep its callback connected only while its Lumen function remains registered.

Each callback invoked by the native runtime, including callback_f64, now has a Lumen error boundary. A raise or runtime error returns zero (or 0.0 for callback_f64) to native code and records the first pending message in thread-local storage. It does not unwind through GTK, Win32, or other C frames. cffi.callback_error() returns and clears the pending message, including an empty string if that was raised, or returns nil if there is no error. Applications should check it after native event dispatch and show or log it on the UI thread. The GTK spike demonstrates reading it after the application loop returns, and an isolated error probe verified that an error no longer terminates the process.

This capture contract does not catch native access violations, process termination, or errors in callbacks invoked from a non-attached worker thread. It also does not make callback registration self-releasing: the UI wrapper must couple native disconnection to callback release.

## Experimental common API

The public layer should be a small ui module over platform-specific Lumen backend modules. It should return opaque Lumen window/control values and keep platform handles private. A separate ui.native escape hatch may expose raw handles to code that opts into platform-specific behavior.

    import ui

    fn main():
        let app = ui.application("org.example.notes")
        app.on_activate(fn():
            let window = app.window("Notes", 720, 520)
            let column = ui.column(spacing=8)
            let title = ui.text_field("Untitled")
            let save = ui.button("Save")
            column.add(title)
            column.add(save)
            window.set_child(column)
            save.on_activate(fn(): save_document(title.text()))
            window.present()
        )
        app.run()

The current examples implement a smaller API with matching Linux and Windows modules. Each platform entrypoint imports its backend and passes these functions to the shared notes logic:

| Function | Behavior |
|---|---|
| run(title, width, height, build) | Create the native application/window and enter the platform event loop. |
| column(window) | Create a vertical native layout container. |
| label(parent, text) | Add a native label and return an opaque widget. |
| label_for(label, widget) | Associate a visible label with a text field for keyboard and accessibility use. |
| button(parent, text, handler) | Add a native button and run its zero-argument handler on the UI thread. |
| text_field(parent, initial) | Add a native editable text control. |
| checkbox(parent, text, initial, handler) | Add a native checkbox and run its zero-argument handler when toggled. |
| checked(widget) / set_checked(widget, value) | Read or update a checkbox state. |
| list(parent, items, handler) | Add a native single-selection list and run its zero-argument handler on selection. |
| list_selected(widget) / set_list_selected(widget, index) | Read or update the selected zero-based item; `-1` means no selection. |
| text(widget) / set_text(widget, value) | Read or update a label or text control. |
| on_change(text_field, handler) | Notify on text changes on the UI thread; the handler receives the current string. |
| shortcut(window, key, modifiers, handler) | Consume a window key combination and run its handler; keys use platform values (letters are uppercase ASCII), modifiers use 1=Shift, 2=Control, 4=Alt. |
| on_close(window, handler) | Register a close handler; returning false vetoes close, true accepts it. |
| on_resize(window, handler) | Register an observational UI-thread resize handler. |
| timer(window, interval_ms, handler) | Start a repeating timer; its zero-argument handler runs on the UI thread. The returned timer ID is a `u32`. |
| cancel_timer(window, id) | Stop a live timer and return whether it was active. Call on the UI thread. |
| open_file(window, title, handler) / save_file(window, title, handler) | Show a native file chooser. The handler receives `(status, path, error)`, with status `completed`, `cancelled`, or `failed`; absent path or error values are nil. |
| menu(window, title, items) | Add a native menu with `{label, handler}` items. Handlers run on the UI thread. |
| clipboard_write(window, text) | Write text to the system clipboard. GTK returns whether the text was accepted; Win32 returns whether the native write succeeded. |
| clipboard_read(window, handler) | Read clipboard text; handler receives `(status, text, error)`. GTK is asynchronous; Win32 is synchronous. |

GTK delivers the dialog result asynchronously from its `response` signal. Win32 uses its modal common dialog and delivers the result before `open_file` or `save_file` returns. The Win32 backend converts Lumen UTF-8 strings to UTF-16 for native windows, controls, menus, clipboard, and common dialogs, then converts returned text and paths back to UTF-8. Invalid UTF-8 or UTF-16 input is reported as a conversion error.


Timers repeat until `cancel_timer` is called or the window's event loop shuts down. Zero intervals are rejected. Timer handlers run synchronously on the UI thread and should be short. GTK removes GLib timer sources before freeing their callback thunks; a thunk remains retained through event-loop shutdown even when its timer cancels itself. Win32 uses `SetTimer`/`KillTimer`, with IDs limited to 1 through 65535 per window; `WM_DESTROY` kills all remaining timers and releases their Lumen handlers before the WndProc is freed. Timer handler errors are caught and reported on Linux, then request application shutdown; Windows errors are handled by the shared callback boundary after message dispatch. Worker-thread timers and dispatch are unsupported.

## Event rules

Application and control callbacks run synchronously on the UI thread. Callbacks must be short. Worker tasks and UI-thread completion dispatch are not implemented, so applications must keep callback work short.

Only window.close_request is cancellable in the initial common contract. Returning false vetoes the close; returning true accepts it. All other notifications are observational and cannot cancel platform behavior. Where a platform offers a cancellable event that has no common meaning, the backend-specific API may expose it and must name that difference explicitly.

| Event group | Common events | Cancellable | Thread |
|---|---|---:|---|
| Application | startup, activate, open-file request, shutdown | No | UI |
| Window | created, close request, closed, focused, unfocused, resized, scale changed | close request only | UI |
| Keyboard | key pressed, key released, text input, shortcut activated | No in common API | UI |
| Text | value changed, submitted, editing started/ended, IME composition/commit | No in common API | UI |
| Pointer | entered, exited, moved, button pressed/released, double-clicked, scrolled | No in common API | UI |
| Controls | button activated, checkbox toggled, list selection changed | No | UI |
| Dialogs | completed, cancelled, failed | No | UI |
| Worker task | completed, failed, cancelled | No | UI for delivery |

The groups below specify the proposed event semantics, not complete API coverage. The current API exposes close requests, resize notifications, text changes, shortcuts, control activation and selection, timers, and file-dialog results. Application lifecycle hooks, focus and scale notifications, raw keyboard, pointer, text and IME events, and worker completion events are unsupported. GTK and Win32 do not expose identical low-level input and text-composition details. Initial coverage status is:

| Feature | Linux GTK4 | Windows Win32 | Status |
|---|---|---|---|
| Native window, title, size, present | API + runtime-tested spike | API + PE cross-build | Experimental |
| Standard button and text entry | API + runtime-tested under Xvfb | API + PE cross-build | Experimental |
| Text value changed callback | Runtime-tested under Xvfb | API implemented from EN_CHANGE; PE cross-build | Experimental |
| Window keyboard shortcut | GTK key controller in capture phase; Ctrl+S Xvfb/xdotool CI check configured | Win32 accelerator table before dispatch | CI check not run locally; Windows desktop test pending |
| Application event loop and activation callback | Runtime tested under Xvfb | Runtime loop implemented; Windows run pending | Partial |
| Callback error capture | Runtime tested, including empty errors | Shared runtime and backend path; Windows run pending | Implemented in native runtime/API path |
| Close request | API and close veto/accept tested with GTK clients | API implemented in WndProc; Windows run pending | Experimental |
| Resize notification | API implemented and polled on GTK UI timer | API implemented from WM_SIZE | Experimental |
| UI-thread repeating timer and cancellation | Synthetic callback runtime-tested under Xvfb; callback thunks retained until loop shutdown | `SetTimer`/`KillTimer` implementation; timer path cross-builds to PE32+ | Experimental; Windows runtime pending |
| Native open/save file dialogs | GTK4 `GtkFileChooserNative`; cancellation callback runtime-tested under Xvfb with the portal path disabled for the synthetic response | Win32 common dialog API; PE cross-build | Experimental; real selection, desktop portal, and Windows runtime pending |
| Menus | GTK `GtkPopoverMenuBar` and UI-thread actions; activation runtime-tested under Xvfb | Native Win32 menu; PE cross-build | Experimental; Windows runtime pending |
| Text clipboard | Async GTK read/write; text, empty, missing-text, and shutdown-drain probes runtime-tested under Xvfb | Synchronous `CF_UNICODETEXT` read/write; PE cross-build | Experimental; Windows runtime pending |
| Focus traversal | Native GTK behavior | `IsDialogMessageW` routes Tab/Shift+Tab through native controls | API implemented; real desktop test pending |
| High-DPI geometry | GTK toolkit scaling | Per-monitor-v2 awareness, scaled initial geometry, `WM_DPICHANGED` bounds and logical resize values | Windows 10 version 1703+; runtime and font scaling not verified |
| Keyboard and pointer event mapping | Native control behavior only; only shortcuts are surfaced | Native control behavior only; only shortcuts are surfaced | Raw key, text/IME, pointer events unsupported |
| Labels and vertical layout | API + runtime-tested | API + PE cross-build | Experimental |
| Checkboxes and single-selection lists | API + synthetic activation/selection runtime-tested under Xvfb | API + PE cross-build | Experimental |
| Accessibility, high contrast, larger text | Native controls; `label_for` connects the label to the text field | Native controls; adjacent static labels provide the edit name | No real assistive technology, high-contrast, or larger-text audit yet |
| Worker task dispatch | Not implemented | Not implemented | Unsupported |
| Starter project | Generates API-backed GTK4 app | Generates API-backed Win32 app | Available through lumen new --template desktop |
| Packaging templates | Desktop entry, SVG icon, tarball script | Portable ZIP script | Available; MSI/MSIX unsupported |

## Build and run the spikes

On Linux, install Lumen, GTK4 runtime libraries, Clang, and LLD, then build examples/desktop/main_linux.lm with lumen build. Run it in a graphical desktop session. It uses GTK4, GIO, GLib, and GObject sonames directly; there is no interpreter-mode GTK example. The `gtk4_spike.lm`, `gtk4_controls_spike.lm`, `gtk4_clipboard_spike.lm`, `gtk4_file_dialog_spike.lm`, and `text_change_spike.lm` files remain direct callback and event probes. CI builds the shared notes app under Xvfb, checks Ctrl+S with xdotool, and runs synthetic button, text-change, dialog-cancel, menu, clipboard, common-control, and callback-error probes.

On Windows, build examples/desktop/main_windows.lm with the Windows compiler and pass `--windows-gui` so the executable uses the Windows GUI subsystem without opening a console window. Run the resulting executable in Windows 10 version 1703 or later. The message loop routes accelerator keys before dispatch and uses IsDialogMessageW for Tab and Shift+Tab traversal. The `win32_controls_spike.lm`, `windows_file_dialog_spike.lm`, and `windows_menu_clipboard_spike.lm` files remain direct Win32 ABI probes. CI cross-builds the Windows executables and checks their PE format; it does not exercise the window manager, controls, clipboard, or DPI changes.

For the source audit and detailed ABI constraints, see the desktop UI audit, C FFI, Windows window and drawing examples, and manual desktop smoke checklist in examples/desktop/SMOKE_TEST.md.
