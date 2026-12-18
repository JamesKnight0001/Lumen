# Native desktop UI audit

Status: source audit, callback hardening, and an experimental shared UI contract are complete. Linux backend behavior is exercised under Xvfb; Windows runtime validation still requires a Windows desktop.

## Current FFI baseline

Linux interpreter FFI uses libffi with the System V AMD64 ABI for scalar and pointer arguments and returns (compiler/src/ffi_linux.rs). It rejects aggregate-by-value calls. Interpreter callbacks are unsupported. Linux hosted native executables can make scalar and pointer C calls through LLVM; aggregate-by-value extern signatures are rejected (compiler/src/llvmgen.rs). repr(C) layouts are available for typed pointer access (compiler/src/cabi.rs). Linux hosted library and object output is explicitly disabled in compiler/src/main.rs.

Windows supports Win64 interpreter trampolines, native calls, and typed exports. Hosted native callbacks are available on both Linux and Windows: the runtime has 256 static callback thunks, roots each registered Lumen function, accepts up to eight integer or pointer arguments, and requires explicit cffi.callback_free (compiler/runtime/lumen_rt.c). The callback slot is not tied to the native registration's lifetime. Releasing a slot while the toolkit can still call it makes the callback stale; the slot can later be reused for a different Lumen function.

The callback dispatcher now installs a Lumen error boundary before calling the Lumen closure. A Lumen error returns zero to native code and is saved as a thread-local pending message instead of unwinding through native frames. cffi.callback_error() consumes the message and returns nil when none is pending. The jump buffer uses the Win64 GP and XMM register layout expected by the runtime assembly. Native-thread attachment and automatic native-handler disconnection are still separate requirements for a UI wrapper.

The C layout code describes structs and typed pointer access, but this does not establish that arbitrary GTK or Win32 by-value structs can cross the FFI boundary. The proposed UI surface should prefer opaque pointers, scalar arguments, and caller-owned buffers until each needed layout is verified.

## Existing desktop references

examples/win32ui wraps message boxes, beeps, and system metrics. examples/DirectX/d2d_demo.lm registers a Lumen window procedure and pumps Win32 messages, using manually populated C buffers and Direct2D. examples/dodge/display.lm demonstrates a larger Win32/Direct2D/DirectWrite client. The desktop directory now adds matching Linux GTK4 and Windows Win32 modules for the first common controls contract, plus a portable notes sample.

## Spike gates

The GTK4 prototype verifies the first three checks below on Linux; the callback error guard was also exercised with an intentional raise:

1. Links GTK4 and GObject from extern declarations on Linux.
2. Creates a GtkApplication window and a standard button, presents the window, and returns through GTK's main loop.
3. Receives the button activation callback on the UI thread and cleanly disconnects/releases it when the widget is destroyed.
4. Reports a Lumen callback error without exiting or unwinding through toolkit frames.

The Windows prototype creates a Win32 window with a standard button and edit control and compiles to PE32+. It dispatches messages through the standard loop and checks captured callback errors after DispatchMessage. It has not yet run on Windows. Runtime testing still needs to verify controls, resize/close behavior, callback errors and cleanup on a Windows desktop.

GTK4 4.24.2 development files and Xvfb were installed for the spike. Native GTK4 linking succeeded and the application loop, button signal, callback error capture and clean exit ran under Xvfb. Win32 linking was verified by producing a PE32+ executable with the Linux MinGW sysroot; the Windows GUI runtime remains unverified.

## Documentation drift found during the audit

The callback arity and interpreter argument limits were corrected as part of this work. The DLL guide and export comments now consistently describe the current C ABI version.
