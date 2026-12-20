# How memory works

Lumen manages strings, lists, maps, ordinary structs, closures and `cffi.cbuf` buffers in hosted programs. A local binding, a collection element or a captured variable can keep one of those values alive. Memory explicitly obtained from `mem.alloc` or a native library follows the allocator’s ownership rules. [Raw memory and layout](../syntax/systems-and-memory.md)

## Values and aliases

The native runtime represents a dynamic value with one 64-bit word. Floats, integers that fit in 48 bits, booleans and `nil` fit in that word; larger integers use a small heap cell. Heap values use a tagged pointer. Copying a list or map binding copies its reference, so mutations remain visible through aliases. The interpreter represents values with a Rust enum and uses reference-counted storage for shared objects.

A hosted integer is signed 64-bit and overflows by wrapping at the 64-bit bounds. Floating-point numbers have a wider exponent range and limited precision. [Numeric values](../syntax/values.md)

## Reclaiming managed storage

**Interpreter and bytecode VM.** A Rust `Rc` releases an object when its last strong reference goes away. A cycle collector frees what reference counting cannot, such as a struct whose field holds itself, two nodes that hold each other, or a map stored in itself. Every list and map registers with the collector. So does every struct with a field that can hold a container, and every closure that captures one. A struct whose fields are all declared as numbers, `bool` or `str` is left out, because it can never be part of a cycle.

At loop back-edges and calls, the collector periodically examines the objects created since its last pass. It keeps any object that something outside the examined set still refers to, along with everything that object reaches. It empties the rest, which breaks their cycles. Objects that survive become old. Cycles among old objects are freed by a full pass, which runs when the old generation has tripled. A missed registration can only delay freeing; the collector never empties an object that a variable can still reach.

`gc.collect()` runs a full pass. `gc.live()` counts the registered objects that are still alive, and `gc.pause()` and `gc.resume()` stop and restart automatic passes. `LUMEN_CYCLE_STRESS=1` collects at every safe point after a registration, which is useful for testing.

**Native executables and hosted libraries.** The C runtime uses a non-moving, generational mark-and-sweep collector backed by thread-local GC, arena, exception, and PRNG state (`LUMEN_TLS`) with mutex-protected global symbol/handle/callback tables (`256`-slot CFFI callback pool with `cffi.callback_free`). At collection points each OS thread scans its own stack, arenas, and global roots under stop-the-world coordination, traces live collections, and sweeps unreachable objects. Minor collections sweep the young generation; major collections sweep older survivors. Use `gc.pause()`, `gc.resume()`, `gc.collect()`, and `gc.live()` to control collections around real-time frames, or annotate latency-critical routines with `@nogc` so they never touch managed storage.

The native compiler can place a local list, map or struct in a per-call arena when escape analysis can show that it stays inside that call. Returning it, capturing it in a closure or passing it to an unfamiliar method can require ordinary managed allocation. On return the runtime releases the call’s arena allocations together. [How it runs fast](performance.md)

A caught error frees what the failing call was using. Stdlib functions such as `encoding.msgpack_decode` and `compress.inflate` keep their working buffers outside the collector, and when one raises on bad input, the `catch` that handles it releases those buffers along with the arena objects of the frames it unwinds. A loop that retries corrupt input therefore runs in constant memory:

```lumen
import compress

fn try_inflate(blob):
    try:
        return compress.inflate(blob)
    catch e:
        return nil

fn main():
    let packed = compress.deflate("hello hello hello hello")
    let cut = packed[0:len(packed) - 4]
    let failures = 0
    for i in 0..100000:
        if try_inflate(cut) == nil:
            failures += 1
    print(failures)
```

Map removal clears the key and value from the map’s live entries. A reference held by another binding or a previously returned `items()` list can still keep either value alive.

## Inspecting a native run

These switches apply to a compiled hosted program. For example, build an executable and enable its exit report in PowerShell.

```powershell
lumen build examples/06_lists.lm -o lists.exe
$env:LUMEN_GC_STATS = '1'
.\lists.exe
Remove-Item Env:LUMEN_GC_STATS
```

| Variable | Effect |
|---|---|
| `LUMEN_GC=1` | Prints a live-object and allocation report on standalone executable exit. |
| `LUMEN_GC_STATS=1` | Adds collection counts, total and maximum pause time, and a pause histogram. |
| `LUMEN_GC_STRESS=1` | Requests a full collection at cooperative GC checkpoints for runtime testing. |
| `LUMEN_NO_ARENA=1` | Disables native arena placement at runtime so eligible allocations go through the heap. |

The native marker uses a worklist to traverse deep graphs. Container display limits nesting to 64 levels. The native JSON writer also has a depth limit of 512. Use acyclic data for JSON serialization.

## Explicit release

`drop(x)` is a source-compatibility no-op in both hosted execution modes. For raw allocations, call the matching `mem.free` or library release function. C callers release library-owned string results using `lumen_string_free` and release exported handles when finished. [Windows library ownership](dlls.md)
