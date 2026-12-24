# How memory works

Lumen manages strings, lists, maps, ordinary structs, closures and `cffi.cbuf` buffers in hosted programs. A local binding, a collection element or a captured variable can keep one of those values alive. Memory explicitly obtained from `mem.alloc` or a native library follows the allocator’s ownership rules. [Raw memory and layout](../syntax/systems-and-memory.md)

## Values and aliases

The native runtime represents a dynamic value with one 64-bit word. Floats, integers that fit in 48 bits, booleans and `nil` fit in that word; larger integers use a small heap cell. Heap values use a tagged pointer. Copying a list or map binding copies its reference, so mutations remain visible through aliases. The interpreter represents values with a Rust enum and uses reference-counted storage for shared objects.

A hosted integer is signed 64-bit. A result that does not fit raises an error. Floating-point numbers have a wider exponent range and limited precision. [Numeric values](../syntax/values.md)

## Reclaiming managed storage

**Interpreter and bytecode VM.** A Rust `Rc` releases an object when its last strong reference goes away. A cycle collector frees what reference counting cannot, such as a struct whose field holds itself, two nodes that hold each other, or a map stored in itself. Every list and map registers with the collector. So does every struct with a field that can hold a container, and every closure that captures one. A struct whose fields are all declared as numbers, `bool` or `str` is left out, because it can never be part of a cycle.

At loop back-edges and calls, the collector periodically examines the objects created since its last pass. It keeps any object that something outside the examined set still refers to, along with everything that object reaches. It empties the rest, which breaks their cycles. Objects that survive become old. Cycles among old objects are freed by a full pass, which runs when the old generation has tripled. A missed registration can only delay freeing; the collector never empties an object that a variable can still reach.

`gc.collect()` runs a full pass. `gc.live()` counts the registered objects that are still alive, and `gc.pause()` and `gc.resume()` stop and restart automatic passes. `LUMEN_CYCLE_STRESS=1` collects at every safe point after a registration, which is useful for testing.

**Native executables and hosted libraries.** The C runtime uses a non-moving mark-and-sweep collector. Each OS thread has a heap of its own and collects it without stopping the others: it scans its own stack, registers and arenas, and frees the objects that nothing reaches. Use `gc.pause()`, `gc.resume()`, `gc.collect()`, and `gc.live()` to control collections around real-time frames, or annotate latency-critical routines with `@nogc` so they never touch managed storage.

**Objects between threads.** An object becomes shared, with everything it refers to, when another thread can reach it: when it goes into a channel, a `deque`, a `heap` or a `static`, when it is the function, argument or result of a thread, and when it is stored in an object that is shared already. No code is needed for this. After enough new shared objects, or on `gc.collect()`, one thread asks the others to stand still for a moment and collects the objects of all of them. A thread that waits for a lock, a channel, a socket or a timer in the runtime stands still already. When a thread does not stop within 10 ms, the collection frees nothing and is tried again 100 ms later at the earliest.

- A thread that stays for long inside a C function called through `extern "C"`, or in a `@nogc` loop, cannot stand still. The program runs on, but shared objects are not freed until the thread returns. Call `gc.collect()` afterwards if the memory has to go back at once.
- A thread of a C host can call the exports of a Lumen DLL without any preparation and can end at any time. [Hosted DLLs](dlls.md)

**Changes by several threads.** Threads may change one list, map or set without a mutex. Each operation, such as `push`, `pop`, `insert`, `remove`, `sort` or `m[key] = value`, is one step for the other threads: no item is lost, and no thread sees half of a change. Only shared objects pay for this. A thread that reads does not wait for others that read.

Several operations together are not one step. Between `m[key]` and `m[key] = ...` another thread can store its own value, so a counter or a "look first, then store" needs a mutex:

```lumen,native
import sync
import thread

fn count(k):
    for i in 0..1000:
        k["done"].push(i)                # one operation: no mutex
        sync.mutex_lock(k["lock"])       # read, add and store: a mutex
        k["totals"]["sum"] += i
        sync.mutex_unlock(k["lock"])

let k = {"done": [], "totals": {"sum": 0}, "lock": sync.mutex_new()}
let threads = [thread.spawn(count, k) for _ in 0..4]
for t in threads:
    thread.join(t)
print(k["done"].len(), k["totals"]["sum"])  # 4000 1998000
```

- `for x in items`, `str`, `json.stringify` and other functions that go through a whole shared list or map use a copy from the moment when they start. For a large list that is read very often, pass each thread its own part.
- `sort_by`, and `sort` with your `__lt__`, run your code. If another thread changes the list meanwhile, they start again, and they raise an error when that never ends.
- Your `__eq__` for a key of a shared map runs without any lock of the map, so it can use a mutex or other maps. If another thread changes the map meanwhile, the search starts again, and `__eq__` runs again.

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
| `LUMEN_GC_STATS=1` | Adds the number of collections with their total and longest time, and a histogram of the times. |
| `LUMEN_GC_STRESS=1` | Collects at the first checkpoint after every allocation, to find values that the collector does not see. A larger number collects after that many allocations. |
| `LUMEN_NO_ARENA=1` | Disables native arena placement at runtime so eligible allocations go through the heap. |

The native marker uses a worklist to traverse deep graphs. Container display limits nesting to 64 levels. JSON is written and read up to 512 lists and maps inside each other. A deeper value raises an error that `try` can catch, and so does a value that contains itself.

## Explicit release

`drop(x)` is a source-compatibility no-op in both hosted execution modes. For raw allocations, call the matching `mem.free` or library release function. C callers release library-owned string results using `lumen_string_free` and release exported handles when finished. [Windows library ownership](dlls.md)
