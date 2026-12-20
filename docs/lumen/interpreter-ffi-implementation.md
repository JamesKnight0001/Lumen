# Interpreter FFI implementation decisions

This page records the WP0 decisions for the V3 interpreter FFI plan against the current source checkout. It is a decision log, not a claim that every V3 work package is complete.

## Audited baseline

- Interpreter FFI is implemented in compiler/src/ffi.rs; this checkout has no ffi_linux.rs and does not use libffi. It has hand-written Win64, SysV AMD64, and Linux AArch64 trampolines. V3 acceptance claims in this implementation are limited to x86-64 Linux and x86-64 Windows.
- Hosted integer values can represent the full signed i64 range: the native runtime promotes values outside its signed 48-bit NaN-box payload to OBJ_INT64. Therefore V3's boxed-i64 alternative applies: signed i64 calls preserve full width, unsigned inputs must be non-negative, and unsigned returns above i64::MAX are rejected. Use ptr for opaque words and cbuf fields for arbitrary unsigned bits.
- Existing integration coverage exercises typed floating-point arguments, by-value C structs, variadic sprintf, callback_f64, dynamic library calls, and raw float bit-pattern words. Native builds retain their existing aggregate and variadic support. Interpreter and VM extern declarations follow V3 and reject by-value aggregates and `...` before symbol lookup; fixed-signature calls to variadic C functions remain supported when the declared ABI is exact.
- V3 requires `call_raw` to reject floating-point arguments, while the old buffer-and-count signature erased word types. Ruling: change the API to `cffi.call_raw(symbol, args, ret_kind)` where `args` is a Lumen list of integer or pointer words. Reject `Value::Float` before native entry in the interpreter, VM, and compiled runtime; keep typed extern declarations for floating-point arguments. Cost if wrong: a source compatibility break for old buffer-and-count callers.
- CI already provides a real windows-latest runner and a Linux x86-64 runner. Cross-build output remains a build check only.
- The release profile previously used panic = abort, which made catch_unwind ineffective in optimized builds. WP0 changes it to unwind and tests both existing callback thunks in release mode.

## WP0 decisions

| Decision | Selected behavior | Reason and limitation |
| --- | --- | --- |
| Linux typed-call backend | Keep the existing SysV trampoline. | No libffi dependency exists in this checkout; replace it only with concrete fixture evidence. |
| Windows typed-call backend | Keep the existing Win64 trampoline through the real Windows fixture gate. | The local host cannot run Windows binaries. CI is the required runtime proof. Both trampolines now emit Win64 unwind metadata and use frame-pointer epilogs. A PE object assembled with the installed MinGW toolchain contains .pdata/.xdata entries with RBP frame-register unwind codes; a Windows RtlCaptureStackBackTrace test is gated in CI. |
| 64-bit C integers | Preserve signed i64, enforce non-negative u64 inputs, reject u64 returns above i64::MAX. | The native runtime has a boxed OBJ_INT64 representation, so the boxed-i64 alternative in V3 applies. Pointers retain all bits. |
| Interpreter-only aggregate and variadic calls | Reject by-value structs and `...` before symbol lookup. | This follows V3's supported-shape boundary. Existing native-build aggregate and variadic behavior remains available. |
| call_raw argument kinds | Use an integer/pointer list and reject Lumen floats on every engine. | Bytes erase the type needed for V3's rejection rule, so the API change is required; existing in-repository call sites migrate from cbuf plus argc to a typed list. |
| Interpreter/VM callback ABI | Accept any mix of integer, boolean, and pointer parameters up to eight words, with integer, boolean, pointer, or void results; reject floating-point signatures. | The x86-64 ABIs pass these values through general-purpose word slots. Static thunks are partitioned by arity and return class, and declared integer widths are normalized at the boundary. |
| Callback thunk capacity | Quarantine freed thunk addresses permanently; allow 64 registrations per arity and return class. | Native code may retain any callback address indefinitely, so safe reuse cannot be proven. Integer, boolean, and pointer results share one word-return thunk per arity; void needs a separate ABI thunk, so the implementation has 18 classes (9 word-return and 9 void) and 1,152 lifetime slots rather than the plan's 9 classes and 576 slots. Exhaustion is deterministic. |
| Explicit library lifetime with callbacks | A `call_raw` invocation pins its explicitly loaded library to every active interpreted callback; release each pin when a callback is freed or its engine ends. | `dlclose` invalidates handles immediately but defers OS unload until active calls and callback pins reach zero. The Linux fixture probes a separate dynamic-only library to verify actual OS unload timing. |
| VM ordering | Add typed VM calls before VM callback hardening. | The VM has no serialized bytecode cache, so no cache version bump is applicable in this checkout. |
| Operating-system claim | Require the existing real Windows CI job for Windows runtime claims. | Linux cross-compilation cannot prove Windows register placement, loader behavior, or callbacks. |

## Current gate status

The release panic boundary change is implemented with release-mode tests for both callback bridges in the Linux and Windows CI jobs. The interpreter/VM callback bridge accepts mixed integer, boolean, and pointer shapes, normalizes narrow values, and scopes callback-error clearing across outer and nested native calls. An explicit dynamic library gets callback pins when `call_raw` uses it while callbacks are active; the Linux fixture verifies release through both `callback_free` and engine shutdown. Windows runtime CI has not run in this session; the real Windows fixture and Win64 stack-walk test remain required before making Windows runtime claims. Linux host tests and cross-builds do not prove Windows runtime behavior.

## Linux verification snapshot

Verified on x86-64 Linux on December 20, 2026:

- `cargo clippy --manifest-path compiler/Cargo.toml --all-targets -- -D warnings` passed.
- `cargo test --manifest-path compiler/Cargo.toml --lib --bins -- --test-threads=4` passed: 244 library tests and 7 CLI tests.
- `cargo test --test integration -- --test-threads=4` passed: 89 integration tests.
- `LUMEN_EXE="$(pwd)/compiler/target/debug/lumen" sh examples/ffi/run-linux.sh` passed for both the interpreter and strict VM, including typed/dynamic calls, callback behavior, deterministic rejection cases, raw f32/f64/void returns, and dynamic-only library unload probes after both `callback_free` and engine shutdown.
- Release callback boundary checks passed: 11 `ffi::tests` and 13 `ffi_callbacks::tests`.
- The native GTK callback smoke test passed under Xvfb, including the callback-error capture and clear path.
- Rust formatting, shell syntax, and `git diff --check` passed.
- The fixture C sources cross-compiled to x86-64 Windows DLLs with MinGW GCC. This is a build check only.

The real Windows job has not run in this session. Its required runtime gate is the `windows-latest` job in `.github/workflows/ci.yml`, which runs the full DLL fixture under the interpreter and VM, release callback tests, and the Win64 trampoline stack-walk test. The unload probe in that job uses `GetModuleHandleA`; its result must be observed there before Windows callback-library lifetime behavior is considered verified.
