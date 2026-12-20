# Native desktop UI audit

Status: the GTK4 spike and desktop probes have been exercised on Linux under Xvfb. Windows desktop runtime validation remains pending; PE cross-builds do not verify runtime behavior. The interpreted FFI callback bridge now exists, but its Windows runtime gate is also pending. See the [FFI implementation decisions](interpreter-ffi-implementation.md) for the platform gates.

## Current FFI baseline

The interpreter and bytecode VM FFI implementation is in `compiler/src/ffi.rs`; this checkout has no `ffi_linux.rs` and does not use libffi. It uses hand-written ABI trampolines for Win64, SysV AMD64, and Linux AArch64. The V3 interpreted FFI acceptance scope is x86-64 Linux and x86-64 Windows; AArch64 remains a separate path. Interpreted engines reject by-value structs and `...` declarations. Use pointers to `repr(C)` data and caller-owned buffers where the native ABI requires aggregates.

Linux hosted library output is available through `lumen build --kind cdylib` and produces a `.so`; static library and object output are available as well. This replaces an earlier audit note that hosted Linux library output was disabled. Native library output and interpreted calls into existing shared libraries are separate capabilities.

Interpreted and VM callbacks use the separate static-thunk bridge in `compiler/src/ffi_callbacks.rs`, not the callback pool in `compiler/runtime/lumen_rt.c`. It accepts any mix of integer, boolean, and pointer arguments up to eight words, with integer, boolean, pointer, or void results; floating-point signatures are rejected. Narrow integer arguments and results are normalized to their declared widths, and boolean arguments use their low byte. It runs on the registering thread, tracks engine lifetime, and catches Lumen errors and Rust panics at the boundary. Failed callbacks return zero; `cffi.callback_error()` reports captured errors, and `cffi.callback_stats()` reports activity, in-flight calls, rejected-call count, and the last rejection reason. Floating-point callback signatures and worker-thread dispatch are unsupported; `cffi.callback_f64` remains compiled-only. Each arity and return class has 64 lifetime slots, and retired addresses are not reused. The Linux callback fixture passes; the Windows callback path must pass its real runtime gate before this page or the compatibility matrix claims Windows runtime support.

Compiled programs retain the native runtime's separate callback pool: 256 static thunks, up to eight integer or pointer arguments, and explicit `cffi.callback_free`. Its lifetime rules differ from the interpreted bridge. For either API, disconnect native registrations before freeing a callback; a declaration with the wrong native signature can corrupt memory or crash the process. The native pool does not automatically disconnect toolkit handlers.

`repr(C)` layouts and typed pointer access do not imply support for arbitrary by-value GTK or Win32 structs in interpreted calls. The desktop API should use opaque handles, scalar arguments, and caller-owned buffers unless each aggregate ABI has been verified.

## Desktop spike history

The Linux GTK4 prototype linked GTK4 and GObject through Lumen extern declarations, created a `GtkApplication` window and standard button, and ran the application loop. Its button signal ran on the UI thread, and an intentional Lumen error was captured without unwinding through GTK. These probes ran with GTK4 4.24.2 and Xvfb. The current GTK4 desktop examples and their Linux CI probes are documented in the [desktop UI guide](desktop-ui.md).

The Windows prototype created a Win32 window with a standard button and edit control and compiled to PE32+. It dispatched messages through the standard loop and checked captured callback errors after `DispatchMessage`, but it has not been runtime-tested on Windows. Controls, resize and close behavior, callback errors, and cleanup still need a Windows desktop smoke test.

Existing Windows references include `examples/win32ui`, the Direct2D demo in `examples/DirectX/d2d_demo.lm`, and the Direct2D/DirectWrite Dodge client in `examples/dodge/display.lm`. These are native-build examples and do not establish interpreted GUI callback support.
