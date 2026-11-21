# How memory works

You don't manage memory in Lumen. No `malloc`, no `free`, no ownership
annotations, no `drop` you're obligated to call. You make values, and they go away
when nothing can reach them. That's the whole story from where you sit. This page
covers what happens underneath, where it occasionally shows through.

## Values are cheap; only some of them live on the heap

Every value is a single 64-bit word, packed with a trick called **NaN-boxing**.
Integers, floats, booleans, and `nil` live entirely inside that word. They never
touch the heap and cost nothing to copy. Only values that need variable-sized
storage get a real heap allocation: **strings, lists, maps, structs, and
closures**. The word just points at them.

The upshot: a loop summing a million integers allocates nothing. A loop building
a million-element list allocates the list, and not much else.

Packing everything into one word has a cost: integers get a **48-bit payload**,
not the full 64. They're exact out to roughly ±1.4×10¹⁴, and arithmetic past that
**wraps around** instead of crashing (identically on both backends, so it's at
least predictable). Need bigger numbers? Use floats.
[values](../syntax/values.md#integers-are-48-bit) has the exact range.

## How unreachable memory is reclaimed

The two backends do this differently. The effect is the same, and you never
think about either one:

- **The interpreter** leans on Rust's reference counting (`Rc`). The moment the
  last reference to a value drops, the value does too.
- **The compiled binary** carries a small **generational mark-and-sweep garbage
  collector** in its C runtime. Every so often it pauses, scans the stack
  conservatively for what's still reachable, and frees the rest. "Generational"
  means it checks young objects more often than old survivors, which is cheap and
  matches how most programs behave.

Either way: once a heap object is unreachable, it's gone, and you didn't lift a
finger.

Each engine holds one invariant that makes "unreachable means free" safe:

- **Interp:** an `Rc` count of zero is exact - every alias is counted, so dropping
  to zero really does mean unreachable.
- **Native:** every heap object enters the collector's registry at creation and is
  only freed after a mark phase proves it unreachable from the live native stack,
  arena referents, and callback roots. Values live either on the native stack (or
  spilled), never *only* in a caller-saved register across a collection.

### Stress mode

The invariants are mechanical, so they're tested rather than trusted:

```
LUMEN_GC_STRESS=1 ./myapp.exe
```

makes **every** GC safepoint a whole-heap major collection instead of the
amortized every-50k-allocations schedule. Ungodly slow for normal programs, but
it converts a conservative-scan miss (a live value the collector cannot see)
into an immediate, reproducible crash instead of a 1-in-a-million garbage read.
The env changes binary timing only, never program output - the test suite's
goldens are unaffected either way.

### Deep values

Marking uses an explicit gray worklist rather than C recursion, so the maximum
nesting depth is bounded by the heap, not by the native stack. Rendering matches
the interpreter: containers nested more than 64 levels print `...` beyond that
point. `json.stringify` reports a clean `json: value nesting too deep` error past
512 levels instead of overflowing the stack.

### Arena eligibility is receiver-kind aware

Arena placement is only sound when a value provably cannot outlive its function.
Method calls are checked against the candidate's *kind*, not just the method
name: a struct constructed locally is disqualified by any method call because a
user-defined method (whatever it is called, including `len` or `get`) can retain
`self`. List/map candidates keep the builtin-method fast path. Escape analysis
disqualifies anything it does not fully understand; a false negative costs a heap
allocation, a false positive would be a use-after-free.

## Seeing what the GC did

Curious how much your program churned through? Run a compiled binary with
`LUMEN_GC=1` and it prints an allocation report on exit.

```
LUMEN_GC=1 ./myapp.exe
```

For collection timing, `LUMEN_GC_STATS=1` adds a pause summary and histogram:

```
LUMEN_GC_STATS=1 ./myapp.exe
[lumen gc] collections: 7079 (major 884, minor 6195), total 73.56 ms, max 0.38 ms
[lumen gc] pauses (ms): <0.05=7078 0.05-0.1=0 ... 0.25-0.5=1 ...
```

The timer is only read when the switch is set; output and behavior are
unchanged otherwise.

## `drop`, a compatibility no-op

There's a `drop(x)` builtin retained for source compatibility. It currently does
nothing in both execution modes. The native runtime uses tracing GC, while a
partial reference-counting release would be unsafe for aliases and containers.
Forgetting `drop` cannot corrupt a live alias; the GC reclaims unreachable values
on its own schedule.

## The short version

Make values, use them, let them go. The language cleans up after you. The one
memory fact that reaches everyday code is the 48-bit integer ceiling, and only if
you deliberately shove past ±140 trillion.
